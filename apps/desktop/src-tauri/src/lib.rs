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

/// Logical size of the collapsed floating ball: a 68 px sphere centred in a
/// 76 px transparent window (4 px on every side lets the soft shadow breathe).
const FLOATING_COLLAPSED: (f64, f64) = (76.0, 76.0);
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
/// Emitted to the main window when the user closes it while `close_action` is
/// `ask` (payload: none).
const CLOSE_REQUESTED_EVENT: &str = "aether://close-requested";
/// Emitted after a background VPN profile scan imports or updates configs.
const VPN_SYNC_EVENT: &str = "aether://vpn-sync";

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
    /// Number of `switch_mode` calls in progress (including those queued for
    /// `mode_op`). Read by the `mode_switch_active` command so the UI can also
    /// see switches started from the tray or the launch-time restore.
    pub(crate) mode_switches: AtomicUsize,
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
}

impl AppState {
    pub fn new() -> Self {
        let data_root = paths::resolve_data_root();
        let _ = kernel::ensure_geo_databases(&data_root);
        let kernel_exe = paths::find_kernel(&data_root)
            .unwrap_or_else(|| data_root.join("cores").join("mihomo.exe"));
        if kernel_exe.is_file() {
            let _ = kernel_update::prune_old_versions(&data_root, &kernel_exe);
        }
        let loaded_prefs = prefs::load(&data_root);
        let km = KernelManager::new(data_root.clone(), kernel_exe);
        km.set_desired_rule_mode(&loaded_prefs.last_rule_mode);
        km.load_saved_selections(loaded_prefs.selected_proxies.clone());
        let workflow = Arc::new(Workflow::new(data_root.clone(), km));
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
            mode_switches: AtomicUsize::new(0),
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

/// Clamp a remembered floating-ball position (physical pixels) onto the monitor
/// that contains it, falling back to the primary one — so a ball that was
/// dragged off-screen or left on a monitor that no longer exists (or has a
/// different resolution) is still reachable.
fn clamp_floating_position(window: &WebviewWindow, x: i32, y: i32) -> (i32, i32) {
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
    let scale = monitor.scale_factor();
    let w = (FLOATING_COLLAPSED.0 * scale) as i32;
    let h = (FLOATING_COLLAPSED.1 * scale) as i32;
    let pos = monitor.position();
    let max_x = pos.x + size.width as i32 - w;
    let max_y = pos.y + size.height as i32 - h;
    (
        x.clamp(pos.x.min(max_x), max_x.max(pos.x)),
        y.clamp(pos.y.min(max_y), max_y.max(pos.y)),
    )
}

/// Create the floating-ball window (collapsed) or show the existing one.
fn show_floating_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(FLOATING_WINDOW_LABEL) {
        let _ = window.show();
        let _ = window.emit(FLOATING_VISIBILITY_EVENT, true);
        return;
    }
    let prefs = app.state::<AppState>().prefs_snapshot();
    let builder = WebviewWindowBuilder::new(
        app,
        FLOATING_WINDOW_LABEL,
        WebviewUrl::App("index.html".into()),
    )
    .title("Aether Clash 悬浮球")
    .decorations(false)
    .transparent(true)
    // No native frame / drop shadow: a native shadow would paint a dark
    // rectangle around the transparent window — the sphere draws its own.
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(false)
    .inner_size(FLOATING_COLLAPSED.0, FLOATING_COLLAPSED.1)
    .initialization_script(FLOATING_VIEW_SCRIPT);
    match builder.build() {
        Ok(window) => {
            // The remembered position is in **physical** pixels (what the
            // frontend gets from `outer_position`), so it is applied through
            // the same coordinate space — and clamped, because the monitor it
            // was saved on may be gone or have a different resolution.
            let (x, y) = prefs.floating_pos.unwrap_or((96, 160));
            let (cx, cy) = clamp_floating_position(&window, x, y);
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
            let scale = window.scale_factor().unwrap_or(1.0);
            let (pw, ph) = ((w * scale) as i32, (h * scale) as i32);
            let mon_pos = monitor.position();
            let mon_size = monitor.size();
            let (max_x, max_y) = (
                mon_pos.x + mon_size.width as i32 - pw,
                mon_pos.y + mon_size.height as i32 - ph,
            );
            let _ = window.set_position(PhysicalPosition::new(
                pos.x.clamp(mon_pos.x, max_x.max(mon_pos.x)),
                pos.y.clamp(mon_pos.y, max_y.max(mon_pos.y)),
            ));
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
    if expanded {
        let (w, h) = window
            .app_handle()
            .state::<AppState>()
            .prefs_snapshot()
            .floating_size
            .unwrap_or(FLOATING_DEFAULT_SIZE);
        apply_floating_panel_size(window, w, h);
    } else {
        let (w, h) = FLOATING_COLLAPSED;
        let _ = window.set_size(LogicalSize::new(w, h));
        clamp_floating_window_to_monitor(window, w, h);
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
    let (w, h) = apply_floating_panel_size(&window, width, height);
    if persist {
        let state = app.state::<AppState>();
        state.update_prefs(|p| p.floating_size = Some((w, h)))?;
    }
    Ok((w, h))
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
        let _ = self.proxy_system.set_checked(mode == ProxyMode::SystemProxy);
        let _ = self.proxy_tun.set_checked(mode == ProxyMode::Tun);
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
                let mode = state.mode_machine().mode();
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
        let _op = state.begin_mode_op();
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
        if let Err(e) = modes::switch_mode(&state, target) {
            eprintln!("tray mode switch to {} failed: {e}", target.as_str());
        }
        request_tray_sync(handle);
        commands::notify_state_changed(handle);
    });
}

/// Run a subscription apply started **outside the WebView** (tray menu) while
/// holding the mode-op lock, and clean up when it left nothing serving.
///
/// Same rule as the WebView path (`commands::attach_obs_after`): a failed apply
/// normally rolls back to the previous kernel and the session is left alone.
/// Only a **failed rollback** leaves the machine in `Failed` with the system
/// proxy still pointing at a kernel that is gone — and the health monitor only
/// acts on a `Running` claim, so without this cleanup the proxy would stay
/// dangling until the next launch.
///
/// The lock is taken here, so the cleanup must use the `_locked` variant:
/// re-entering `stop_kernel_and_converge` would deadlock.
fn apply_outside_webview(
    state: &AppState,
    reason: &str,
    apply: impl FnOnce() -> crate::workflow::UpdateReport,
) {
    let _op = state.begin_mode_op();
    let report = apply();
    if report.outcome.ok {
        commands::attach_collectors(state);
        return;
    }
    let cleanup = if report.outcome.rollback_failed {
        Some(match modes::stop_kernel_and_converge_locked(state, reason) {
            Ok(note) => note,
            Err(e) => format!("cleanup failed: {e}"),
        })
    } else {
        None
    };
    eprintln!(
        "{reason} failed: {}{}",
        report.error.unwrap_or_else(|| "unknown error".to_string()),
        cleanup.map(|n| format!("; {n}")).unwrap_or_default()
    );
}

/// Start the kernel for the active subscription (full staging pipeline).
fn tray_kernel_start(app: &AppHandle) {
    spawn_tray_action(app, |handle| {
        let state = handle.state::<AppState>();
        apply_outside_webview(&state, "tray kernel start", || {
            state.workflow.ensure_running()
        });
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
            state.workflow.refresh_profile(&id, &getter, None)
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
        let state = handle.state::<AppState>();
        modes::shutdown(&state);
        handle.exit(0);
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

/// Launch-time auto start (runs on a background thread — never delays the
/// first frame):
///
/// 1. `auto_start_kernel` — when a profile with a verified `last_good` exists,
///    bring the kernel up (full staging pipeline, same path as the UI button);
/// 2. `restore_last_mode` — once the kernel is running, re-apply the last
///    successful proxy mode (`SystemProxy` / `Tun`). A failed restore degrades
///    safely: the transition is aborted and the app stays in `Direct`.
fn spawn_autostart(app: AppHandle) {
    std::thread::spawn(move || {
        // Give the event loop + window a brief moment to come up first.
        std::thread::sleep(std::time::Duration::from_millis(150));
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let prefs = state.prefs_snapshot();
        if !prefs.auto_start_kernel {
            request_tray_sync(&app);
            return;
        }
        if !has_usable_profile(&state) {
            request_tray_sync(&app);
            return;
        }
        let report = state.workflow.ensure_running();
        if !report.outcome.ok {
            eprintln!(
                "autostart: kernel start failed: {}",
                report.error.unwrap_or_else(|| "unknown error".to_string())
            );
            // Nothing was serving before the launch either and the mode machine
            // is still `Direct`, so there is no system proxy to restore — and the
            // remembered mode must survive a transient failure (it is retried on
            // the next launch).
            request_tray_sync(&app);
            commands::notify_state_changed(&app);
            return;
        }
        if let Some((port, secret)) = state.workflow.kernel.controller_info() {
            state
                .collectors
                .attach(port, secret, Arc::clone(&state.obs));
        }
        commands::notify_state_changed(&app);
        if !prefs.restore_last_mode || prefs.last_mode == ProxyMode::Direct {
            request_tray_sync(&app);
            return;
        }
        if let Err(e) = modes::switch_mode(&state, prefs.last_mode) {
            eprintln!(
                "autostart: restoring mode {} failed ({e}); falling back to direct mode",
                prefs.last_mode.as_str()
            );
            // `switch_mode` already aborts its transition on failure (the mode
            // machine stays on `Direct`) and `modes::enable_tun` restores the
            // normal kernel if the TUN start failed after the sidecar was
            // stopped. The remembered preference is deliberately left untouched
            // so a transient helper failure does not forget the user's choice.
        }
        // The tray menu was built before the kernel came up: bring its check
        // marks and enabled items in line with what is running now.
        request_tray_sync(&app);
        commands::notify_state_changed(&app);
    });
}

/// Automatic profile sync from installed Clash-compatible VPN clients.
///
/// Runs immediately after the first frame and then once a minute. The scanner
/// only reads known VPN profile roots and writes pending immutable versions:
/// it never applies a profile, starts a kernel or changes system networking.
fn spawn_vpn_auto_sync(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(350));
        loop {
            let report = {
                let Some(state) = app.try_state::<AppState>() else {
                    break;
                };
                if state.is_shutting_down() {
                    break;
                }
                state.workflow.scan_vpn_profiles()
            };
            if report.has_changes() || report.failed > 0 {
                if let Err(e) = app.emit(VPN_SYNC_EVENT, &report) {
                    eprintln!("vpn auto sync: emit report failed: {e}");
                }
            }
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if app
                    .try_state::<AppState>()
                    .is_some_and(|state| state.is_shutting_down())
                {
                    return;
                }
            }
        }
    });
}

fn spawn_subscription_metadata_refresh(app: AppHandle) {
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        if state.workflow.refresh_subscription_metadata(true) > 0 {
            let _ = app.emit("aether://profiles-updated", ());
        }
    });
}

/// `true` when the active (or first) profile has a verified `last_good` that
/// the kernel could actually start from.
fn has_usable_profile(state: &AppState) -> bool {
    let Ok(list) = state.workflow.profiles.list() else {
        return false;
    };
    let Some(meta) = list.iter().find(|p| p.active).or_else(|| list.first()) else {
        return false;
    };
    let store = state.workflow.store_for(&meta.id);
    match store.read_state() {
        Ok(pointer) => store.version_is_usable(pointer.last_good),
        Err(_) => false,
    }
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
        .setup(|app| {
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
            // Launch-time auto start (kernel + last mode) on a background thread
            // so the first window frame is never delayed.
            spawn_autostart(app.handle().clone());
            // Discover and import profiles from installed VPN clients without
            // requiring the user to locate any config files.
            spawn_vpn_auto_sync(app.handle().clone());
            spawn_subscription_metadata_refresh(app.handle().clone());
            // Traffic statistics sampler + periodic flush.
            spawn_stats_sampler(app.handle().clone());
            // Restore the main window's saved position/size before showing it so
            // it never flashes at the default spot first.
            if let Some(main_window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                let prefs = state.prefs_snapshot();
                apply_main_window_icon(&main_window, false);
                restore_main_window_bounds(&main_window, &prefs);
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
                            // Tearing down (proxy restore, TUN stop) can wait
                            // briefly for an in-flight mode operation: never do
                            // that on the event-loop thread.
                            let handle = app.clone();
                            std::thread::spawn(move || {
                                let state = handle.state::<AppState>();
                                modes::shutdown(&state);
                                handle.exit(0);
                            });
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
        if let RunEvent::ExitRequested { api, code, .. } = event {
            if code.is_none() {
                api.prevent_exit();
            } else {
                let state = app_handle.state::<AppState>();
                flush_main_window_bounds(&state);
                modes::shutdown(&state);
                // Persist the traffic statistics before the process exits.
                if let Err(e) = state.stats.flush_if_due(true) {
                    eprintln!("traffic stats flush on exit: {e}");
                }
            }
        }
    });
}

#[cfg(test)]
mod floating_size_tests {
    use super::*;

    #[test]
    fn clamp_floating_size_respects_bounds() {
        assert_eq!(clamp_floating_size(100, 200), FLOATING_MIN_SIZE);
        assert_eq!(clamp_floating_size(400, 560), (400, 560));
        assert_eq!(clamp_floating_size(480, 640), (480, 640));
        assert_eq!(clamp_floating_size(1200, 1400), FLOATING_MAX_SIZE);
    }
}
