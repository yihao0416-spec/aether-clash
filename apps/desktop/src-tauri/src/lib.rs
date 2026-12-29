//! Aether Clash desktop host (Tauri 2) — M1.2 + M1.3 backend.
//!
//! * Tray-resident lifecycle: closing the main window never destroys the
//!   process. What the ✕ / Alt+F4 do is the user's choice (`close_action`):
//!   ask (a dialog offers 托盘 / 退出 / 取消), go to the tray, or quit — quitting
//!   restores the system proxy (ownership-checked), stops TUN and the kernel.
//! * Tray menu: 显示主窗口 · 桌面悬浮球 · 代理接入 (直连 / 系统代理 / 虚拟网卡) ·
//!   出站模式 (规则 / 全局 / 直连) · 内核 (启动 / 重启 / 停止) · 刷新当前订阅 ·
//!   复制代理地址 · 复位系统代理 · 退出程序. Every action runs on a worker
//!   thread and the check marks are refreshed from the live state.
//! * Floating ball: an independent, transparent, always-on-top window that
//!   outlives the main window.
//! * CLI: `AetherClash.exe --reset-proxy [--show] [--force]` restores a leftover
//!   system-proxy snapshot and exits.

#[cfg(all(not(debug_assertions), dev))]
compile_error!(
    "Release builds must enable the `custom-protocol` feature so frontend assets from `dist/` are embedded instead of loading `devUrl` (http://localhost:5173)."
);

pub mod app_update;
pub mod commands;
pub mod kernel;
pub mod kernel_update;
pub mod modes;
pub mod obs;
pub mod paths;
pub mod prefs;
mod proxy_preview;
pub mod traffic_stats;
pub mod tun_config;
pub mod workflow;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aether_core::state::{KernelMachine, KernelState, ModeMachine, ProxyMode};
use aether_sys::{SystemProxyController, TunController};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, RunEvent, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, Wry,
};

use crate::kernel::KernelManager;
use crate::workflow::Workflow;

static SHOW_QUEUED: AtomicBool = AtomicBool::new(false);

/// `cores.lock.json` embedded at compile time (`src-tauri/src/lib.rs` → up 4 = repo root).
pub const CORES_LOCK_JSON: &str = include_str!("../../../../cores.lock.json");

const TRAY_ID: &str = "aether-tray";
const MAIN_WINDOW_LABEL: &str = "main";
const FLOATING_WINDOW_LABEL: &str = "floating";

/// Logical size of the collapsed circular liquid crystal orb (76×76).
const FLOATING_COLLAPSED_ORB: (f64, f64) = (76.0, 76.0);
/// Logical size of the collapsed glowing cat-ear capsule (146×80).
const FLOATING_COLLAPSED_CAT: (f64, f64) = (146.0, 80.0);

fn floating_collapsed_size(style: prefs::FloatingStyle) -> (f64, f64) {
    match style {
        prefs::FloatingStyle::Orb => FLOATING_COLLAPSED_ORB,
        prefs::FloatingStyle::Cat => FLOATING_COLLAPSED_CAT,
    }
}
/// Logical size of the expanded floating panel (default / min / max bounds).
const FLOATING_DEFAULT_SIZE: (u32, u32) = (400, 560);
const FLOATING_MIN_SIZE: (u32, u32) = (320, 420);
const FLOATING_MAX_SIZE: (u32, u32) = (720, 860);

fn clamp_floating_size(width: u32, height: u32) -> (u32, u32) {
    (
        width.clamp(FLOATING_MIN_SIZE.0, FLOATING_MAX_SIZE.0),
        height.clamp(FLOATING_MIN_SIZE.1, FLOATING_MAX_SIZE.1),
    )
}
/// Emitted to the floating window whenever the backend resizes it between the
/// ball and the panel (focus loss collapses the panel on its own).
const FLOATING_EXPANDED_EVENT: &str = "aether://floating-expanded";
/// Runs before the app bundle in the floating window: `main.ts` mounts
/// `FloatingBall` instead of the main shell when it sees this flag.
const FLOATING_VIEW_SCRIPT: &str = "window.__AETHER_VIEW__ = 'floating';";
/// Emitted to the floating window when it is shown / hidden (`bool` payload).
const FLOATING_VISIBILITY_EVENT: &str = "aether://floating-visibility";
/// Emitted to the floating window when its collapsed visual style changes.
const FLOATING_STYLE_EVENT: &str = "aether://floating-style";
/// Emitted to the main window when the user closes it while `close_action` is
/// `ask` (payload: none).
const CLOSE_REQUESTED_EVENT: &str = "aether://close-requested";
/// Kernel-object namespace for the per-user GUI single-instance lock.
#[cfg(windows)]
const SINGLE_INSTANCE_SCOPE: &str = "desktop";

/// Application state shared across Tauri commands.
pub struct AppState {
    pub workflow: Arc<Workflow>,
    pub mode: Mutex<ModeMachine>,
    /// Serialises proxy-mode operations (switch / stop / helper install /
    /// uninstall / shutdown). They all stop or start kernels and rewrite the
    /// mode machine, so two of them interleaving would leave the machine, the
    /// running kernel and the remembered preference disagreeing.
    mode_op: Mutex<()>,
    /// Set once the app is shutting down: a mode switch that was queued behind
    /// the lock must not start a kernel again after the teardown.
    shutting_down: AtomicBool,
    /// Ensures `modes::shutdown`'s teardown body runs at most once even when
    /// several exit paths (tray quit, close dialog, app update, ExitRequested)
    /// fire concurrently.
    shutdown_started: AtomicBool,
    /// Set once the teardown body of `modes::shutdown` has completed.
    shutdown_finished: AtomicBool,
    /// Exit code requested by the first `request_quit` caller.
    quit_exit_code: std::sync::atomic::AtomicI32,
    /// Set by `request_quit` before spawning its worker thread so concurrent
    /// quit triggers (tray + IPC + window event + ExitRequested) only ever
    /// spawn ONE teardown worker.
    quit_worker_spawned: AtomicBool,
    /// Number of `switch_mode` calls in progress (including those queued for
    /// `mode_op`). Read by the `mode_switch_active` command so the UI can also
    /// see switches started from the tray or the launch-time restore.
    pub(crate) mode_switches: AtomicUsize,
    pub(crate) rule_retry: Mutex<Option<(u16, std::time::Instant, usize)>>,
    pub proxy: Box<dyn SystemProxyController>,
    pub tun: Box<dyn TunController>,
    /// Ring buffers fed by the current kernel session's collectors.
    pub obs: obs::SharedRings,
    /// Owns the single collector session (idempotent attach / stop).
    pub collectors: obs::CollectorHandle,
    /// Launch preferences (`<data_root>/app_prefs.json`).
    pub prefs: Mutex<prefs::AppPrefs>,
    /// Long-lived traffic statistics (`<data_root>/traffic_stats.json`).
    pub stats: Arc<traffic_stats::TrafficStats>,
    /// In-app self-updater checking GitHub Releases (`AetherClash-win-x64.zip`).
    pub app_updater: Arc<app_update::AppUpdater>,
    /// Latest moved/resized main window bounds waiting for debounced persistence.
    pending_main_bounds: Mutex<Option<prefs::WindowBounds>>,
    bounds_seq: AtomicU64,
    bounds_flushing: AtomicBool,
    /// `false` until the main window has restored its saved bounds and been shown.
    main_window_ready: AtomicBool,
    floating_placement: Mutex<FloatingPlacement>,
}

impl AppState {
    fn floating_placement(&self) -> std::sync::MutexGuard<'_, FloatingPlacement> {
        self.floating_placement.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn new() -> Self {
        let data_root = paths::resolve_data_root();
        let _ = kernel::ensure_geo_databases(&data_root);
        let kernel_exe = paths::find_kernel(&data_root)
            .unwrap_or_else(|| data_root.join("cores").join("mihomo.exe"));
        // Never prune older kernel versions here: `kernel_exe` only exists on
        // disk at this point and has NOT been started or verified in this
        // session. Pruning runs after a real start passes G2/G3/G4
        // (`prune_verified_kernel_if_running`) so an offline update that
        // cannot start keeps its previous version available for rollback.
        let loaded_prefs = prefs::load(&data_root);
        let km = KernelManager::new(data_root.clone(), kernel_exe);
        km.set_desired_rule_mode(&loaded_prefs.last_rule_mode);
        km.load_saved_selections(loaded_prefs.selected_proxies.clone());
        let workflow = Arc::new(Workflow::new(data_root.clone(), km).with_manual_start());
        let stats = Arc::new(traffic_stats::TrafficStats::open(&data_root));
        let install_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(std::path::PathBuf::from))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| data_root.clone()));
        let app_updater = Arc::new(app_update::AppUpdater::new(data_root.clone(), install_dir));
        // The traffic collector folds every sample straight into `stats`.
        let mut rings = obs::Rings::default();
        rings.stats = Some(Arc::clone(&stats));
        AppState {
            workflow,
            mode: Mutex::new(ModeMachine::new()),
            mode_op: Mutex::new(()),
            shutting_down: AtomicBool::new(false),
            shutdown_started: AtomicBool::new(false),
            shutdown_finished: AtomicBool::new(false),
            quit_exit_code: std::sync::atomic::AtomicI32::new(0),
            quit_worker_spawned: AtomicBool::new(false),
            mode_switches: AtomicUsize::new(0),
            rule_retry: Mutex::new(None),
            proxy: aether_sys::default_proxy_controller(),
            tun: aether_sys::default_tun_controller(),
            obs: Arc::new(Mutex::new(rings)),
            collectors: obs::CollectorHandle::new(),
            prefs: Mutex::new(loaded_prefs),
            stats,
            app_updater,
            pending_main_bounds: Mutex::new(None),
            bounds_seq: AtomicU64::new(0),
            bounds_flushing: AtomicBool::new(false),
            main_window_ready: AtomicBool::new(false),
            floating_placement: Mutex::default(),
        }
    }

    /// Hold the proxy-mode operation lock for the lifetime of the guard.
    ///
    /// A TUN bootstrap may keep it for a minute (UAC prompt + pipe wait), so
    /// every caller must run off the WebView's main thread.
    pub fn begin_mode_op(&self) -> std::sync::MutexGuard<'_, ()> {
        self.mode_op.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Try to take the proxy-mode operation lock within `timeout`.
    ///
    /// For callers on the WebView's main thread: they must never sit behind a
    /// pending UAC prompt, so they give up and report "busy" instead.
    pub fn try_begin_mode_op(
        &self,
        timeout: std::time::Duration,
    ) -> Option<std::sync::MutexGuard<'_, ()>> {
        use std::sync::TryLockError;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match self.mode_op.try_lock() {
                Ok(guard) => return Some(guard),
                // Poisoned only means some earlier operation panicked while
                // holding the lock; the state is re-derived on every operation,
                // so taking it over is safe.
                Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
                Err(TryLockError::WouldBlock) => {}
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    /// Mark the app as shutting down. A mode switch that is still queued behind
    /// the mode-op lock sees this and gives up instead of starting a kernel
    /// after the teardown.
    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    /// `true` exactly once (the first caller wins); later exit paths return
    /// `false` and leave teardown to the winner instead of running a second
    /// concurrent cleanup or exiting before it finishes.
    pub fn mark_shutdown_cleanup_started(&self) -> bool {
        !self.shutdown_started.swap(true, Ordering::SeqCst)
    }

    pub fn mark_shutdown_cleanup_finished(&self) {
        self.shutdown_finished.store(true, Ordering::SeqCst);
    }

    pub fn is_shutdown_cleanup_finished(&self) -> bool {
        self.shutdown_finished.load(Ordering::SeqCst)
    }

    /// Current launch preferences (cheap clone).
    pub fn prefs_snapshot(&self) -> prefs::AppPrefs {
        self.prefs.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Read, modify, persist and commit the launch preferences **under one
    /// lock**.
    ///
    /// The main window, the floating ball and the tray each change a different
    /// field (close behaviour, floating-ball position, remembered mode). A
    /// caller that snapshots, patches and writes back on its own would drop
    /// whatever another caller committed in between, so every writer goes
    /// through here.
    pub fn update_prefs<F>(&self, mutate: F) -> Result<prefs::AppPrefs, String>
    where
        F: FnOnce(&mut prefs::AppPrefs),
    {
        let mut guard = self.prefs.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = guard.clone();
        mutate(&mut next);
        prefs::save(&self.workflow.data_root, &next)?;
        *guard = next.clone();
        Ok(next)
    }

    /// Remember the proxy mode that was just applied successfully.
    pub fn remember_mode(&self, mode: ProxyMode) {
        if self.prefs_snapshot().last_mode == mode {
            return;
        }
        if let Err(e) = self.update_prefs(|p| p.last_mode = mode) {
            eprintln!("warning: could not persist last_mode: {e}");
        }
    }

    /// Remember the outbound rule mode (`rule` | `global` | `direct`) across restarts.
    pub fn remember_rule_mode(&self, mode: &str) {
        let norm = prefs::normalize_rule_mode(mode);
        self.workflow.kernel.set_desired_rule_mode(norm);
        if self.prefs_snapshot().last_rule_mode == norm {
            return;
        }
        if let Err(e) = self.update_prefs(|p| p.last_rule_mode = norm.to_string()) {
            eprintln!("warning: could not persist last_rule_mode: {e}");
        }
    }

    /// Remember a manual node selection for the active profile across restarts.
    pub fn remember_proxy_selection(&self, group: &str, member: &str) {
        let Some(pid) = self
            .workflow
            .kernel
            .running_target()
            .0
            .or_else(|| commands::active_profile_id(self))
        else {
            return;
        };
        self.workflow.kernel.record_selection(&pid, group, member);
        let unchanged = self
            .prefs_snapshot()
            .selected_proxies
            .get(&pid)
            .and_then(|g| g.get(group))
            .map(|m| m == member)
            .unwrap_or(false);
        if unchanged {
            return;
        }
        if let Err(e) = self.update_prefs(|p| {
            p.selected_proxies
                .entry(pid.clone())
                .or_default()
                .insert(group.to_string(), member.to_string());
        }) {
            eprintln!("warning: could not persist selected_proxies: {e}");
        }
    }

    /// Register the TUN helper hooks on the kernel manager. The hooks build the
    /// TUN config from a `final.yaml` path and talk to `aether-service`.
    pub fn install_tun_hooks(&self) {
        let data_root = self.workflow.data_root.clone();
        let wf = Arc::clone(&self.workflow);
        let start: Arc<
            dyn Fn(&std::path::Path) -> Result<(u16, String, Option<u32>), String> + Send + Sync,
        > = Arc::new(move |final_path: &std::path::Path| {
            let _ = kernel::ensure_geo_databases(&data_root);
            let rule_mode = wf.kernel.desired_rule_mode();
            let (config, port, secret) =
                crate::tun_config::prepare_tun_config_from_final_with_mode(
                    &data_root,
                    final_path,
                    Some(&rule_mode),
                )?;
            let ctl = aether_sys::default_tun_controller();
            let status = ctl
                .start(&config.to_string_lossy(), &data_root.to_string_lossy())
                .map_err(|e| format!("start TUN helper: {e}"))?;
            if !status.running {
                return Err("TUN helper reported not running".to_string());
            }
            // Carry the kernel PID out so `runtime_metrics` can read it from
            // memory instead of asking the helper's pipe on every poll.
            Ok((port, secret, status.pid))
        });
        let stop: Arc<dyn Fn() -> Result<(), String> + Send + Sync> = Arc::new(|| {
            let ctl = aether_sys::default_tun_controller();
            match ctl.stop() {
                Ok(()) => Ok(()),
                Err(aether_sys::SysError::HelperUnavailable(_)) => Ok(()),
                Err(e) => Err(format!("stop TUN: {e}")),
            }
        });
        self.workflow
            .kernel
            .set_tun_hooks(kernel::TunHooks { start, stop });
    }

    /// The kernel lifecycle machine lives inside `KernelManager` so that gate
    /// transitions and the proxy invariant always share one source of truth.
    pub fn kernel_machine(&self) -> std::sync::MutexGuard<'_, KernelMachine> {
        self.workflow.kernel.machine()
    }

    pub fn mode_machine(&self) -> std::sync::MutexGuard<'_, ModeMachine> {
        self.mode.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn proxy_controller(&self) -> &dyn SystemProxyController {
        self.proxy.as_ref()
    }

    pub fn tun_controller(&self) -> &dyn TunController {
        self.tun.as_ref()
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// Clamp remembered main-window bounds (physical pixels) onto a visible monitor.
fn clamp_main_window_bounds(
    window: &WebviewWindow,
    bounds: prefs::WindowBounds,
) -> prefs::WindowBounds {
    let cx = bounds.x.saturating_add((bounds.width / 2) as i32);
    let cy = bounds.y.saturating_add((bounds.height / 2) as i32);
    let monitors = window.available_monitors().unwrap_or_default();
    let monitor = monitors
        .iter()
        .find(|m| {
            let pos = m.position();
            let size = m.size();
            cx >= pos.x
                && cx < pos.x + size.width as i32
                && cy >= pos.y
                && cy < pos.y + size.height as i32
        })
        .or_else(|| {
            monitors.iter().find(|m| {
                let pos = m.position();
                let size = m.size();
                let right = bounds.x.saturating_add(bounds.width as i32);
                let bottom = bounds.y.saturating_add(bounds.height as i32);
                bounds.x < pos.x + size.width as i32
                    && right > pos.x
                    && bounds.y < pos.y + size.height as i32
                    && bottom > pos.y
            })
        })
        .cloned()
        .or_else(|| window.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return bounds;
    };
    let mon_pos = monitor.position();
    let mon_size = monitor.size();
    let scale = monitor.scale_factor();
    let mon_w = mon_size.width.max(1);
    let mon_h = mon_size.height.max(1);
    let min_w = ((960.0 * scale).round() as u32).min(mon_w);
    let min_h = ((640.0 * scale).round() as u32).min(mon_h);
    let width = bounds.width.clamp(min_w, mon_w);
    let height = bounds.height.clamp(min_h, mon_h);
    let max_x = mon_pos.x + mon_w as i32 - width as i32;
    let max_y = mon_pos.y + mon_h as i32 - height as i32;
    prefs::WindowBounds {
        x: bounds.x.clamp(mon_pos.x.min(max_x), max_x.max(mon_pos.x)),
        y: bounds.y.clamp(mon_pos.y.min(max_y), max_y.max(mon_pos.y)),
        width,
        height,
        maximized: bounds.maximized,
    }
}

/// Restore the main window's saved position, size, and maximized state.
fn restore_main_window_bounds(window: &WebviewWindow, prefs: &prefs::AppPrefs) {
    let Some(saved) = prefs.main_window_bounds else {
        return;
    };
    let clamped = clamp_main_window_bounds(window, saved);
    let _ = window.set_size(PhysicalSize::new(clamped.width, clamped.height));
    let _ = window.set_position(PhysicalPosition::new(clamped.x, clamped.y));
    if clamped.maximized {
        let _ = window.maximize();
    }
}

/// Synchronously persist any pending main-window bounds update.
pub(crate) fn flush_main_window_bounds(state: &AppState) {
    let pending = state
        .pending_main_bounds
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    if let Some(bounds) = pending {
        if let Err(e) = state.update_prefs(|p| p.main_window_bounds = Some(bounds)) {
            eprintln!("warning: could not persist main_window_bounds: {e}");
        }
    }
}

/// Record the main window's current bounds and schedule a debounced save.
fn record_main_window_bounds(app: &AppHandle, window: &tauri::Window) {
    let state = app.state::<AppState>();
    if !state.main_window_ready.load(Ordering::SeqCst) {
        return;
    }
    if window.is_minimized().unwrap_or(false) {
        return;
    }
    let is_max = window.is_maximized().unwrap_or(false);
    let next = if is_max {
        let prev = state
            .pending_main_bounds
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .or_else(|| state.prefs_snapshot().main_window_bounds);
        if let Some(mut b) = prev {
            b.maximized = true;
            b
        } else {
            let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) else {
                return;
            };
            prefs::WindowBounds {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
                maximized: true,
            }
        }
    } else {
        let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) else {
            return;
        };
        if pos.x <= -16000 || pos.y <= -16000 || size.width < 300 || size.height < 200 {
            return;
        }
        prefs::WindowBounds {
            x: pos.x,
            y: pos.y,
            width: size.width,
            height: size.height,
            maximized: false,
        }
    };
    *state
        .pending_main_bounds
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(next);
    state.bounds_seq.fetch_add(1, Ordering::SeqCst);
    if !state.bounds_flushing.swap(true, Ordering::SeqCst) {
        let handle = app.clone();
        std::thread::spawn(move || {
            loop {
                let Some(state) = handle.try_state::<AppState>() else {
                    break;
                };
                let seen = state.bounds_seq.load(Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(350));
                if state.bounds_seq.load(Ordering::SeqCst) == seen {
                    flush_main_window_bounds(&state);
                    state.bounds_flushing.store(false, Ordering::SeqCst);
                    // Re-check in case an event slipped in right before clearing the flag.
                    if state.bounds_seq.load(Ordering::SeqCst) != seen
                        && !state.bounds_flushing.swap(true, Ordering::SeqCst)
                    {
                        continue;
                    }
                    break;
                }
            }
        });
    }
}

/// Explicit 64×64 RGBA main window / taskbar icons so Windows never falls back
/// to a blank icon when restoring or recreating the window.
fn window_icon_for(kernel_up: bool) -> tauri::image::Image<'static> {
    const WIN_ICON_ON: &[u8] = include_bytes!("../icons/window-on-64x64.rgba");
    const WIN_ICON_OFF: &[u8] = include_bytes!("../icons/window-off-64x64.rgba");
    let raw = if kernel_up { WIN_ICON_ON } else { WIN_ICON_OFF };
    tauri::image::Image::new_owned(raw.to_vec(), 64, 64)
}

fn apply_main_window_icon(window: &WebviewWindow, kernel_up: bool) {
    let _ = window.set_icon(window_icon_for(kernel_up));
}

/// Reliably restore, unminimize, bring to foreground, and re-apply the taskbar
/// icon of an existing main window. Must run on the event-loop thread.
fn reveal_main_window(app: &AppHandle, window: &WebviewWindow) {
    let state = app.state::<AppState>();
    let prefs = state.prefs_snapshot();
    let kernel_up = state.workflow.kernel.active_kernel() != kernel::ActiveKernel::None;
    let _ = window.unminimize();
    if let Ok(pos) = window.outer_position() {
        if pos.x <= -16000 || pos.y <= -16000 {
            restore_main_window_bounds(window, &prefs);
        }
    }
    let _ = window.show();
    // Break Windows foreground focus lock when waking from tray / minimized / floating ball.
    let was_top = window.is_always_on_top().unwrap_or(false);
    if !was_top {
        let _ = window.set_always_on_top(true);
        let _ = window.set_always_on_top(false);
    }
    let _ = window.set_focus();
    apply_main_window_icon(window, kernel_up);
}

/// Create the main window (or focus the existing one). Must run on the event
/// loop thread, never directly inside a synchronous event handler.
fn create_or_focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        reveal_main_window(app, &window);
        return;
    }
    let state = app.state::<AppState>();
    state.main_window_ready.store(false, Ordering::SeqCst);
    let prefs = state.prefs_snapshot();
    let kernel_up = state.workflow.kernel.active_kernel() != kernel::ActiveKernel::None;
    match WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App("index.html".into()))
        .title("Aether Clash")
        .decorations(false)
        .visible(false)
        .inner_size(1240.0, 800.0)
        .min_inner_size(960.0, 640.0)
        .build()
    {
        Ok(window) => {
            apply_main_window_icon(&window, kernel_up);
            restore_main_window_bounds(&window, &prefs);
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            state.main_window_ready.store(true, Ordering::SeqCst);
        }
        Err(err) => eprintln!("failed to create main window: {err}"),
    }
}

/// Show / restore / re-create the main window from a tray, menu, or floating
/// ball click. Always runs on the event-loop thread and collapses an expanded
/// floating panel so it never covers or steals focus from the main window.
fn request_show_main_window(app: &AppHandle) {
    let actor = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(floating) = actor.get_webview_window(FLOATING_WINDOW_LABEL) {
            set_floating_expanded(&floating, false);
        }
        create_or_focus_main_window(&actor);
        SHOW_QUEUED.store(false, Ordering::SeqCst);
    });
}

// ---------------------------------------------------------------------------
// Floating ball (independent, always-on-top, transparent window)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FloatingPlacement {
    return_position: Option<(i32, i32)>,
}

impl FloatingPlacement {
    fn is_expanded(&self) -> bool {
        self.return_position.is_some()
    }

    fn expand(&mut self, position: (i32, i32)) -> bool {
        if self.is_expanded() {
            return false;
        }
        self.return_position = Some(position);
        true
    }

    fn collapse(&mut self) -> Option<(i32, i32)> {
        self.return_position.take()
    }
}

fn fit_floating_position(
    position: (i32, i32),
    origin: (i32, i32),
    monitor_size: (u32, u32),
    logical_size: (f64, f64),
    scale: f64,
) -> (i32, i32) {
    let fit = |value: i32, start: i32, length: u32, logical: f64| {
        let pixels = (logical * scale).round() as u32;
        value.clamp(start, start.saturating_add_unsigned(length.saturating_sub(pixels)))
    };
    (
        fit(position.0, origin.0, monitor_size.0, logical_size.0),
        fit(position.1, origin.1, monitor_size.1, logical_size.1),
    )
}

/// Clamp a remembered floating-ball position (physical pixels) onto the monitor
/// that contains it, falling back to the primary one — so a ball that was
/// dragged off-screen or left on a monitor that no longer exists (or has a
/// different resolution) is still reachable.
fn clamp_floating_position(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    logical_w: f64,
    logical_h: f64,
) -> (i32, i32) {
    let on_monitor = window.available_monitors().unwrap_or_default().into_iter().find(|m| {
        let pos = m.position();
        let size = m.size();
        x >= pos.x
            && x < pos.x + size.width as i32
            && y >= pos.y
            && y < pos.y + size.height as i32
    });
    let monitor = match on_monitor {
        Some(m) => Some(m),
        None => window.primary_monitor().ok().flatten(),
    };
    let Some(monitor) = monitor else {
        return (x, y);
    };
    let size = monitor.size();
    let pos = monitor.position();
    fit_floating_position(
        (x, y), (pos.x, pos.y), (size.width, size.height),
        (logical_w, logical_h), monitor.scale_factor(),
    )
}

/// Create the floating-ball window (collapsed) or show the existing one.
fn show_floating_window(app: &AppHandle) {
    let prefs = app.state::<AppState>().prefs_snapshot();
    let (cw, ch) = floating_collapsed_size(prefs.floating_style);
    if let Some(window) = app.get_webview_window(FLOATING_WINDOW_LABEL) {
        let is_expanded = app.state::<AppState>().floating_placement().is_expanded();
        if !is_expanded {
            let _ = window.set_size(LogicalSize::new(cw, ch));
            clamp_floating_window_to_monitor(&window, cw, ch);
        }
        let _ = window.show();
        let _ = window.emit(FLOATING_STYLE_EVENT, prefs.floating_style);
        let _ = window.emit(FLOATING_VISIBILITY_EVENT, true);
        return;
    }
    let builder = WebviewWindowBuilder::new(
        app,
        FLOATING_WINDOW_LABEL,
        WebviewUrl::App("index.html".into()),
    )
    .title("Aether Clash 悬浮球")
    .decorations(false)
    .transparent(true)
    // No native frame / drop shadow: a native shadow would paint a dark
    // rectangle around the transparent window — the widget draws its own.
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(false)
    .inner_size(cw, ch)
    .initialization_script(FLOATING_VIEW_SCRIPT);
    match builder.build() {
        Ok(window) => {
            // The remembered position is in **physical** pixels (what the
            // frontend gets from `outer_position`), so it is applied through
            // the same coordinate space — and clamped, because the monitor it
            // was saved on may be gone or have a different resolution.
            let (x, y) = prefs.floating_pos.unwrap_or((96, 160));
            let (cx, cy) = clamp_floating_position(&window, x, y, cw, ch);
            let _ = window.set_position(PhysicalPosition::new(cx, cy));
        }
        Err(err) => eprintln!("failed to create floating window: {err}"),
    }
}

fn hide_floating_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(FLOATING_WINDOW_LABEL) {
        // Tell the frontend first: a hidden ball must stop collecting (status,
        // traffic, proxies, connections, delay probes) until it is shown again.
        let _ = window.emit(FLOATING_VISIBILITY_EVENT, false);
        set_floating_expanded(&window, false);
        let _ = window.hide();
    }
}

/// Toggle the floating ball and persist the choice. Runs off the caller's
/// thread: the preference file write and the window work must not happen
/// inside a synchronous window / tray event handler.
fn set_floating_enabled(app: &AppHandle, enabled: bool) {
    let handle = app.clone();
    std::thread::spawn(move || {
        let state = handle.state::<AppState>();
        if let Err(e) = state.update_prefs(|p| p.floating_enabled = enabled) {
            eprintln!("could not persist floating ball preference: {e}");
        }
        let actor = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if enabled {
                show_floating_window(&actor);
            } else {
                hide_floating_window(&actor);
            }
        });
        request_tray_sync(&handle);
        commands::notify_state_changed(&handle);
    });
}

/// Pull `window` back onto its monitor when a logical size `(w, h)` would
/// make its right or bottom edge overhang.
fn clamp_floating_window_to_monitor(window: &WebviewWindow, w: f64, h: f64) {
    if let Ok(pos) = window.outer_position() {
        let monitor = match window.current_monitor() {
            Ok(Some(m)) => Some(m),
            _ => window.primary_monitor().ok().flatten(),
        };
        if let Some(monitor) = monitor {
            // The window size above is logical; the monitor and the window
            // position are physical, so convert before comparing.
            let mon_pos = monitor.position();
            let mon_size = monitor.size();
            let (left, top) = fit_floating_position(
                (pos.x, pos.y), (mon_pos.x, mon_pos.y), (mon_size.width, mon_size.height),
                (w, h), monitor.scale_factor(),
            );
            let _ = window.set_position(PhysicalPosition::new(left, top));
        }
    }
}

/// Apply a clamped logical size to the expanded floating panel, capping it to
/// the current monitor's logical bounds so a saved size never overflows a
/// smaller screen. Returns the effective `(width, height)`.
fn apply_floating_panel_size(window: &WebviewWindow, width: u32, height: u32) -> (u32, u32) {
    let (mut w, mut h) = clamp_floating_size(width, height);
    let monitor = match window.current_monitor() {
        Ok(Some(m)) => Some(m),
        _ => window.primary_monitor().ok().flatten(),
    };
    if let Some(monitor) = monitor {
        let scale = window.scale_factor().unwrap_or(1.0);
        let mon_size = monitor.size();
        let max_w = ((mon_size.width as f64 / scale - 24.0)
            .floor()
            .max(FLOATING_MIN_SIZE.0 as f64)) as u32;
        let max_h = ((mon_size.height as f64 / scale - 48.0)
            .floor()
            .max(FLOATING_MIN_SIZE.1 as f64)) as u32;
        w = w.min(max_w);
        h = h.min(max_h);
    }
    let _ = window.set_size(LogicalSize::new(w as f64, h as f64));
    clamp_floating_window_to_monitor(window, w as f64, h as f64);
    (w, h)
}

/// Resize the floating window between the collapsed sphere and the panel,
/// pull it back onto the screen when the new size would hang over an edge (the
/// ball usually sits near the right / bottom edge, and the panel is much
/// bigger than the sphere), and tell its frontend which shape is showing.
fn set_floating_expanded(window: &WebviewWindow, expanded: bool) {
    let state = window.state::<AppState>();
    let prefs = state.prefs_snapshot();
    if expanded {
        let position = window.outer_position().ok().map(|pos| (pos.x, pos.y))
            .or(prefs.floating_pos).unwrap_or((96, 160));
        if !state.floating_placement().expand(position) {
            return;
        }
        let (w, h) = prefs.floating_size.unwrap_or(FLOATING_DEFAULT_SIZE);
        apply_floating_panel_size(window, w, h);
    } else {
        let position = state.floating_placement().collapse();
        let Some((left, top)) = position else { return };
        let (w, h) = floating_collapsed_size(prefs.floating_style);
        let (left, top) = clamp_floating_position(window, left, top, w, h);
        let _ = window.set_size(LogicalSize::new(w, h));
        let _ = window.set_position(PhysicalPosition::new(left, top));
    }
    let _ = window.emit(FLOATING_EXPANDED_EVENT, expanded);
}

/// Show / hide the floating ball from the frontend (the title-bar button and the
/// settings switch end up here) and persist the choice. Returns the state that
/// took effect.
#[tauri::command]
fn floating_toggle(app: AppHandle, enabled: Option<bool>) -> Result<bool, String> {
    let state = app.state::<AppState>();
    // Read + write under one lock: a toggle must not resurrect a position or
    // close behaviour another caller committed a moment ago.
    let saved = state.update_prefs(|p| {
        p.floating_enabled = enabled.unwrap_or(!p.floating_enabled);
    })?;
    let next = saved.floating_enabled;
    // Window work never happens inside the IPC handler.
    let handle = app.clone();
    std::thread::spawn(move || {
        let actor = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if next {
                show_floating_window(&actor);
            } else {
                hide_floating_window(&actor);
            }
        });
        request_tray_sync(&handle);
        commands::notify_state_changed(&handle);
    });
    Ok(next)
}

/// Resize the floating window (collapsed sphere ↔ panel) from its own frontend.
#[tauri::command]
fn floating_set_expanded(window: WebviewWindow, expanded: bool) -> Result<(), String> {
    if window.label() != FLOATING_WINDOW_LABEL {
        return Err("not the floating window".to_string());
    }
    set_floating_expanded(&window, expanded);
    Ok(())
}

/// Remember where the user dropped the floating ball (physical pixels, the
/// space `outer_position` reports). Called once per drag, on release.
#[tauri::command]
fn floating_save_pos(state: tauri::State<'_, AppState>, x: i32, y: i32) -> Result<(), String> {
    if state.floating_placement().is_expanded() {
        return Ok(());
    }
    state.update_prefs(|p| p.floating_pos = Some((x, y))).map(|_| ())
}

/// Resize the expanded floating panel (logical pixels) and optionally persist
/// the size in `app_prefs.json`. Returns the effective clamped `(w, h)`.
#[tauri::command]
fn floating_set_size(
    app: AppHandle,
    window: WebviewWindow,
    width: u32,
    height: u32,
    persist: bool,
) -> Result<(u32, u32), String> {
    if window.label() != FLOATING_WINDOW_LABEL {
        return Err("not the floating window".to_string());
    }
    let state = app.state::<AppState>();
    if !state.floating_placement().is_expanded() {
        return Ok(state.prefs_snapshot().floating_size.unwrap_or(FLOATING_DEFAULT_SIZE));
    }
    let (w, h) = apply_floating_panel_size(&window, width, height);
    if persist {
        state.update_prefs(|p| p.floating_size = Some((w, h)))?;
    }
    Ok((w, h))
}

/// Switch the collapsed floating widget style (`orb` | `cat`), persist it, and
/// live-resize the collapsed window around its center point without disturbing
/// an expanded panel.
#[tauri::command]
fn floating_set_style(
    app: AppHandle,
    style: prefs::FloatingStyle,
) -> Result<prefs::AppPrefs, String> {
    let state = app.state::<AppState>();
    let prev_style = state.prefs_snapshot().floating_style;
    let saved = state.update_prefs(|p| p.floating_style = style)?;
    let handle = app.clone();
    std::thread::spawn(move || {
        let actor = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if let Some(window) = actor.get_webview_window(FLOATING_WINDOW_LABEL) {
                let is_expanded = actor.state::<AppState>().floating_placement().is_expanded();
                if !is_expanded {
                    let (old_w, old_h) = floating_collapsed_size(prev_style);
                    let (new_w, new_h) = floating_collapsed_size(style);
                    let scale = window.scale_factor().unwrap_or(1.0);
                    if let Ok(pos) = window.outer_position() {
                        let dx = ((old_w - new_w) * scale / 2.0).round() as i32;
                        let dy = ((old_h - new_h) * scale / 2.0).round() as i32;
                        let _ = window.set_position(PhysicalPosition::new(pos.x + dx, pos.y + dy));
                    }
                    let _ = window.set_size(LogicalSize::new(new_w, new_h));
                    clamp_floating_window_to_monitor(&window, new_w, new_h);
                }
                let _ = window.emit(FLOATING_STYLE_EVENT, style);
            }
        });
        commands::notify_state_changed(&handle);
    });
    Ok(saved)
}

/// Show the main window from the floating ball / tray.
#[tauri::command]
fn floating_show_main(app: AppHandle) {
    request_show_main_window(&app);
}

// ---------------------------------------------------------------------------
// Tray menu
// ---------------------------------------------------------------------------

/// The tray menu's state-dependent items, kept so their check marks and enabled
/// state can be updated in place. A native check mark is the only way to show
/// "current" inside a Win32 popup menu, so the menu is built once and these
/// handles are refreshed whenever the backend state changes.
struct TrayMenuHandles {
    proxy_direct: CheckMenuItem<Wry>,
    proxy_system: CheckMenuItem<Wry>,
    proxy_tun: CheckMenuItem<Wry>,
    rule_mode: CheckMenuItem<Wry>,
    global_mode: CheckMenuItem<Wry>,
    direct_mode: CheckMenuItem<Wry>,
    floating: CheckMenuItem<Wry>,
    kernel_start: MenuItem<Wry>,
    kernel_restart: MenuItem<Wry>,
    kernel_stop: MenuItem<Wry>,
    copy_address: MenuItem<Wry>,
}

impl TrayMenuHandles {
    /// Re-apply check marks / enabled state from the live backend state.
    fn sync(&self, mode: ProxyMode, rule_mode: &str, kernel_up: bool, floating: bool) {
        let _ = self.proxy_direct.set_checked(mode == ProxyMode::Direct);
        let _ = self.proxy_system.set_checked(mode.system_proxy());
        let _ = self.proxy_tun.set_checked(mode.tun());
        let _ = self.rule_mode.set_checked(rule_mode == "rule");
        let _ = self.global_mode.set_checked(rule_mode == "global");
        let _ = self.direct_mode.set_checked(rule_mode == "direct");
        let _ = self.floating.set_checked(floating);
        let _ = self.kernel_start.set_enabled(!kernel_up);
        let _ = self.kernel_stop.set_enabled(kernel_up);
        let _ = self.kernel_restart.set_enabled(kernel_up);
        let _ = self.copy_address.set_enabled(kernel_up);
    }
}

/// Coalesces "refresh the tray menu" requests: a burst of focus / menu events
/// must not spawn a thread per event.
static TRAY_SYNC_QUEUED: AtomicBool = AtomicBool::new(false);
/// Last applied tray icon state (`0` = unset, `1` = stopped, `2` = running).
static TRAY_ICON_STATE: AtomicU8 = AtomicU8::new(0);

/// Transparent 32×32 RGBA brand tray icons (dormant slate vs active gradient).
fn tray_icon_for(kernel_up: bool) -> tauri::image::Image<'static> {
    const TRAY_ICON_ON: &[u8] = include_bytes!("../icons/tray-on-32x32.rgba");
    const TRAY_ICON_OFF: &[u8] = include_bytes!("../icons/tray-off-32x32.rgba");
    let raw = if kernel_up { TRAY_ICON_ON } else { TRAY_ICON_OFF };
    tauri::image::Image::new_owned(raw.to_vec(), 32, 32)
}

/// Refresh the tray menu's check marks, icon and tooltip on a worker thread.
///
/// Reading the outbound mode asks the running kernel for `GET /configs` (a
/// blocking HTTP round-trip with a 1.5 s budget), so this must never run on
/// the event-loop thread — which is exactly where focus and tray-menu events
/// are delivered.
pub(crate) fn request_tray_sync(app: &AppHandle) {
    if TRAY_SYNC_QUEUED.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        if let Some(state) = handle.try_state::<AppState>() {
            let kernel_up = state.workflow.kernel.active_kernel() != kernel::ActiveKernel::None;
            if let Some(handles) = handle.try_state::<TrayMenuHandles>() {
                let mode = if kernel_up { state.mode_machine().mode() } else { state.prefs_snapshot().last_mode };
                let rule_mode = if kernel_up {
                    state
                        .workflow
                        .kernel
                        .rule_mode()
                        .unwrap_or_else(|_| "rule".to_string())
                } else {
                    "rule".to_string()
                };
                let floating = state.prefs_snapshot().floating_enabled;
                handles.sync(mode, &rule_mode, kernel_up, floating);
            }
            if let Some(tray) = handle.tray_by_id(TRAY_ID) {
                let desired = if kernel_up { 2 } else { 1 };
                if TRAY_ICON_STATE.swap(desired, Ordering::SeqCst) != desired {
                    let _ = tray.set_icon(Some(tray_icon_for(kernel_up)));
                    let win_handle = handle.clone();
                    let _ = handle.run_on_main_thread(move || {
                        if let Some(main_win) = win_handle.get_webview_window(MAIN_WINDOW_LABEL) {
                            apply_main_window_icon(&main_win, kernel_up);
                        }
                    });
                }
                let _ = tray.set_tooltip(Some(tray_tooltip(&state)));
            }
        }
        TRAY_SYNC_QUEUED.store(false, Ordering::SeqCst);
    });
}

/// Group every built-in config routes through (`MATCH,🚀 节点选择`).
const PRIMARY_GROUP: &str = "🚀 节点选择";
/// mihomo's built-in global selector (used by `mode: global`).
const GLOBAL_GROUP: &str = "GLOBAL";
/// Longest `now` chain followed before giving up (defensive).
const MAX_OUTBOUND_DEPTH: usize = 16;

/// The node traffic actually leaves through in `rule_mode`.
///
/// Only the built-in entry groups are followed (`🚀 节点选择` for rule mode,
/// `GLOBAL` for global mode). A custom config without them resolves to `None`
/// rather than guessing — the tooltip then simply omits the node.
fn resolve_node(
    proxies: &std::collections::BTreeMap<String, serde_json::Value>,
    rule_mode: &str,
) -> Option<String> {
    if rule_mode == "direct" {
        return None; // the outbound-mode part of the tooltip already says 直连
    }
    let mut name: &str = if rule_mode == "global" {
        GLOBAL_GROUP
    } else {
        PRIMARY_GROUP
    };
    let mut seen = std::collections::HashSet::new();
    for _ in 0..MAX_OUTBOUND_DEPTH {
        if !seen.insert(name) {
            return None; // A → B → A: nothing concrete behind the loop
        }
        let entry = proxies.get(name)?;
        let is_group = entry.get("all").map(|v| v.is_array()).unwrap_or(false)
            || matches!(
                entry.get("type").and_then(|t| t.as_str()),
                Some("Selector" | "URLTest" | "Fallback" | "LoadBalance" | "Relay")
            );
        if !is_group {
            return Some(name.to_string());
        }
        name = entry.get("now")?.as_str()?;
    }
    None
}

fn mode_label(mode: ProxyMode) -> &'static str {
    match mode {
        ProxyMode::Direct => "直连",
        ProxyMode::SystemProxy => "系统代理",
        ProxyMode::Tun => "虚拟网卡",
        ProxyMode::Both => "系统代理 + TUN",
    }
}

fn kernel_label(state: KernelState) -> &'static str {
    match state {
        KernelState::Running => "运行中",
        KernelState::Verifying => "验证中",
        KernelState::Starting => "启动中",
        KernelState::Reloading => "重载中",
        KernelState::RollingBack => "回滚中",
        KernelState::Failed => "异常",
        KernelState::Stopped => "已停止",
    }
}

/// The tray tooltip: what the tray icon shows at a glance — kernel state, proxy
/// mode, outbound mode and the node traffic currently leaves through.
fn tray_tooltip(state: &AppState) -> String {
    let (kernel_state, mode) = {
        let kernel = state.kernel_machine();
        let mode = state.mode_machine();
        (kernel.state(), mode.mode())
    };
    let mut text = format!("Aether Clash · 内核{}", kernel_label(kernel_state));
    text.push_str(&format!(" · {}", mode_label(mode)));
    if matches!(kernel_state, KernelState::Running | KernelState::Verifying) {
        if let Ok(rule_mode) = state.workflow.kernel.rule_mode() {
            text.push_str(match rule_mode.as_str() {
                "global" => " · 全局",
                "direct" => " · 直连",
                _ => " · 规则",
            });
            if let Ok(proxies) = state.workflow.kernel.list_proxies() {
                if let Some(node) = resolve_node(&proxies, &rule_mode) {
                    text.push_str(&format!(" · {node}"));
                }
            }
        }
    }
    text
}

/// Build the tray menu once and remember its stateful items. The initial state
/// is "nothing running": `request_tray_sync` brings it up to date as soon as
/// the autostart thread has done its work.
fn build_tray_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let show = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let floating_item =
        CheckMenuItem::with_id(app, "floating", "桌面悬浮球", true, false, None::<&str>)?;

    // 代理接入 — the three mutually exclusive proxy modes.
    let proxy_direct =
        CheckMenuItem::with_id(app, "mode_direct", "直连", true, true, None::<&str>)?;
    let proxy_system = CheckMenuItem::with_id(
        app,
        "mode_system_proxy",
        "系统代理",
        true,
        false,
        None::<&str>,
    )?;
    let proxy_tun =
        CheckMenuItem::with_id(app, "mode_tun", "虚拟网卡 (TUN)", true, false, None::<&str>)?;
    let proxy_submenu = Submenu::with_items(
        app,
        "代理接入",
        true,
        &[&proxy_direct, &proxy_system, &proxy_tun],
    )?;

    // 出站模式 — mihomo rule / global / direct.
    let rule_item =
        CheckMenuItem::with_id(app, "outbound_rule", "规则", true, true, None::<&str>)?;
    let global_item =
        CheckMenuItem::with_id(app, "outbound_global", "全局", true, false, None::<&str>)?;
    let direct_item =
        CheckMenuItem::with_id(app, "outbound_direct", "直连", true, false, None::<&str>)?;
    let outbound_submenu = Submenu::with_items(
        app,
        "出站模式",
        true,
        &[&rule_item, &global_item, &direct_item],
    )?;

    let kernel_start = MenuItem::with_id(app, "kernel_start", "启动内核", true, None::<&str>)?;
    let kernel_restart = MenuItem::with_id(app, "kernel_restart", "重启内核", false, None::<&str>)?;
    let kernel_stop = MenuItem::with_id(app, "kernel_stop", "停止内核", false, None::<&str>)?;
    let kernel_submenu = Submenu::with_items(
        app,
        "内核",
        true,
        &[&kernel_start, &kernel_restart, &kernel_stop],
    )?;

    let refresh_sub =
        MenuItem::with_id(app, "refresh_subscription", "刷新当前订阅", true, None::<&str>)?;
    let copy_address =
        MenuItem::with_id(app, "copy_address", "复制代理地址", false, None::<&str>)?;
    let reset_proxy = MenuItem::with_id(app, "reset_proxy", "复位系统代理", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出程序", true, None::<&str>)?;

    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let sep3 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(
        app,
        &[
            &show,
            &floating_item,
            &sep1,
            &proxy_submenu,
            &outbound_submenu,
            &kernel_submenu,
            &sep2,
            &refresh_sub,
            &copy_address,
            &reset_proxy,
            &sep3,
            &quit,
        ],
    )?;

    // Managed exactly once (Tauri panics on a second `manage` of the same type).
    app.manage(TrayMenuHandles {
        proxy_direct,
        proxy_system,
        proxy_tun,
        rule_mode: rule_item,
        global_mode: global_item,
        direct_mode: direct_item,
        floating: floating_item,
        kernel_start,
        kernel_restart,
        kernel_stop,
        copy_address,
    });
    Ok(menu)
}

/// Run `f` on a worker thread: every tray action below can block (mode switch,
/// UAC prompt, kernel restart, clipboard) and must never run inside the
/// synchronous tray event handler.
fn spawn_tray_action<F>(app: &AppHandle, f: F)
where
    F: FnOnce(&AppHandle) + Send + 'static,
{
    let handle = app.clone();
    std::thread::spawn(move || f(&handle));
}

/// Apply an outbound (rule / global / direct) change from the tray.
fn tray_set_rule_mode(app: &AppHandle, mode: &'static str) {
    spawn_tray_action(app, move |handle| {
        let state = handle.state::<AppState>();
        if state.is_shutting_down() {
            return;
        }
        let _op = state.begin_mode_op();
        if state.is_shutting_down() {
            return;
        }
        match state.workflow.kernel.patch_mode(mode) {
            Ok(()) => state.remember_rule_mode(mode),
            Err(e) => eprintln!("tray outbound mode {mode} failed: {e}"),
        }
        request_tray_sync(handle);
        commands::notify_state_changed(handle);
    });
}

/// Switch proxy mode from the tray menu, then refresh the check marks.
fn tray_switch_mode(app: &AppHandle, target: ProxyMode) {
    spawn_tray_action(app, move |handle| {
        let state = handle.state::<AppState>();
        if let Err(e) = modes::switch_mode(&state, target, None) {
            eprintln!("tray mode switch to {} failed: {e}", target.as_str());
        }
        request_tray_sync(handle);
        commands::notify_state_changed(handle);
    });
}

/// Run a subscription apply started **outside the WebView** (tray menu) while
/// holding the mode-op lock, and converge collectors / cleanup afterwards.
///
/// Uses the same post-apply rule as the WebView path
/// (`commands::attach_obs_after_locked`): a successful apply re-attaches
/// collectors; a failed apply that rolled back successfully re-attaches to the
/// restored kernel's new controller endpoint (or stops collectors when nothing
/// is running); only a **failed rollback** converges to Direct and restores the
/// system proxy.
///
/// The lock is taken here, so the cleanup must use the `_locked` variant:
/// re-entering `stop_kernel_and_converge` would deadlock.
fn apply_outside_webview(
    state: &AppState,
    reason: &str,
    apply: impl FnOnce() -> crate::workflow::UpdateReport,
) {
    if state.is_shutting_down() {
        eprintln!("{reason}: app is shutting down, ignoring");
        return;
    }
    let _op = state.begin_mode_op();
    if state.is_shutting_down() {
        eprintln!("{reason}: app started shutting down while waiting for lock, ignoring");
        return;
    }
    let report = apply();
    commands::attach_obs_after_locked(state, &report);
    if !report.outcome.ok {
        eprintln!(
            "{reason} failed: {}",
            report.error.as_deref().unwrap_or("unknown error")
        );
    }
}

/// Start the kernel for the active subscription (full staging pipeline).
fn tray_kernel_start(app: &AppHandle) {
    spawn_tray_action(app, |handle| {
        let state = handle.state::<AppState>();
        let _op = state.begin_mode_op();
        if !state.is_shutting_down() {
            if let Err(error) = commands::start_with_preferences(&state, None) {
                eprintln!("tray start: {error}");
            }
        }
        request_tray_sync(handle);
        commands::notify_state_changed(handle);
    });
}

/// Restart the kernel with the config it is already serving (force re-apply).
fn tray_kernel_restart(app: &AppHandle) {
    spawn_tray_action(app, |handle| {
        let state = handle.state::<AppState>();
        apply_outside_webview(&state, "tray kernel restart", || {
            match commands::active_profile_id(&state) {
                Some(id) => state.workflow.reapply_override_forced(&id),
                None => state.workflow.ensure_running_forced(),
            }
        });
        request_tray_sync(handle);
        commands::notify_state_changed(handle);
    });
}

fn tray_kernel_stop(app: &AppHandle) {
    spawn_tray_action(app, |handle| {
        let state = handle.state::<AppState>();
        if let Err(e) = modes::stop_kernel_and_converge(&state, "tray stopped the kernel") {
            eprintln!("tray kernel stop: {e}");
        }
        request_tray_sync(handle);
        commands::notify_state_changed(handle);
    });
}

fn tray_refresh_subscription(app: &AppHandle) {
    spawn_tray_action(app, |handle| {
        let state = handle.state::<AppState>();
        let Some(id) = commands::active_profile_id(&state) else {
            eprintln!("tray refresh: no subscription configured");
            return;
        };
        apply_outside_webview(&state, "tray refresh", || {
            let getter = commands::subscription_getter(&state);
            let report = state.workflow.refresh_profile(&id, &getter, None);
            if !report.outcome.ok
                && report
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("no subscription url"))
                && state.workflow.local_source_for(&id).is_some()
            {
                let _ = state.workflow.sync_local_file(&id);
                return state.workflow.reapply_override(&id);
            }
            report
        });
        request_tray_sync(handle);
        commands::notify_state_changed(handle);
        let _ = handle.emit("aether://profiles-updated", ());
    });
}

fn tray_copy_proxy_address(app: &AppHandle) {
    spawn_tray_action(app, |handle| {
        let state = handle.state::<AppState>();
        let port = state.workflow.kernel.mixed_port();
        if let Err(e) = aether_sys::set_clipboard_text(&format!("http://127.0.0.1:{port}")) {
            eprintln!("tray copy proxy address failed: {e}");
        }
    });
}

fn tray_reset_proxy(app: &AppHandle) {
    spawn_tray_action(app, |handle| {
        let state = handle.state::<AppState>();
        match modes::reset_proxy(&state, false) {
            Ok(note) => eprintln!("tray reset proxy: {note}"),
            Err(e) => eprintln!("tray reset proxy failed: {e}"),
        }
        request_tray_sync(handle);
        commands::notify_state_changed(handle);
    });
}

fn tray_quit(app: &AppHandle) {
    spawn_tray_action(app, |handle| {
        request_quit(handle, 0);
    });
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let menu = build_tray_menu(app)?;

    // Transparent 32×32 RGBA brand icon (starts in stopped/dormant slate state).
    TRAY_ICON_STATE.store(1, Ordering::SeqCst);
    let icon = tray_icon_for(false);

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("Aether Clash · 内核已停止")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            match event.id.as_ref() {
                "show" => request_show_main_window(app),
                "floating" => {
                    // `CheckMenuItem` already flipped its own check mark when the
                    // item was clicked; the backend state is the authority, so
                    // the toggle reads it and the next sync corrects the mark.
                    let enabled = !app.state::<AppState>().prefs_snapshot().floating_enabled;
                    set_floating_enabled(app, enabled);
                }
                "mode_direct" => tray_switch_mode(app, ProxyMode::Direct),
                "mode_system_proxy" => tray_switch_mode(app, ProxyMode::SystemProxy),
                "mode_tun" => tray_switch_mode(app, ProxyMode::Tun),
                "outbound_rule" => tray_set_rule_mode(app, "rule"),
                "outbound_global" => tray_set_rule_mode(app, "global"),
                "outbound_direct" => tray_set_rule_mode(app, "direct"),
                "kernel_start" => tray_kernel_start(app),
                "kernel_restart" => tray_kernel_restart(app),
                "kernel_stop" => tray_kernel_stop(app),
                "refresh_subscription" => tray_refresh_subscription(app),
                "copy_address" => tray_copy_proxy_address(app),
                "reset_proxy" => tray_reset_proxy(app),
                "quit" => tray_quit(app),
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            let app = tray.app_handle();
            // The menu is about to open: make sure its check marks and enabled
            // items reflect the live state (never on the main thread).
            if matches!(
                event,
                TrayIconEvent::Click { .. } | TrayIconEvent::DoubleClick { .. }
            ) {
                request_tray_sync(app);
            }
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                request_show_main_window(app);
            }
        })
        .build(app)?;
    Ok(())
}

/// Handle `--reset-proxy` CLI (before starting the GUI).
fn try_cli_reset_proxy() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|a| a == "--reset-proxy") {
        return false;
    }
    let show_only = args.iter().any(|a| a == "--show");
    let ctl = aether_sys::default_proxy_controller();
    match ctl.load_snapshot() {
        Ok(Some(snapshot)) => {
            if show_only {
                println!(
                    "snapshot: {}",
                    serde_json::to_string_pretty(&snapshot).unwrap_or_default()
                );
            } else {
                match ctl.restore(&snapshot) {
                    Ok(outcome) => println!(
                        "reset-proxy: restored {} field(s), taken_over {}, unchanged {}",
                        outcome.restored.len(),
                        outcome.taken_over.len(),
                        outcome.unchanged.len()
                    ),
                    Err(e) => eprintln!("reset-proxy failed: {e}"),
                }
            }
        }
        Ok(None) => println!("reset-proxy: no leftover proxy snapshot"),
        Err(e) => eprintln!("reset-proxy: {e}"),
    }
    true
}

/// Background kernel health monitor (Rust thread, independent of the WebView).
///
/// Runs every 3 s for the whole process lifetime: it must not depend on any
/// window (the main one can be hidden to the tray, and the floating ball is
/// optional), so this thread is what restores the system proxy when the kernel
/// dies unexpectedly. It also covers the helper-owned TUN kernel.
fn spawn_health_monitor(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(3));
        // `try_state` returns None once the app is shutting down.
        let Some(state) = app.try_state::<AppState>() else {
            break;
        };
        if let Some(msg) = modes::check_kernel_health(&state) {
            eprintln!("health monitor: {msg}");
            request_tray_sync(&app);
            commands::notify_state_changed(&app);
        }
    });
}

/// Prune older `cores/<version>/` binaries only when a kernel is actually
/// running right now and (for the sidecar) is serving from `km.kernel_exe()`
/// itself. Never called at mere startup from `AppState::new`.
pub(crate) fn prune_verified_kernel_if_running(state: &AppState) {
    let km = &state.workflow.kernel;
    match km.active_kernel() {
        kernel::ActiveKernel::Sidecar => {
            if let Some(keep) = km.sidecar_exe() {
                if km.controller_info().is_none() {
                    return;
                }
                let _ = kernel_update::prune_old_versions(&km.data_root, &keep);
            }
        }
        kernel::ActiveKernel::Tun => {
            // The helper resolves the binary itself; only prune when a concrete
            // binary in cores/<version>/ is configured and controller answers.
            if km.controller_info().is_some() {
                if let Some(keep) = paths::find_kernel(&km.data_root) {
                    let _ = kernel_update::prune_old_versions(&km.data_root, &keep);
                }
            }
        }
        kernel::ActiveKernel::None => {}
    }
}

/// List healthy (non-quarantined) kernel binaries under `cores/<version>/`
/// sorted by semantic version, newest first. Excludes `exclude_exe`.
fn list_alternative_kernels(
    data_root: &std::path::Path,
    exclude_exe: &std::path::Path,
) -> Vec<(String, std::path::PathBuf)> {
    let mut candidates: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(data_root.join("cores"))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir() && !paths::is_quarantined_kernel_dir(p))
        .filter_map(|p| {
            let exe = p.join("mihomo.exe");
            if !exe.is_file() || exe == exclude_exe {
                return None;
            }
            let name = p.file_name()?.to_string_lossy().into_owned();
            paths::parse_version(&name).map(|_| (name, exe))
        })
        .collect();
    candidates.sort_by(|a, b| paths::semver_cmp(&b.0, &a.0));
    candidates
}

/// Decide whether the binary ITSELF is defective (not config/port/IO errors).
///
/// A healthy kernel answers `-v` with exit code 0 and a version matching its
/// `cores/<version>/` directory. Spawn failure, non-zero exit, timeout, or a
/// version mismatch means the binary itself is broken.
fn kernel_binary_self_check(exe: &std::path::Path) -> bool {
    let Some(expected_ver) = paths::version_of_kernel_path(exe) else {
        return false;
    };
    kernel_version_output_ok(&run_exe_version_output(exe), &expected_ver)
}

fn kernel_version_output_ok(output: &std::result::Result<String, String>, expected_ver: &str) -> bool {
    let Ok(out) = output else {
        return false;
    };
    out.split_whitespace().any(|tok| {
        let cleaned = tok.trim_matches(|c: char| {
            !c.is_ascii_alphanumeric() && c != '.' && c != '-' && c != '+'
        });
        let bare = cleaned.trim_start_matches(['v', 'V']);
        if bare.starts_with(|c: char| c.is_ascii_digit()) && bare.split('.').count() >= 3 {
            let expected = expected_ver.trim_start_matches(['v', 'V']);
            bare == expected || bare.split(['-', '+']).next() == Some(expected)
        } else {
            false
        }
    })
}

fn run_exe_version_output(exe: &std::path::Path) -> std::result::Result<String, String> {
    use std::io::Read;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("-v")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn {} -v: {e}", exe.display()))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut p) = stdout_pipe {
            let _ = p.read_to_string(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut p) = stderr_pipe {
            let _ = p.read_to_string(&mut buf);
        }
        buf
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("{} -v timed out", exe.display()));
            }
            Err(e) => break Err(format!("wait {} -v: {e}", exe.display())),
        }
    }?;
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("{} -v exited with {status}", exe.display()));
    }
    Ok(format!("{stdout}\n{stderr}"))
}

/// Pure policy: may `failed_exe` be quarantined after a failed start?
///
/// Quarantine is allowed ONLY when ALL hold:
/// 1. `failed_exe` lives inside a versioned `cores/<version>/mihomo.exe`
///    (a bundled/root binary is NEVER moved), AND
/// 2. it is NOT the last remaining kernel version (an older alternative must
///    exist, so the quarantined binary is a newly updated version and not the
///    only usable kernel), AND
/// 3. an independent binary self-check confirmed the binary itself is broken
///    (`binary_defective == true`, never config / port / IO failure), AND
/// 4. a fallback kernel actually started successfully (`fallback_started_ok`).
fn may_quarantine_after_launch_failure(
    data_root: &std::path::Path,
    failed_exe: &std::path::Path,
    binary_defective: bool,
    fallback_started_ok: bool,
) -> bool {
    if !binary_defective || !fallback_started_ok {
        return false;
    }
    let cores_dir = data_root.join("cores");
    let under_versioned_core = failed_exe
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("mihomo.exe"))
        .unwrap_or(false)
        && failed_exe
            .parent()
            .and_then(|d| d.parent())
            .map(|p| p == cores_dir.as_path())
            .unwrap_or(false);
    if !under_versioned_core {
        return false;
    }
    !list_alternative_kernels(data_root, failed_exe).is_empty()
}

/// Recover from a failed launch-time start.
///
/// Policy (never lose the user's kernel):
/// - A start failure alone never quarantines anything (config errors, port
///   conflicts, or profile I/O errors fail identically on a healthy binary).
/// - Try an older versioned alternative first. Only when BOTH the independent
///   binary self-check failed AND the fallback started successfully do we
///   quarantine the failed newer binary.
/// - If the fallback also fails (or there is no fallback), restore the original
///   `kernel_exe` selection and keep ALL versions on disk (never quarantine the
///   sole remaining kernel).
fn recover_failed_kernel_after_launch(state: &AppState, failed_exe: &std::path::Path) -> bool {
    let data_root = &state.workflow.kernel.data_root;
    let alternatives = list_alternative_kernels(data_root, failed_exe);
    // Cheap exit: no alternative to try -> keep original selection untouched.
    let Some((fallback_ver, fallback)) = alternatives.first() else {
        state.workflow.kernel.set_kernel_exe(failed_exe.to_path_buf());
        return false;
    };
    let binary_defective = !kernel_binary_self_check(failed_exe);
    if !binary_defective {
        // Binary answers -v fine: failure is config/port/environment. Do not
        // quarantine or swap binaries behind the user's back.
        state.workflow.kernel.set_kernel_exe(failed_exe.to_path_buf());
        return false;
    }
    eprintln!(
        "kernel {} failed self-check (-v); trying older fallback {} ({fallback_ver})",
        failed_exe.display(),
        fallback.display()
    );
    state.workflow.kernel.set_kernel_exe(fallback.clone());
    let retry = state.workflow.ensure_running();
    let fallback_started_ok = retry.outcome.ok
        && state.workflow.kernel.active_kernel() != kernel::ActiveKernel::None
        && state.workflow.kernel.controller_info().is_some();
    if !may_quarantine_after_launch_failure(
        data_root,
        failed_exe,
        binary_defective,
        fallback_started_ok,
    ) {
        if fallback_started_ok {
            // Keep the running older kernel, never remove the failed one.
            eprintln!(
                "fallback {fallback_ver} is running; keeping failed kernel binary untouched on disk"
            );
            return true;
        }
        // Fallback also failed: restore original selection and preserve every
        // version directory untouched for the user to retry or diagnose.
        eprintln!(
            "fallback kernel start also failed ({}); restoring original kernel selection and keeping all versions",
            retry.error.unwrap_or_else(|| "unknown".to_string())
        );
        state.workflow.kernel.set_kernel_exe(failed_exe.to_path_buf());
        return false;
    }
    match kernel_update::quarantine_failed_kernel(data_root, failed_exe) {
        Ok(_) => {
            eprintln!(
                "quarantined defective updated kernel {} after fallback {fallback_ver} verified running",
                failed_exe.display()
            );
        }
        Err(e) => {
            eprintln!(
                "fallback is running but quarantining defective {} failed: {e}",
                failed_exe.display()
            );
        }
    }
    true
}

/// Unified, idempotent quit entry point used by tray quit, close-to-exit,
/// the `app_quit` command and in-app updates.
///
/// * sets `shutting_down` immediately so queued switches/autostart back off;
/// * runs `modes::shutdown` on a worker thread (never on the WebView/UI thread);
/// * only after teardown completes calls `app.exit(code)` on the event loop.
///
/// A second concurrent call does NOT run teardown again: it records the exit
/// code and spawns a lightweight waiter that exits once teardown finishes.
pub(crate) fn request_quit(app: &AppHandle, exit_code: i32) {
    let Some(state) = app.try_state::<AppState>() else {
        app.exit(exit_code);
        return;
    };
    state.begin_shutdown();
    if state
        .quit_worker_spawned
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        // Another concurrent quit request already owns teardown and will call
        // `app.exit(code)` once cleanup finishes.
        return;
    }
    state.quit_exit_code.store(exit_code, std::sync::atomic::Ordering::SeqCst);
    let handle = app.clone();
    std::thread::spawn(move || {
        if let Some(state) = handle.try_state::<AppState>() {
            crate::flush_main_window_bounds(&state);
            modes::shutdown(&state);
            if let Err(e) = state.stats.flush_if_due(true) {
                eprintln!("traffic stats flush on exit: {e}");
            }
            let code = state.quit_exit_code.load(std::sync::atomic::Ordering::SeqCst);
            handle.exit(code);
        } else {
            handle.exit(exit_code);
        }
    });
}

fn spawn_subscription_metadata_refresh(app: AppHandle) {
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let backfilled = state.workflow.backfill_local_source_metadata();
        if backfilled > 0 {
            let _ = app.emit("aether://profiles-updated", ());
        }
        if state.workflow.refresh_subscription_metadata(true) > 0 {
            let _ = app.emit("aether://profiles-updated", ());
        }
    });
}

/// Background traffic-statistics sampler (every 5 s):
///
/// * pulls `/connections` while a kernel is running and folds the per-connection
///   byte deltas into the node/host/rule rankings;
/// * flushes the stats file at most once per minute (`flush_if_due`).
fn spawn_stats_sampler(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let Some(state) = app.try_state::<AppState>() else {
            break;
        };
        if state.workflow.kernel.active_kernel() != kernel::ActiveKernel::None {
            if let Ok(value) = state.workflow.kernel.connections() {
                if let Some(conns) = value.get("connections").and_then(|v| v.as_array()) {
                    state.stats.observe_connections(conns);
                }
            }
        }
        if let Err(e) = state.stats.flush_if_due(false) {
            eprintln!("traffic stats flush: {e}");
        }
    });
}

/// Entry point used by `main.rs`.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if try_cli_reset_proxy() {
        return;
    }

    // Enforce one GUI instance per Windows user BEFORE constructing AppState
    // (which prunes cores / opens the DB) and BEFORE startup proxy recovery
    // (which would otherwise wipe a live instance's system proxy!).
    #[cfg(windows)]
    let instance_guard: Option<Arc<aether_sys::single_instance::SingleInstanceGuard>>;
    #[cfg(windows)]
    {
        match aether_sys::single_instance::SingleInstanceGuard::acquire(SINGLE_INSTANCE_SCOPE) {
            Ok(Some(guard)) => instance_guard = Some(Arc::new(guard)),
            Ok(None) => {
                // Already running: ask it to show its main window and exit
                // without touching proxy state, cores or profiles.
                let _ = aether_sys::single_instance::SingleInstanceGuard::signal_existing(
                    SINGLE_INSTANCE_SCOPE,
                );
                return;
            }
            Err(e) => {
                // Fail-open only on OS object-creation failure so a user with
                // restricted object ACLs can still launch the app.
                eprintln!("warning: could not create single-instance mutex: {e}");
                instance_guard = None;
            }
        }
    }

    #[cfg(windows)]
    let setup_instance_guard = instance_guard.clone();

    let app = tauri::Builder::default()
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::core_status,
            commands::mode_switch_active,
            commands::core_lock,
            commands::runtime_metrics,
            commands::list_profiles,
            commands::save_profile,
            commands::remove_profile,
            commands::switch_profile,
            commands::import_pasted,
            commands::refresh_profile,
            commands::refresh_profile_metadata,
            commands::scan_vpn_profiles,
            commands::sync_local_file,
            commands::adopt_local_profile,
            commands::read_override,
            commands::save_override,
            commands::reapply_profile,
            commands::kernel_start,
            commands::kernel_stop,
            commands::kernel_running,
            commands::list_proxies,
            commands::preview_proxies,
            commands::preview_delays,
            commands::select_proxy,
            commands::proxy_delay,
            commands::group_delay,
            commands::connections,
            commands::system_connections,
            commands::close_connections,
            commands::patch_mode,
            commands::get_rule_mode,
            commands::set_mode,
            commands::reset_proxy,
            commands::autostart_get,
            commands::autostart_set,
            commands::tun_status,
            commands::tun_service_installed,
            commands::install_tun_service,
            commands::uninstall_tun_service,
            commands::sanitize_diagnostic,
            commands::export_diagnostic,
            commands::traffic_recent,
            commands::logs_recent,
            commands::obs_attach,
            commands::obs_stop,
            commands::kernel_health_check,
            commands::app_prefs_get,
            commands::app_prefs_set,
            commands::app_close_to_tray,
            commands::app_quit,
            floating_toggle,
            floating_set_expanded,
            floating_save_pos,
            floating_set_size,
            floating_set_style,
            floating_show_main,
            commands::kernel_version_info,
            commands::kernel_check_update,
            commands::kernel_update,
            commands::app_update_status,
            commands::app_update_check,
            commands::app_update_download,
            commands::app_update_apply,
            commands::open_external_url,
            commands::egress_ip_info,
            commands::traffic_stats,
            commands::reset_traffic_stats,
        ])
        .setup(move |app| {
            let state = app.state::<AppState>();
            state.install_tun_hooks();
            {
                let traffic_handle = app.handle().clone();
                state.collectors.set_traffic_hook(move |pt| {
                    let _ = traffic_handle.emit("aether://traffic", pt);
                });
            }
            // Startup housekeeping: recover leftover proxy snapshot, clean runtime dirs.
            if let Some(msg) = modes::recover_proxy_on_startup(&state) {
                eprintln!("{msg}");
            }
            // Keep the single-instance mutex owned by this process for its
            // whole lifetime (and wake our main window if a second launch
            // signals the activation event).
            #[cfg(windows)]
            if let Some(guard) = setup_instance_guard.clone() {
                let handle = app.handle().clone();
                guard.start_listener(move || {
                    request_show_main_window(&handle);
                });
                app.manage(InstanceGuardKeepAlive(std::sync::Mutex::new(Some(guard))));
            }
            // Reflect on-disk state in the lifecycle machine (last_good validity).
            let _ = state.workflow.kernel.sync_machine_from_state();
            let (removed, unconfirmed) = state.workflow.startup_housekeeping();
            if removed > 0 || unconfirmed {
                eprintln!(
                    "startup: cleaned {removed} stale runtime dir(s), unconfirmed_switch={unconfirmed}"
                );
            }
            setup_tray(app.handle())?;
            // Rust-side kernel health monitor: independent of the WebView, so it
            // keeps working after the window is closed (tray-resident) and also
            // covers the helper-owned TUN kernel.
            spawn_health_monitor(app.handle().clone());
            request_tray_sync(app.handle());
            // Startup TUN orphan sweep (worker thread, serialised by mode_op)
            // in case a previous session ended during Windows shutdown.
            spawn_startup_tun_cleanup(app.handle().clone());
            spawn_subscription_metadata_refresh(app.handle().clone());
            // Traffic statistics sampler + periodic flush.
            spawn_stats_sampler(app.handle().clone());
            // Restore the main window's saved position/size before showing it so
            // it never flashes at the default spot first.
            if let Some(main_window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                let prefs = state.prefs_snapshot();
                apply_main_window_icon(&main_window, false);
                restore_main_window_bounds(&main_window, &prefs);
                #[cfg(windows)]
                install_session_end_proxy_restore(app.handle(), &main_window);
                let _ = main_window.show();
                let _ = main_window.set_focus();
                state.main_window_ready.store(true, Ordering::SeqCst);
            }
            // Bring the floating ball back when the user left it enabled. It is
            // an independent window: closing the main one does not touch it.
            if app.state::<AppState>().prefs_snapshot().floating_enabled {
                show_floating_window(app.handle());
            }
            // The tray was just built: sync its check marks once the first
            // window has focus (and again when the autostart thread finishes).
            request_tray_sync(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            let app = window.app_handle();
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    if window.label() != MAIN_WINDOW_LABEL {
                        // The floating ball may only be turned off from Settings;
                        // closing its popup collapses it back to the orb.
                        api.prevent_close();
                        if let Some(floating) = app.get_webview_window(FLOATING_WINDOW_LABEL) {
                            set_floating_expanded(&floating, false);
                        }
                        return;
                    }
                    api.prevent_close();
                    let state = app.state::<AppState>();
                    record_main_window_bounds(app, window);
                    flush_main_window_bounds(&state);
                    let prefs = state.prefs_snapshot();
                    match prefs.close_action {
                        prefs::CloseAction::Exit => {
                            request_quit(app, 0);
                        }
                        prefs::CloseAction::Tray => {
                            let _ = window.hide();
                        }
                        prefs::CloseAction::Ask => {
                            // Same path for the title-bar ✕ and Alt+F4: the
                            // frontend answers with `app_close_to_tray` /
                            // `app_quit`, so the decision is always the user's.
                            let _ = window.emit(CLOSE_REQUESTED_EVENT, ());
                        }
                    }
                }
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_)
                    if window.label() == MAIN_WINDOW_LABEL =>
                {
                    record_main_window_bounds(app, window);
                }
                tauri::WindowEvent::Focused(true) => {
                    // A popup menu shows the check marks it had when it was
                    // assigned, so refresh them whenever a window takes focus.
                    request_tray_sync(app);
                }
                tauri::WindowEvent::Focused(false)
                    if window.label() == FLOATING_WINDOW_LABEL =>
                {
                    // Clicking anywhere else dismisses the expanded panel back
                    // to the sphere — the floating window never keeps a big
                    // panel hanging over the desktop after the user moved on.
                    if let Some(floating) = app.get_webview_window(FLOATING_WINDOW_LABEL) {
                        set_floating_expanded(&floating, false);
                    }
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to build Aether Clash application");

    app.run(|app_handle, event| {
        match event {
            RunEvent::ExitRequested { api, code, .. } => {
                let state = app_handle.try_state::<AppState>();
                let shutdown_done = state
                    .as_ref()
                    .map(|s| s.is_shutdown_cleanup_finished())
                    .unwrap_or(false);
                if shutdown_done {
                    // Teardown already ran on a worker thread; let the event
                    // loop exit immediately (never run teardown here again).
                    if let Some(state) = state {
                        flush_main_window_bounds(&state);
                    }
                    return;
                }
                if let Some(state) = &state {
                    flush_main_window_bounds(state);
                }
                if code.is_none() {
                    // Last window closed while running in tray mode: stay alive
                    // in the tray unless we are actively shutting down.
                    if !state.as_ref().map(|s| s.is_shutting_down()).unwrap_or(false) {
                        api.prevent_exit();
                    }
                } else {
                    // Someone called `app.exit(code)` directly (or OS asked to
                    // exit): never run kernel/pipe teardown on the UI thread.
                    // Prevent this round and finish teardown on a worker thread.
                    api.prevent_exit();
                    request_quit(app_handle, code.unwrap_or(0));
                }
            }
            RunEvent::Exit => {
                // Last-resort persistence only (non-blocking); never touch
                // kernels / named pipes after the event loop has stopped.
                if let Some(state) = app_handle.try_state::<AppState>() {
                    flush_main_window_bounds(&state);
                    let _ = state.stats.flush_if_due(true);
                }
            }
            _ => {}
        }
    });
}

#[cfg(windows)]
struct InstanceGuardKeepAlive(#[allow(dead_code)] std::sync::Mutex<Option<Arc<aether_sys::single_instance::SingleInstanceGuard>>>);

/// If a previous session left a helper-owned TUN kernel behind (e.g. Windows
/// shutdown where tao calls process::exit directly on WM_ENDSESSION), stop it
/// under mode_op on a worker thread so startup state is clean.
fn spawn_startup_tun_cleanup(app: AppHandle) {
    std::thread::spawn(move || {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let _op = state.begin_mode_op();
        if state.is_shutting_down() {
            return;
        }
        if state.workflow.kernel.active_kernel() != kernel::ActiveKernel::None {
            return; // something already started and is tracked by this session
        }
        if let Ok(status) = aether_sys::TunController::status(state.tun_controller()) {
            if status.running {
                match aether_sys::TunController::stop(state.tun_controller()) {
                    Ok(()) => eprintln!("startup: stopped leftover TUN kernel from a previous session"),
                    Err(e) => eprintln!("startup: could not stop leftover TUN kernel: {e}"),
                }
            }
        }
        if let Err(e) = modes::stop_kernel_and_converge_locked_startup_check(&state) {
            eprintln!("startup: proxy consistency check: {e}");
        }
        let should_autostart = !state.is_shutting_down()
            && state.prefs_snapshot().auto_start_kernel
            && state.workflow.kernel.active_kernel() == kernel::ActiveKernel::None
            && state.workflow.has_usable_profile_for_autostart();
        if should_autostart {
            match commands::start_on_launch(&state) {
                Ok(report) if !report.outcome.ok => {
                    if let Some(err) = report.error.or(report.outcome.error) {
                        eprintln!("startup autostart failed: {err}");
                    }
                }
                Err(err) => eprintln!("startup autostart: {err}"),
                Ok(_) => {}
            }
            drop(_op);
            request_tray_sync(&app);
            commands::notify_state_changed(&app);
        }
    });
}

/// Subclass the main Win32 window so that Windows shutdown / Restart Manager
/// (`WM_ENDSESSION` with wParam=TRUE, where tao calls `std::process::exit(0)`
/// directly without emitting Tauri's ExitRequested) still restores the
/// system proxy from our persisted snapshot before the OS kills us.
///
/// Only registry restore runs here (a few milliseconds, ownership-checked, no
/// named pipe or UAC waits, no mode_op lock) so shutdown is never delayed.
#[cfg(windows)]
mod win_session_end {
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::OnceLock;

    use super::AppState;
    use tauri::{AppHandle, Manager};

    type Hwnd = *mut core::ffi::c_void;
    type Lresult = isize;
    type Wparam = usize;
    type Lparam = isize;

    const GWLP_WNDPROC: i32 = -4;
    const WM_ENDSESSION: u32 = 0x0016;

    #[link(name = "user32")]
    extern "system" {
        fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, new_long: isize) -> isize;
        fn CallWindowProcW(
            prev: isize,
            hwnd: Hwnd,
            msg: u32,
            wparam: Wparam,
            lparam: Lparam,
        ) -> Lresult;
    }

    static PREV_WNDPROC: AtomicIsize = AtomicIsize::new(0);
    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
    static RESTORED: AtomicBool = AtomicBool::new(false);

    pub fn install(app: &AppHandle, hwnd_raw: *mut core::ffi::c_void) {
        let _ = APP_HANDLE.set(app.clone());
        let prev = unsafe {
            SetWindowLongPtrW(hwnd_raw, GWLP_WNDPROC, wndproc as *const () as usize as isize)
        };
        if prev != 0 {
            PREV_WNDPROC.store(prev, Ordering::SeqCst);
        }
    }

    unsafe extern "system" fn wndproc(
        hwnd: Hwnd,
        msg: u32,
        wparam: Wparam,
        lparam: Lparam,
    ) -> Lresult {
        if msg == WM_ENDSESSION && wparam != 0 && !RESTORED.swap(true, Ordering::SeqCst) {
            // Fast path only: restore persisted system-proxy snapshot directly
            // from HKCU using the ownership-checked controller. Never block on
            // mode_op, TUN pipes or collector locks during OS shutdown.
            if let Some(app) = APP_HANDLE.get() {
                if let Some(state) = app.try_state::<AppState>() {
                    state.begin_shutdown();
                    let ctl = state.proxy_controller();
                    if let Ok(Some(snapshot)) = ctl.load_snapshot() {
                        if let Err(e) = ctl.restore(&snapshot) {
                            eprintln!("WM_ENDSESSION proxy restore failed: {e}");
                        }
                    }
                }
            }
        }
        let prev = PREV_WNDPROC.load(Ordering::SeqCst);
        unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
    }
}

#[cfg(windows)]
fn install_session_end_proxy_restore(app: &AppHandle, window: &WebviewWindow) {
    if let Ok(hwnd) = window.hwnd() {
        win_session_end::install(app, hwnd.0 as *mut core::ffi::c_void);
    }
}

#[cfg(test)]
mod floating_size_tests {
    use super::*;

    #[test]
    fn kernel_launch_failure_never_quarantines_on_start_failure_alone() {
        let root = std::env::temp_dir().join(format!(
            "aether-launch-policy-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for ver in ["v1.19.34", "v1.19.35", "v1.19.36"] {
            let d = root.join("cores").join(ver);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("mihomo.exe"), b"MZ").unwrap();
        }
        let newest = root.join("cores").join("v1.19.36").join("mihomo.exe");
        let mid = root.join("cores").join("v1.19.35").join("mihomo.exe");
        let mid_dir = root.join("cores").join("v1.19.35");

        // 1) Config / port / IO failure: binary self-check passed -> never quarantine,
        //    even when a fallback started.
        assert!(!may_quarantine_after_launch_failure(&root, &newest, false, true));
        assert!(!may_quarantine_after_launch_failure(&root, &newest, false, false));
        // 2) Binary self-check failed, but fallback ALSO failed (or didn't start):
        //    never quarantine -> caller restores selection and keeps all versions.
        assert!(!may_quarantine_after_launch_failure(&root, &newest, true, false));
        // 3) Both confirmed (binary itself broken AND fallback verified running):
        //    an updated version may be quarantined, keeping the older one.
        assert!(may_quarantine_after_launch_failure(&root, &newest, true, true));

        // 4) Bundled / root mihomo.exe (outside cores/<version>/) is NEVER moved.
        let bundled = root.join("mihomo.exe");
        assert!(!may_quarantine_after_launch_failure(&root, &bundled, true, true));
        assert!(root.join("mihomo.exe").parent().unwrap() != root.join("cores"));

        // 5) Quarantined directories are skipped when looking for alternatives,
        //    so two cores cannot count each other as an endless alternative.
        std::fs::write(mid_dir.join(paths::KERNEL_QUARANTINE_MARKER), b"quarantined").unwrap();
        let alts = list_alternative_kernels(&root, &newest);
        assert_eq!(alts.len(), 1);
        assert_eq!(alts[0].0, "v1.19.34");
        assert!(may_quarantine_after_launch_failure(&root, &mid, true, true));

        // 6) Only ONE kernel remains (plus failed newest): it is still an older
        //    alternative, so quarantine is allowed ONLY when newest is defective
        //    and it started; conversely failed_exe = the only remaining older core
        //    with NO other non-quarantined alternative -> never quarantine.
        let only = alts[0].1.clone();
        std::fs::write(
            root.join("cores").join("v1.19.36").join(paths::KERNEL_QUARANTINE_MARKER),
            b"quarantined",
        )
        .unwrap();
        assert!(!may_quarantine_after_launch_failure(&root, &only, true, true));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn kernel_version_output_check_matches_expected_version() {
        assert!(kernel_version_output_ok(
            &Ok("Mihomo Meta v1.19.35 windows amd64\n".to_string()),
            "v1.19.35"
        ));
        assert!(kernel_version_output_ok(
            &Ok("mihomo version 1.19.35".to_string()),
            "1.19.35"
        ));
        assert!(!kernel_version_output_ok(
            &Ok("Mihomo Meta v1.19.34 windows amd64".to_string()),
            "v1.19.35"
        ));
        assert!(!kernel_version_output_ok(&Err("spawn failed".to_string()), "v1.19.35"));
        assert!(!kernel_version_output_ok(&Ok("not a version output".to_string()), "v1.19.35"));
    }

    #[test]
    fn app_state_new_does_not_prune_before_kernel_verification() {
        let src = include_str!("lib.rs");
        let start = src.find("    pub fn new() -> Self {").unwrap();
        let end = src[start..].find("    /// Hold the proxy-mode operation lock").unwrap() + start;
        assert!(
            !src[start..end].contains("prune_old_versions(&data_root"),
            "AppState::new must not prune kernel versions merely because files exist"
        );
    }

    #[test]
    fn clamp_floating_size_respects_bounds() {
        assert_eq!(clamp_floating_size(100, 200), FLOATING_MIN_SIZE);
        assert_eq!(clamp_floating_size(400, 560), (400, 560));
        assert_eq!(clamp_floating_size(480, 640), (480, 640));
        assert_eq!(clamp_floating_size(1200, 1400), FLOATING_MAX_SIZE);
    }

    #[test]
    fn floating_panel_clamping_and_repeated_events_never_replace_the_anchor() {
        let mut placement = FloatingPlacement::default();
        let bounds = (1920, 1080);
        for size in [FLOATING_COLLAPSED_ORB, FLOATING_COLLAPSED_CAT] {
            let start = fit_floating_position((1919, 1079), (0, 0), bounds, size, 1.25);
            for _ in 0..5 {
                assert!(placement.expand(start));
                let panel = fit_floating_position(start, (0, 0), bounds, (400.0, 560.0), 1.25);
                assert_eq!(panel, (1420, 380));
                assert!(!placement.expand(panel));
                assert!(!placement.expand((150, 100)));
                let restored = placement.collapse().unwrap();
                assert_eq!(fit_floating_position(restored, (0, 0), bounds, size, 1.25), start);
                assert_eq!(placement.collapse(), None);
                assert!(!placement.is_expanded());
            }
        }
    }

    #[test]
    fn floating_position_follows_new_drags_and_handles_removed_monitors() {
        let mut placement = FloatingPlacement::default();
        assert!(placement.expand((112, 220)));
        assert_eq!(placement.collapse(), Some((112, 220)));
        assert!(placement.expand((-156, 966)));
        let saved = placement.collapse().unwrap();
        let orb = FLOATING_COLLAPSED_ORB;
        assert_eq!(fit_floating_position(saved, (-1920, 0), (1920, 1080), orb, 1.5), saved);
        assert_eq!(fit_floating_position(saved, (0, 0), (1280, 720), orb, 1.0), (0, 644));
    }

    #[test]
    fn floating_collapsed_size_matches_styles() {
        assert_eq!(floating_collapsed_size(prefs::FloatingStyle::Orb), (76.0, 76.0));
        assert_eq!(floating_collapsed_size(prefs::FloatingStyle::Cat), (146.0, 80.0));
    }
}

#[cfg(test)]
mod obs_collector_attach_tests {
    use super::*;
    use aether_core::state::KernelState;
    use aether_sys::proxy_policy::RestoreOutcome;
    use aether_sys::{ProxyEndpoint, ProxySnapshot, SysError, TunStatus};
    use std::io::{Read, Write};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicI32;
    use std::time::{Duration, Instant};

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "aether-obs-attach-{}-{}-{}",
                tag,
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Default)]
    struct MemoryProxyInner {
        snapshot: Mutex<Option<ProxySnapshot>>,
        restores: AtomicUsize,
    }

    /// Pure in-memory system-proxy controller: never touches HKCU or any
    /// snapshot file on disk.
    #[derive(Clone, Default)]
    struct MemoryProxy(Arc<MemoryProxyInner>);

    impl SystemProxyController for MemoryProxy {
        fn read_snapshot(&self) -> Result<ProxySnapshot, SysError> {
            self.0
                .snapshot
                .lock()
                .unwrap()
                .clone()
                .ok_or(SysError::Unsupported("no snapshot"))
        }

        fn apply(&self, _endpoint: &ProxyEndpoint) -> Result<ProxySnapshot, SysError> {
            Err(SysError::Unsupported("synthetic test"))
        }

        fn restore(&self, _snapshot: &ProxySnapshot) -> Result<RestoreOutcome, SysError> {
            self.0.restores.fetch_add(1, Ordering::SeqCst);
            *self.0.snapshot.lock().unwrap() = None;
            Ok(RestoreOutcome::default())
        }

        fn load_snapshot(&self) -> Result<Option<ProxySnapshot>, SysError> {
            Ok(self.0.snapshot.lock().unwrap().clone())
        }
    }

    struct NoTun;

    impl TunController for NoTun {
        fn is_installed(&self) -> Result<bool, SysError> {
            Ok(false)
        }

        fn start(&self, _config_path: &str, _data_root: &str) -> Result<TunStatus, SysError> {
            Err(SysError::Unsupported("synthetic test"))
        }

        fn stop(&self) -> Result<(), SysError> {
            Ok(())
        }

        fn status(&self) -> Result<TunStatus, SysError> {
            Ok(TunStatus::default())
        }
    }

    struct SyntheticState {
        state: AppState,
        root: TempRoot,
        proxy: MemoryProxy,
    }

    impl std::ops::Deref for SyntheticState {
        type Target = AppState;

        fn deref(&self) -> &AppState {
            &self.state
        }
    }

    impl SyntheticState {
        fn new(tag: &str) -> Self {
            let root = TempRoot::new(tag);
            let km = KernelManager::new(
                root.0.clone(),
                root.0.join("cores").join("v1.19.36").join("mihomo.exe"),
            );
            let workflow = Arc::new(Workflow::new(root.0.clone(), km));
            let stats = Arc::new(traffic_stats::TrafficStats::open(&root.0));
            let mut rings = obs::Rings::default();
            rings.stats = Some(Arc::clone(&stats));
            let proxy = MemoryProxy::default();
            let state = AppState {
                workflow,
                mode: Mutex::new(ModeMachine::new()),
                mode_op: Mutex::new(()),
                shutting_down: AtomicBool::new(false),
                shutdown_started: AtomicBool::new(false),
                shutdown_finished: AtomicBool::new(false),
                quit_exit_code: AtomicI32::new(0),
                quit_worker_spawned: AtomicBool::new(false),
                mode_switches: AtomicUsize::new(0),
                rule_retry: Mutex::new(None),
                proxy: Box::new(proxy.clone()),
                tun: Box::new(NoTun),
                obs: Arc::new(Mutex::new(rings)),
                collectors: obs::CollectorHandle::new(),
                prefs: Mutex::new(prefs::AppPrefs::default()),
                stats,
                app_updater: Arc::new(app_update::AppUpdater::new(
                    root.0.clone(),
                    root.0.join("install"),
                )),
                pending_main_bounds: Mutex::new(None),
                bounds_seq: AtomicU64::new(0),
                bounds_flushing: AtomicBool::new(false),
                main_window_ready: AtomicBool::new(false),
                floating_placement: Mutex::default(),
            };
            Self { state, root, proxy }
        }

        /// Simulate a running controller endpoint without spawning a process
        /// or touching TUN hooks / pipes.
        fn serve_external(&self, port: u16, secret: &str) {
            let km = &self.state.workflow.kernel;
            km.set_external_controller(port, secret.to_string());
            let mut m = km.machine();
            if m.state() != KernelState::Running {
                let _ = m.transition(KernelState::Running);
            }
        }
    }

    impl Drop for SyntheticState {
        fn drop(&mut self) {
            self.state.collectors.stop();
            self.state.workflow.kernel.clear_external_controller();
        }
    }

    #[test]
    fn stopped_switches_persist_without_starting_or_installing() {
        let state = SyntheticState::new("switch-memory");
        modes::switch_mode(&state, ProxyMode::SystemProxy, Some(true)).unwrap();
        modes::switch_mode(&state, ProxyMode::Tun, Some(true)).unwrap();
        assert_eq!(prefs::load(&state.workflow.data_root).last_mode, ProxyMode::Both);
        assert_eq!(state.mode_machine().mode(), ProxyMode::Direct);
        assert_eq!(state.workflow.kernel.active_kernel(), kernel::ActiveKernel::None);
        modes::stop_kernel_and_converge(&state, "power off").unwrap();
        assert_eq!(state.prefs_snapshot().last_mode, ProxyMode::Both);
        modes::switch_mode(&state, ProxyMode::Tun, Some(false)).unwrap();
        assert_eq!(prefs::load(&state.workflow.data_root).last_mode, ProxyMode::SystemProxy);
    }

    struct FakeController {
        port: u16,
        connected: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    fn write_ws_text(stream: &mut std::net::TcpStream, json: &str) -> std::io::Result<()> {
        let bytes = json.as_bytes();
        assert!(bytes.len() < 126);
        stream.write_all(&[0x81u8, bytes.len() as u8])?;
        stream.write_all(bytes)?;
        stream.flush()
    }

    impl FakeController {
        /// Loopback-only controller serving `/traffic` and `/logs` frames.
        fn start(up: u64, down: u64, log_msg: &str) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let connected = Arc::new(AtomicUsize::new(0));
            let connected_srv = Arc::clone(&connected);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_srv = Arc::clone(&stop);
            let traffic_json = format!("{{\"up\":{up},\"down\":{down}}}");
            let log_json = format!("{{\"type\":\"info\",\"payload\":\"msg={log_msg}\"}}");
            let handle = std::thread::spawn(move || {
                let mut sockets: Vec<(std::net::TcpStream, bool)> = Vec::new();
                let mut last_send = Instant::now();
                while !stop_srv.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut s, _)) => {
                            s.set_nonblocking(false).unwrap();
                            s.set_read_timeout(Some(Duration::from_millis(200)))
                                .unwrap();
                            s.set_write_timeout(Some(Duration::from_secs(2)))
                                .unwrap();
                            let mut req = Vec::new();
                            let mut buf = [0u8; 1024];
                            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                                match s.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => req.extend_from_slice(&buf[..n]),
                                }
                            }
                            let is_traffic = req.starts_with(b"GET /traffic ");
                            let is_logs = req.starts_with(b"GET /logs");
                            if is_traffic || is_logs {
                                s.write_all(
                                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                                )
                                .unwrap();
                                sockets.push((s, is_traffic));
                                connected_srv.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(_) => break,
                    }
                    if last_send.elapsed() >= Duration::from_millis(40) {
                        sockets.retain_mut(|(s, is_traffic)| {
                            let json = if *is_traffic { &traffic_json } else { &log_json };
                            write_ws_text(s, json).is_ok()
                        });
                        last_send = Instant::now();
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            Self {
                port,
                connected,
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for FakeController {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn make_report(
        ok: bool,
        rollback_failed: bool,
        error: Option<&str>,
    ) -> crate::workflow::UpdateReport {
        crate::workflow::UpdateReport {
            profile_id: "synthetic".to_string(),
            version: None,
            kind: None,
            outcome: crate::kernel::ApplyOutcome {
                ok,
                version: None,
                gates: Vec::new(),
                error: error.map(str::to_string),
                rollback_failed,
            },
            error: error.map(str::to_string),
        }
    }

    fn write_core_binary(root: &std::path::Path, version: &str) -> PathBuf {
        let dir = root.join("cores").join(version);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("mihomo.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        exe
    }

    fn assert_collects_from(s: &SyntheticState, up: u64, down: u64, log_substr: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let traffic = obs::traffic_snapshot(&s.obs, 10);
            let logs = obs::logs_snapshot(&s.obs, 10);
            let has_traffic = traffic.iter().any(|p| p.up == up && p.down == down);
            let has_log = logs.iter().any(|l| l.payload.contains(log_substr));
            if has_traffic && has_log {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "expected synthetic traffic ({up},{down}) and log {log_substr}; got traffic={:?}, logs={:?}",
                traffic.last(),
                logs.last().map(|l| &l.payload)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn obs_autostart_style_attach_starts_collectors_and_prunes_once_under_held_lock() {
        let s = SyntheticState::new("autostart");
        let old_dir = s.root.0.join("cores").join("v1.19.34");
        write_core_binary(&s.root.0, "v1.19.34");
        write_core_binary(&s.root.0, "v1.19.36");

        // Nothing running yet: attach must not start sessions or prune.
        assert!(!s.collectors.is_active());
        commands::attach_obs_after_locked(&s, &make_report(true, false, None));
        assert!(!s.collectors.is_active());
        assert!(old_dir.join("mihomo.exe").is_file());

        // Simulate the kernel started by autostart's `ensure_running`.
        let fake = FakeController::start(11, 22, "autostart-up");
        s.serve_external(fake.port, "secret-a");

        // Same shape as spawn_autostart: mode_op is ALREADY held, so the helper
        // must not re-acquire `mode_op` or call non-locked cleanup.
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _op = s.begin_mode_op();
            let report = make_report(true, false, None);
            commands::attach_obs_after_locked(&s, &report);
            let active = s.collectors.is_active();
            let old_pruned = !old_dir.join("mihomo.exe").exists();
            drop(_op);
            let _ = tx.send((s, active, old_pruned));
        });
        let (s, active, old_pruned) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("attach_obs_after_locked must not deadlock while holding mode_op");
        handle.join().unwrap();

        assert!(active, "autostart success must start collectors");
        assert!(old_pruned, "verified controller prunes older versions once");
        assert!(s.root.0.join("cores").join("v1.19.36").join("mihomo.exe").is_file());
        assert_collects_from(&s, 11, 22, "autostart-up");
        assert!(fake.connected.load(Ordering::SeqCst) >= 2);

        // Idempotent repeated attach on the same kernel keeps the session.
        commands::attach_collectors(&s);
        assert!(s.collectors.is_active());

        // Degraded-recovery branch shape: ensure_running returned a failed
        // report, but `recover_failed_kernel_after_launch` brought an older
        // controller up. Direct `attach_collectors` (no `report`) attaches and
        // prunes without re-checking `report.outcome` or deadlocking.
        s.collectors.stop();
        let fallback = FakeController::start(31, 32, "fallback-up");
        s.serve_external(fallback.port, "secret-fallback");
        let (tx2, rx2) = std::sync::mpsc::channel();
        let handle2 = std::thread::spawn(move || {
            let _op = s.begin_mode_op();
            commands::attach_collectors(&s);
            let active = s.collectors.is_active();
            drop(_op);
            let _ = tx2.send((s, active));
        });
        let (s, active) = rx2
            .recv_timeout(Duration::from_secs(5))
            .expect("fallback attach must not deadlock");
        handle2.join().unwrap();
        assert!(active);
        assert_collects_from(&s, 31, 32, "fallback-up");
    }

    #[test]
    fn obs_tray_rollback_reattaches_and_failed_rollback_converges_without_deadlock() {
        let s = SyntheticState::new("tray");
        let first = FakeController::start(101, 102, "first-instance");
        s.serve_external(first.port, "secret-1");

        // Tray start success path (apply_outside_webview takes mode_op itself).
        apply_outside_webview(&s, "tray kernel start", || make_report(true, false, None));
        assert!(s.collectors.is_active());
        assert_collects_from(&s, 101, 102, "first-instance");

        // Candidate apply fails; rollback restarts the previous kernel on a
        // NEW controller port/secret.
        let second = FakeController::start(201, 202, "rolled-back-instance");
        apply_outside_webview(&s, "tray kernel restart", || {
            s.serve_external(second.port, "secret-2");
            make_report(false, false, Some("candidate failed; rolled back"))
        });
        assert!(
            s.collectors.is_active(),
            "successful rollback with a running kernel must re-attach collectors"
        );
        assert_collects_from(&s, 201, 202, "rolled-back-instance");

        // Rollback succeeded by stopping (nothing was running before): stop
        // collectors without touching kernel binaries.
        write_core_binary(&s.root.0, "v1.19.34");
        write_core_binary(&s.root.0, "v1.19.36");
        apply_outside_webview(&s, "tray kernel start", || {
            s.state.workflow.kernel.clear_external_controller();
            make_report(false, false, Some("start failed"))
        });
        assert!(!s.collectors.is_active());
        assert!(s.root.0.join("cores").join("v1.19.34").join("mihomo.exe").is_file());

        // Failed rollback (rollback_failed=true): locked cleanup runs, stops
        // collectors, restores snapshot via memory proxy, converges to Direct.
        s.serve_external(second.port, "secret-2");
        s.proxy.0.snapshot.lock().unwrap().replace(ProxySnapshot {
            phase: "written".to_string(),
            fields: vec!["ProxyEnable".to_string()],
            original: vec![("ProxyEnable".to_string(), Some("0".to_string()))],
            written: vec![("ProxyEnable".to_string(), "1".to_string())],
            previous_written: Vec::new(),
            port: Some(7890),
            session_id: None,
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let proxy = s.proxy.clone();
        let handle = std::thread::spawn(move || {
            apply_outside_webview(&s, "tray refresh", || {
                make_report(false, true, Some("rollback failed"))
            });
            let active = s.collectors.is_active();
            let mode = s.mode_machine().mode();
            let remembered = s.prefs_snapshot().last_mode;
            let _ = tx.send((s, active, mode, remembered));
        });
        let (_s, active, mode, remembered) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("tray failed-rollback cleanup must not deadlock");
        handle.join().unwrap();

        assert!(!active);
        assert_eq!(mode, ProxyMode::Direct);
        assert_eq!(remembered, ProxyMode::Direct);
        assert_eq!(proxy.0.restores.load(Ordering::SeqCst), 1);
        assert!(proxy.0.snapshot.lock().unwrap().is_none());
    }
}
