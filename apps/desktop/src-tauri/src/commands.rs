//! Tauri IPC commands (M1.2/M1.3 backend surface).
//!
//! Blocking network, filesystem, and kernel operations run as `async` commands
//! wrapped in `tauri::async_runtime::spawn_blocking`, so they never stall the
//! WebView2 / Win32 UI thread or cause `(未响应)` windows.

use aether_core::profile::local_import::LocalSourceLink;
use aether_core::profile::manager::ProfileMeta;
use aether_core::redact;
use aether_core::state::CoreStatus;
#[cfg(windows)]
use aether_sys::autostart;
use serde::Serialize;
use tauri::{Emitter, Manager};

use crate::workflow::{LocalImportReport, UpdateReport, VpnScanReport};
use crate::AppState;

/// Broadcast a lightweight state-change ping so every open window (main window
/// and floating ball) refreshes immediately after any mutation.
pub(crate) fn notify_state_changed(app: &tauri::AppHandle) {
    let _ = app.emit("aether://state-changed", ());
}

/// Acquire `mode_op` for an operation that mutates running configuration or
/// kernel processes, refusing to start new work once shutdown has begun.
fn begin_runtime_op(state: &AppState) -> Result<std::sync::MutexGuard<'_, ()>, String> {
    if state.is_shutting_down() {
        return Err("应用正在退出，请稍候".to_string());
    }
    let guard = state.begin_mode_op();
    if state.is_shutting_down() {
        return Err("应用正在退出，请稍候".to_string());
    }
    Ok(guard)
}

#[derive(Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub core_version: String,
    pub platform: String,
    pub data_root: String,
}

#[derive(Serialize)]
pub struct ProfileSummary {
    pub meta: ProfileMeta,
    pub versions: Vec<String>,
    pub active_version: Option<String>,
    pub queued_version: Option<String>,
    pub last_good: Option<String>,
    /// Local-file link when the profile was imported from a file the user chose.
    pub local_source: Option<LocalSourceLink>,
}

#[derive(Serialize)]
pub struct ModeResult {
    pub mode: String,
    pub ok: bool,
    pub message: Option<String>,
}

/// Real runtime metrics for the dashboard Bento cards (no fake numbers).
#[derive(Serialize)]
pub struct RuntimeMetrics {
    /// Working-set (RSS) of this application process, in bytes (0 if unavailable).
    pub app_memory_bytes: u64,
    /// Working-set of the running kernel process, in bytes (0 when not running).
    pub kernel_memory_bytes: u64,
    /// Seconds the active kernel has been running (0 when not running).
    pub uptime_secs: u64,
    /// Local mixed (HTTP/SOCKS) port the kernel listens on, if running.
    pub mixed_port: Option<u16>,
    /// Best-effort LAN IPv4 address of this machine.
    pub local_ip: Option<String>,
}

// ---------------------------------------------------------------------------
// App / status
// ---------------------------------------------------------------------------

/// Real, live runtime metrics for the dashboard (memory, uptime, port, LAN IP).
///
/// **Never blocks on IPC.** The UI polls this every few seconds, so it must not
/// touch the TUN helper's named pipe (a busy pipe can stall `WaitNamedPipeW`
/// for up to 10 s). Both kernel kinds expose their PID + uptime from memory:
/// the sidecar's `Child::id()` / `started_at`, and the TUN kernel's PID cached
/// from the helper's `START` reply plus the moment its endpoint was registered.
#[tauri::command]
pub fn runtime_metrics(state: tauri::State<'_, AppState>) -> RuntimeMetrics {
    let app_memory_bytes = aether_sys::process_working_set_bytes(None).unwrap_or(0);

    let kernel = &state.workflow.kernel;
    let active = kernel.active_kernel();
    let (mut kernel_pid, mut uptime_secs) = (None, 0u64);
    match active {
        crate::kernel::ActiveKernel::Sidecar => {
            if let Some((pid, up)) = kernel.sidecar_runtime() {
                kernel_pid = Some(pid);
                uptime_secs = up;
            }
        }
        crate::kernel::ActiveKernel::Tun => {
            uptime_secs = kernel.tun_uptime_secs().unwrap_or(0);
            // Cached at start time; no pipe round-trip here.
            kernel_pid = kernel.tun_pid();
        }
        crate::kernel::ActiveKernel::None => {}
    }

    let kernel_memory_bytes = kernel_pid
        .and_then(|pid| aether_sys::process_working_set_bytes(Some(pid)))
        .unwrap_or(0);
    let mixed_port = if active == crate::kernel::ActiveKernel::None {
        None
    } else {
        Some(kernel.mixed_port())
    };

    RuntimeMetrics {
        app_memory_bytes,
        kernel_memory_bytes,
        uptime_secs,
        mixed_port,
        local_ip: aether_sys::local_lan_ipv4(),
    }
}

#[tauri::command]
pub fn app_info(app: tauri::AppHandle, state: tauri::State<'_, AppState>) -> AppInfo {
    let pkg = app.package_info();
    AppInfo {
        name: "Aether Clash".to_string(),
        version: pkg.version.to_string(),
        core_version: aether_core::CORE_VERSION.to_string(),
        platform: aether_sys::current_platform().as_str().to_string(),
        data_root: state.workflow.data_root.to_string_lossy().to_string(),
    }
}

#[tauri::command]
pub fn core_status(state: tauri::State<'_, AppState>) -> CoreStatus {
    let kernel = state.kernel_machine();
    let mode = state.mode_machine();
    let mut status = CoreStatus::from_machines(&kernel, &mode);
    drop(mode);
    drop(kernel);
    status.preferred_mode = state.prefs_snapshot().last_mode;
    status
}

/// Which proxy mode a **background** switch is currently heading for, if any.
///
/// `core_status` reports `pending_mode` of the mode machine. A switch started
/// from the tray (or the launch-time restore) runs on its own thread and is
/// therefore invisible to the UI: without this flag the frontend cannot know
/// that a TUN bootstrap may be waiting behind a UAC prompt, and would let the
/// user start another kernel / proxy operation that the backend then queues.
#[tauri::command]
pub fn mode_switch_active(state: tauri::State<'_, AppState>) -> bool {
    crate::modes::mode_switch_active(&state) || state.mode_machine().pending().is_some()
}

#[tauri::command]
pub fn core_lock() -> String {
    crate::CORES_LOCK_JSON.to_string()
}

// ---------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_profiles(app: tauri::AppHandle) -> Result<Vec<ProfileSummary>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let wf = &state.workflow;
        let list = wf.list_profiles().map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for meta in list {
            let local_source = wf.local_source_for(&meta.id);
            let store = wf.store_for(&meta.id);
            let versions: Vec<String> = store
                .list_versions()
                .map(|v| v.iter().map(|id| id.to_string()).collect())
                .unwrap_or_default();
            let (active_version, last_good) = match store.read_state() {
                Ok(s) => (Some(s.active.to_string()), Some(s.last_good.to_string())),
                Err(_) => (None, None),
            };
            out.push(ProfileSummary {
                queued_version: wf.queued_version(&meta.id).map(|version| version.to_string()),
                meta,
                versions,
                active_version,
                last_good,
                local_source,
            });
        }
        Ok(out)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub async fn save_profile(
    app: tauri::AppHandle,
    id: String,
    name: String,
    url: Option<String>,
    user_agent: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut meta = ProfileMeta::new(id, name);
        meta.url = url;
        meta.user_agent = user_agent;
        state.workflow.save_profile_meta(meta)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

/// `async` + `spawn_blocking`: deleting the active profile stops the kernel and
/// rewrites the mode, so the whole operation runs under the proxy-mode lock —
/// taken **before the first side effect** (stopping the kernel, removing the
/// version directories) and held through the cleanup. A mode operation that is
/// still waiting for an administrator prompt can therefore not be interleaved
/// with a delete that would leave the mode machine pointing at a TUN kernel
/// whose profile no longer exists.
#[tauri::command]
pub async fn remove_profile(app: tauri::AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _op = begin_runtime_op(&state)?;
        let meta_active = state
            .workflow
            .profiles
            .get(&id)
            .ok()
            .flatten()
            .map(|p| p.active)
            .unwrap_or(false);
        let km = &state.workflow.kernel;
        let kernel_running_before = km.active_kernel() != crate::kernel::ActiveKernel::None;
        let (running_profile_before, _) = km.running_target();
        let km_active_profile_before = km.active_profile();
        let stop_for_removed = should_stop_for_removed_profile(
            &id,
            kernel_running_before,
            running_profile_before.as_deref(),
            km_active_profile_before.as_deref(),
            meta_active,
        );
        let result = state.workflow.remove_profile(&id);
        if result.is_ok() && stop_for_removed {
            // The profile that was serving traffic is gone: stop the kernel and
            // converge the system proxy to Direct. Never stop a *different*
            // profile that kept running while a stale active-flagged profile
            // was deleted. The mode_op lock is already held, so the locked
            // cleanup is used directly (re-entering would deadlock).
            if let Err(e) =
                crate::modes::stop_kernel_and_converge_locked(&state, "running profile removed")
            {
                eprintln!("remove_profile cleanup: {e}");
                return Err(format!("订阅已删除，但停止内核 / 还原系统代理失败：{e}"));
            }
        }
        if result.is_ok() {
            crate::request_tray_sync(&app);
            notify_state_changed(&app);
        }
        result
    })
    .await
    .map_err(|e| format!("删除订阅任务失败：{e}"))?
}

/// Pure decision: after removing `removed_id`, does the caller need to stop
/// the kernel and converge the system proxy?
///
/// `meta.active` alone is NOT sufficient: another profile may actually be
/// serving traffic while a stale metadata entry still has `active = true`.
fn should_stop_for_removed_profile(
    removed_id: &str,
    kernel_running_before: bool,
    running_profile_before: Option<&str>,
    km_active_profile_before: Option<&str>,
    meta_active: bool,
) -> bool {
    if !kernel_running_before {
        // Kernel already stopped (possibly by workflow.remove_profile itself
        // or before we were called): only converge proxy state when this was
        // the active profile or a kernel is somehow still running.
        return meta_active;
    }
    match running_profile_before.or(km_active_profile_before) {
        Some(rp) => rp == removed_id,
        None => meta_active,
    }
}

#[tauri::command]
pub async fn switch_profile(app: tauri::AppHandle, id: String) -> Result<UpdateReport, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<UpdateReport, String> {
        let state = app.state::<AppState>();
        let _op = begin_runtime_op(&state)?;
        let report = state.workflow.switch_profile(&id);
        attach_obs_after_locked(&state, &report);
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        Ok(report)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub async fn import_pasted(
    app: tauri::AppHandle,
    id: String,
    name: String,
    content: String,
) -> Result<UpdateReport, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<UpdateReport, String> {
        let state = app.state::<AppState>();
        let _op = begin_runtime_op(&state)?;
        let report = state.workflow.import_pasted(&id, &name, &content, None);
        attach_obs_after_locked(&state, &report);
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        Ok(report)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub async fn refresh_profile(app: tauri::AppHandle, id: String) -> Result<UpdateReport, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<UpdateReport, String> {
        let state = app.state::<AppState>();
        let getter = subscription_getter(&state);
        let _op = begin_runtime_op(&state)?;
        let report = state.workflow.refresh_profile(&id, &getter, None);
        attach_obs_after_locked(&state, &report);
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        Ok(report)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub async fn refresh_profile_metadata(app: tauri::AppHandle, id: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let getter = subscription_getter(&state);
        state.workflow.refresh_profile_metadata(&id, &getter)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub async fn scan_vpn_profiles(app: tauri::AppHandle) -> Result<VpnScanReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.workflow.scan_vpn_profiles()
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))
}

/// Re-read the local file linked to `id`; changed content becomes a pending
/// version (still not applied).
#[tauri::command]
pub async fn sync_local_file(
    app: tauri::AppHandle,
    id: String,
) -> Result<LocalImportReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.workflow.sync_local_file(&id)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))
}

/// Move a locally discovered profile into the user's own subscription list
/// (`我的订阅`) without restarting or switching the active kernel.
#[tauri::command]
pub async fn adopt_local_profile(app: tauri::AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.workflow.adopt_local_profile(&id)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

/// After an apply attempt: on success — or after a successful rollback that
/// left a kernel serving — (re)attach the traffic/log collectors; on a **failed
/// rollback** run the unified cleanup (restore system proxy, converge mode to
/// Direct) so the user is not left offline.
///
/// Caller MUST already hold `mode_op` (the WebView commands above and the tray
/// / launch paths in `lib.rs` all run on worker threads holding `mode_op`).
/// Uses `stop_kernel_and_converge_locked` so a failed rollback never
/// self-deadlocks on a non-reentrant mutex nor skips cleanup with a 200 ms
/// "busy" bail-out (which used to leave the system proxy pointing at a dead
/// kernel).
pub(crate) fn attach_obs_after_locked(state: &AppState, report: &UpdateReport) {
    match collector_action_after_apply(
        report.outcome.ok,
        report.outcome.rollback_failed,
        state.workflow.kernel.active_kernel() != crate::kernel::ActiveKernel::None,
    ) {
        CollectorAction::Attach => attach_collectors(state),
        CollectorAction::Stop => state.collectors.stop(),
        CollectorAction::ConvergeAndStop => {
            match crate::modes::stop_kernel_and_converge_locked(state, "rollback failed") {
                Ok(note) => eprintln!("apply failed and rollback failed: {note}"),
                Err(e) => eprintln!("apply failed, rollback failed, and cleanup failed: {e}"),
            }
            state.collectors.stop();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollectorAction {
    Attach,
    Stop,
    ConvergeAndStop,
}

/// Decide what happens to observability collectors after an apply attempt.
///
/// A *successful* rollback restarts the previous kernel on a fresh controller
/// port/secret, so collectors must re-attach to the live controller (or stay
/// stopped when rollback left no kernel running).
fn collector_action_after_apply(
    outcome_ok: bool,
    rollback_failed: bool,
    kernel_running: bool,
) -> CollectorAction {
    if outcome_ok {
        return CollectorAction::Attach;
    }
    if rollback_failed {
        return CollectorAction::ConvergeAndStop;
    }
    if kernel_running {
        CollectorAction::Attach
    } else {
        CollectorAction::Stop
    }
}

#[tauri::command]
pub fn read_override(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Option<String>, String> {
    state
        .workflow
        .profiles
        .read_override(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_override(
    app: tauri::AppHandle,
    id: String,
    text: Option<String>,
) -> Result<UpdateReport, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<UpdateReport, String> {
        let state = app.state::<AppState>();
        let _op = begin_runtime_op(&state)?;
        let report = state.workflow.save_override(&id, text.as_deref());
        attach_obs_after_locked(&state, &report);
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        Ok(report)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub async fn reapply_profile(app: tauri::AppHandle, id: String) -> Result<UpdateReport, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<UpdateReport, String> {
        let state = app.state::<AppState>();
        let _op = begin_runtime_op(&state)?;
        let report = state.workflow.reapply_override(&id);
        attach_obs_after_locked(&state, &report);
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        Ok(report)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

// ---------------------------------------------------------------------------
// Kernel
// ---------------------------------------------------------------------------

fn autostart_target_mode(
    last_mode: aether_core::state::ProxyMode,
    tun_ready: bool,
) -> aether_core::state::ProxyMode {
    if !last_mode.tun() || tun_ready {
        return last_mode;
    }
    if last_mode.system_proxy() {
        aether_core::state::ProxyMode::SystemProxy
    } else {
        aether_core::state::ProxyMode::Direct
    }
}

pub(crate) fn start_on_launch(state: &AppState) -> Result<UpdateReport, String> {
    start_with_preferences_inner(state, None, false)
}

pub(crate) fn start_with_preferences(state: &AppState, id: Option<&str>) -> Result<UpdateReport, String> {
    start_with_preferences_inner(state, id, true)
}

fn start_with_preferences_inner(
    state: &AppState,
    id: Option<&str>,
    allow_tun_uac: bool,
) -> Result<UpdateReport, String> {
    let attempted_exe = state.workflow.kernel.kernel_exe();
    let mut report = match id {
        Some(id) => state.workflow.reapply_override_forced(id),
        None => state.workflow.ensure_running(),
    };
    if !report.outcome.ok && crate::recover_failed_kernel_after_launch(state, &attempted_exe) {
        report.outcome.ok = true;
        report.outcome.error = None;
        report.error = None;
    }
    attach_obs_after_locked(state, &report);
    if report.outcome.ok {
        let mut target = state.prefs_snapshot().last_mode;
        if !allow_tun_uac && target.tun() {
            target = autostart_target_mode(target, crate::modes::tun_helper_ready(state));
        }
        if target != state.mode_machine().mode() {
            if let Err(error) = crate::modes::switch_mode_with_lock_held(state, target) {
                if target.system_proxy() && target.tun() {
                    let _ = crate::modes::switch_mode_with_lock_held(state, aether_core::state::ProxyMode::SystemProxy);
                }
                return Err(format!("代理接入未完全生效：{error}"));
            }
        }
    }
    Ok(report)
}

#[tauri::command]
pub async fn kernel_start(app: tauri::AppHandle, id: String) -> Result<UpdateReport, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<UpdateReport, String> {
        let state = app.state::<AppState>();
        let _op = begin_runtime_op(&state)?;
        let report = start_with_preferences(&state, Some(&id));
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        report
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub fn kernel_running(state: tauri::State<'_, AppState>) -> bool {
    // Either the sidecar or the helper-owned TUN kernel counts as running.
    state.workflow.kernel.active_kernel() != crate::kernel::ActiveKernel::None
}

#[tauri::command]
pub async fn list_proxies(
    app: tauri::AppHandle,
) -> Result<std::collections::BTreeMap<String, serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.workflow.kernel.list_proxies()
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub async fn preview_proxies(
    app: tauri::AppHandle,
    id: String,
) -> Result<crate::proxy_preview::ProxyPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::proxy_preview::load(&app.state::<AppState>().workflow, &id)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn preview_delays(
    app: tauri::AppHandle,
    id: String,
    version: String,
    names: Vec<String>,
) -> Result<std::collections::BTreeMap<String, i64>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::proxy_preview::measure(&app.state::<AppState>().workflow, &id, &version, names)
    })
    .await
    .map_err(|error| format!("测速任务失败：{error}"))?
}

#[tauri::command]
pub async fn select_proxy(
    app: tauri::AppHandle,
    group: String,
    name: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let res = state.workflow.kernel.select_proxy(&group, &name);
        if res.is_ok() {
            state.remember_proxy_selection(&group, &name);
            crate::request_tray_sync(&app);
            notify_state_changed(&app);
        }
        res
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

/// `async` + `spawn_blocking`: runs the blocking controller TCP probe off the
/// Tokio worker pool so concurrent probes never starve unrelated IPC calls.
#[tauri::command]
pub async fn proxy_delay(
    app: tauri::AppHandle,
    name: String,
    url: String,
    timeout_ms: Option<u32>,
) -> Result<u64, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state
            .workflow
            .kernel
            .proxy_delay(&name, &url, timeout_ms.unwrap_or(3000))
    })
    .await
    .map_err(|e| format!("测速任务失败：{e}"))?
}

/// See [`proxy_delay`] — same blocking profile, same reason to use `spawn_blocking`.
#[tauri::command]
pub async fn group_delay(
    app: tauri::AppHandle,
    group: String,
    url: String,
    timeout_ms: Option<u32>,
) -> Result<std::collections::BTreeMap<String, u64>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state
            .workflow
            .kernel
            .group_delay(&group, &url, timeout_ms.unwrap_or(3000))
    })
    .await
    .map_err(|e| format!("整组测速任务失败：{e}"))?
}

#[tauri::command]
pub async fn connections(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.workflow.kernel.connections()
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub async fn system_connections() -> Result<Vec<aether_sys::SystemConnection>, String> {
    tauri::async_runtime::spawn_blocking(aether_sys::system_connections)
        .await
        .map_err(|error| error.to_string())?
}

/// Recent traffic samples from the background `/traffic` collector.
#[tauri::command]
pub fn traffic_recent(
    state: tauri::State<'_, AppState>,
    limit: Option<usize>,
) -> Vec<crate::obs::TrafficPoint> {
    crate::obs::traffic_snapshot(&state.obs, limit.unwrap_or(60))
}

/// Recent kernel log lines from the background `/logs` collector.
#[tauri::command]
pub fn logs_recent(
    state: tauri::State<'_, AppState>,
    limit: Option<usize>,
) -> Vec<crate::obs::LogLine> {
    crate::obs::logs_snapshot(&state.obs, limit.unwrap_or(100))
}

/// Attach the observability collectors to the currently running kernel
/// (idempotent: repeated calls for the same kernel are a no-op).
#[tauri::command]
pub fn obs_attach(state: tauri::State<'_, AppState>) -> bool {
    match state.workflow.kernel.controller_info() {
        Some((port, secret)) => {
            state
                .collectors
                .attach(port, secret, std::sync::Arc::clone(&state.obs));
            true
        }
        None => false,
    }
}

/// Stop the observability collectors (called when the kernel stops).
#[tauri::command]
pub fn obs_stop(state: tauri::State<'_, AppState>) -> bool {
    state.collectors.stop();
    true
}

/// Read-only health probe for the UI: returns a message when the kernel is
/// unhealthy. **Recovery is performed by the Rust background monitor**
/// (`spawn_health_monitor`), not here — this avoids the WebView and the monitor
/// racing to run the cleanup twice.
#[tauri::command]
pub async fn kernel_health_check(app: tauri::AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        if crate::modes::kernel_health_problem(&state) {
            return Some("内核似乎已异常退出，正在自动恢复系统代理…".to_string());
        }
        uninitialized_rule_provider_warning(&app, state.inner())
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))
}

/// Short per-request budget for the read-only rule-provider probe so a slow
/// controller never stalls the UI's health polling.
const RULE_PROVIDER_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(800);

/// Runtime gate for the read-only uninitialized HTTP rule-provider check.
///
/// Read-only: never restarts the kernel, never changes network/proxy mode, and
/// holds `mode_op` only non-blockingly so an in-flight mode/profile transition
/// is never raced (and never waited on).
fn uninitialized_rule_provider_warning(app: &tauri::AppHandle, state: &AppState) -> Option<String> {
    if !rule_provider_gate_ready(state) {
        return None;
    }
    let _op = state.try_begin_mode_op(std::time::Duration::ZERO)?;
    if !rule_provider_gate_ready(state) {
        return None;
    }
    let (port, secret) = state.workflow.kernel.controller_info()?;
    let client =
        aether_core::controller::ControllerClient::new(port, &secret, RULE_PROVIDER_PROBE_TIMEOUT)
            .ok()?;
    let config = client.get_configs().ok()?;
    if !is_rule_mode_config(&config) {
        return None;
    }
    let providers = client.rule_providers().ok()?.providers;
    let pending_names: Vec<String> = providers
        .iter()
        .filter(|(_, entry)| is_uninitialized_http_rule_provider(entry))
        .map(|(name, _)| name.clone())
        .collect();
    if pending_names.is_empty() {
        return None;
    }
    let warning = uninitialized_rule_provider_message(&providers);
    let mut retry = state.rule_retry.lock().unwrap_or_else(|error| error.into_inner());
    let offset = match *retry {
        Some((previous, time, _)) if previous == port && time.elapsed().as_secs() < 60 => {
            return warning;
        }
        Some((previous, _, cursor)) if previous == port => cursor,
        _ => 0,
    };
    let (batch, next_offset) = select_retry_batch(&pending_names, offset, 4);
    *retry = Some((port, std::time::Instant::now(), next_offset));
    drop(retry);
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Ok(repair) = aether_core::controller::ControllerClient::new(
            port, secret, std::time::Duration::from_secs(12),
        ) else { return };
        for name in batch {
            let Some(state) = handle.try_state::<AppState>() else { break };
            if !rule_provider_gate_ready(&state)
                || state.workflow.kernel.controller_info().map(|info| info.0) != Some(port)
                || state.workflow.kernel.desired_rule_mode() != "rule"
            {
                break;
            }
            let _ = repair.refresh_rule_provider(&name);
        }
    });
    warning
}

fn select_retry_batch(names: &[String], offset: usize, limit: usize) -> (Vec<String>, usize) {
    if names.is_empty() || limit == 0 {
        return (Vec::new(), 0);
    }
    let start = offset % names.len();
    let take = names.len().min(limit);
    let mut batch = Vec::with_capacity(take);
    for i in 0..take {
        batch.push(names[(start + i) % names.len()].clone());
    }
    (batch, (start + take) % names.len())
}

fn rule_provider_gate_ready(state: &AppState) -> bool {
    let kernel_state = state.kernel_machine().state();
    let mode_pending = state.mode_machine().pending().is_some();
    // `kernel_health_check` already ran `kernel_health_problem` (including its
    // TUN controller probe) immediately before calling us, so here we only
    // re-check cheap local lifecycle flags under `mode_op`.
    rule_provider_probe_allowed(
        state.is_shutting_down(),
        state.workflow.kernel.in_transition(),
        crate::modes::mode_switch_active(state),
        mode_pending,
        kernel_state,
    )
}

fn rule_provider_probe_allowed(
    shutting_down: bool,
    in_transition: bool,
    mode_switch_active: bool,
    mode_pending: bool,
    kernel_state: aether_core::state::KernelState,
) -> bool {
    !shutting_down
        && !in_transition
        && !mode_switch_active
        && !mode_pending
        && kernel_state == aether_core::state::KernelState::Running
}

#[cfg(test)]
fn probe_rule_provider_warning(
    client: &aether_core::controller::ControllerClient,
) -> Option<String> {
    let cfg = client.get_configs().ok()?;
    if !is_rule_mode_config(&cfg) {
        return None;
    }
    // Query `/providers/rules` only in rule mode so non-rule mode and an
    // incompatible `/configs` never pay for the extra request.
    let providers = client.rule_providers().ok()?;
    uninitialized_rule_provider_message(&providers.providers)
}

fn is_rule_mode_config(cfg: &serde_json::Value) -> bool {
    cfg.get("mode")
        .and_then(serde_json::Value::as_str)
        .map(|m| m.trim().eq_ignore_ascii_case("rule"))
        .unwrap_or(false)
}

/// Count only HTTP rule providers that have never loaded their remote rules.
///
/// mihomo v1.19.35 serializes `updatedAt` as Go's zero time
/// (`0001-01-01T00:00:00Z`) until a fetch (or cache read) succeeds. A legitimately
/// loaded empty rule set has `ruleCount == 0` with a non-zero `updatedAt`.
/// File/Inline providers and entries with rules already in memory are skipped.
#[cfg(test)]
fn count_uninitialized_http_rule_providers(
    providers: &std::collections::BTreeMap<String, serde_json::Value>,
) -> usize {
    providers
        .values()
        .filter(|entry| is_uninitialized_http_rule_provider(entry))
        .count()
}

fn is_uninitialized_http_rule_provider(entry: &serde_json::Value) -> bool {
    let Some(obj) = entry.as_object() else {
        return false;
    };
    let is_http = match obj.get("vehicleType").and_then(serde_json::Value::as_str) {
        Some(v) => v.trim().eq_ignore_ascii_case("http"),
        None => obj
            .get("type")
            .and_then(serde_json::Value::as_str)
            .map(|t| t.trim().eq_ignore_ascii_case("http"))
            .unwrap_or(false),
    };
    if !is_http {
        return false;
    }
    match obj.get("ruleCount") {
        None | Some(serde_json::Value::Null) => {}
        Some(v) => match v.as_i64() {
            Some(0) => {}
            // Positive ruleCount (loaded or fallback payload) or malformed field:
            // never guess.
            _ => return false,
        },
    }
    match obj.get("updatedAt") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::String(s)) => {
            let t = s.trim();
            t.is_empty() || t.starts_with("0001-")
        }
        Some(_) => false,
    }
}

fn is_ad_block_rule_provider_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "ad" | "ads"
            | "adrules"
            | "adblock"
            | "adguard"
            | "anti-ad"
            | "antiad"
            | "banad"
            | "banprogramad"
            | "advertising"
            | "reject"
    ) {
        return true;
    }
    [
        "-ads",
        "_ads",
        "-adrules",
        "_adrules",
        "-adblock",
        "_adblock",
        "-adguard",
        "_adguard",
        "-advertising",
        "_advertising",
    ]
    .iter()
    .any(|suffix| lower.ends_with(suffix))
}

fn count_uninitialized_core_http_rule_providers(
    providers: &std::collections::BTreeMap<String, serde_json::Value>,
) -> usize {
    providers
        .iter()
        .filter(|(name, entry)| {
            !is_ad_block_rule_provider_name(name) && is_uninitialized_http_rule_provider(entry)
        })
        .count()
}

fn uninitialized_rule_provider_message(
    providers: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Option<String> {
    let count = count_uninitialized_core_http_rule_providers(providers);
    if count == 0 {
        return None;
    }
    // Privacy: deliberately contains only the count — never provider names,
    // source URLs, or raw controller errors.
    Some(format!(
        "有 {count} 个在线规则集尚未加载，部分分流可能受影响。正在自动重试，请检查规则源和网络连接。"
    ))
}

#[tauri::command]
pub async fn close_connections(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.workflow.kernel.close_connections()
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

/// `async` + `spawn_blocking`: serialised with the proxy-mode operations (a
/// kernel that is about to be replaced by a TUN switch must not be patched in
/// the meantime) and must not block the WebView's main thread.
#[tauri::command]
pub async fn patch_mode(app: tauri::AppHandle, mode: String) -> Result<(), String> {
    if !["rule", "global", "direct"].contains(&mode.as_str()) {
        return Err(format!("invalid rule mode: {mode}"));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _op = begin_runtime_op(&state)?;
        let res = state.workflow.kernel.patch_mode(&mode);
        if res.is_ok() {
            state.remember_rule_mode(&mode);
            crate::request_tray_sync(&app);
            notify_state_changed(&app);
        }
        res
    })
    .await
    .map_err(|e| format!("切换规则模式任务失败：{e}"))?
}

#[tauri::command]
pub async fn get_rule_mode(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.workflow.kernel.rule_mode()
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

// ---------------------------------------------------------------------------
// Proxy mode (Direct / SystemProxy / Tun) + system integration
// ---------------------------------------------------------------------------

/// `async` + `spawn_blocking`: switching to TUN may have to register the
/// built-in privileged helper first (one UAC prompt, then up to 10 s waiting for
/// its Named Pipe), and that must never freeze the WebView's main thread.
///
/// `mode` in the reply is the mode that **actually** took effect (the machine
/// converges to `direct` when the kernel lost the right to use a proxy).
#[tauri::command]
pub async fn set_mode(app: tauri::AppHandle, mode: String, enabled: Option<bool>) -> ModeResult {
    let target = match mode.as_str() {
        "direct" => aether_core::state::ProxyMode::Direct,
        "system_proxy" => aether_core::state::ProxyMode::SystemProxy,
        "tun" => aether_core::state::ProxyMode::Tun,
        other => {
            return ModeResult {
                mode: other.to_string(),
                ok: false,
                message: Some(format!("unknown mode: {other}")),
            }
        }
    };
    let requested = mode.clone();
    let switched = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let res = crate::modes::switch_mode(&state, target, enabled.or(Some(true)));
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        res
    })
    .await;
    match switched {
        Ok(Ok(actual)) => ModeResult {
            mode: actual.as_str().to_string(),
            ok: true,
            message: None,
        },
        Ok(Err(e)) => ModeResult {
            mode: requested,
            ok: false,
            message: Some(e),
        },
        Err(e) => ModeResult {
            mode: requested,
            ok: false,
            message: Some(format!("切换模式任务失败：{e}")),
        },
    }
}

/// `async` + `spawn_blocking`: the kernel stop waits for any in-flight proxy
/// mode operation (a TUN bootstrap behind a UAC prompt can hold it for a
/// minute), so it must not run on the WebView's main thread.
#[tauri::command]
pub async fn kernel_stop(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        // Unified cleanup: stop the kernel, stop TUN if active, restore the
        // system proxy (ownership-checked) and converge the mode machine to
        // Direct. A failed system-proxy restore is reported back instead of
        // being swallowed.
        let res = crate::modes::stop_kernel_and_converge(&state, "user stopped the kernel").map(|_| ());
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        res
    })
    .await
    .map_err(|e| format!("停止内核任务失败：{e}"))?
}

#[tauri::command]
pub async fn reset_proxy(app: tauri::AppHandle, force: bool) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let res = crate::modes::reset_proxy(&state, force);
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        res
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub fn autostart_get() -> Result<bool, String> {
    #[cfg(windows)]
    {
        autostart::is_enabled().map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Err("autostart is only supported on Windows".to_string())
    }
}

#[tauri::command]
pub fn autostart_set(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            autostart::enable(&format!("\"{}\"", exe.display())).map_err(|e| e.to_string())
        } else {
            autostart::disable().map_err(|e| e.to_string())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("autostart is only supported on Windows".to_string())
    }
}

/// `async` + `spawn_blocking`: a busy helper pipe can stall `WaitNamedPipeW`
/// for up to 10 s, which must not freeze the window or starve Tokio workers.
#[tauri::command]
pub async fn tun_status(app: tauri::AppHandle) -> Result<aether_sys::TunStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let ctl = state.tun_controller();
        match aether_sys::TunController::status(ctl) {
            Ok(s) => Ok(s),
            Err(aether_sys::SysError::HelperUnavailable(_)) => Ok(aether_sys::TunStatus::default()),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
    .map_err(|e| format!("查询 TUN 状态任务失败：{e}"))?
}

/// `async` + `spawn_blocking` for the same reason as [`tun_status`].
///
/// Answers "is the service **registered**", not "does the pipe answer": a
/// registered-but-stopped service must still offer its uninstall entry.
#[tauri::command]
pub async fn tun_service_installed() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(windows)]
        {
            if let Some(state) = aether_sys::tun_service_state(aether_sys::windows::TUN_SERVICE_NAME)
            {
                return Ok(state.registered);
            }
            // SCM query unavailable: fall back to "the pipe answers".
            let ctl = aether_sys::windows::WindowsTunController::new();
            Ok(aether_sys::TunController::is_installed(&ctl).unwrap_or(false))
        }
        #[cfg(not(windows))]
        {
            Ok(false)
        }
    })
    .await
    .map_err(|e| format!("查询 TUN 服务任务失败：{e}"))?
}

/// `async`: registers (and starts) the built-in privileged TUN helper through
/// one UAC prompt. The UI never needs this any more — `set_mode` brings the
/// helper up on demand — it stays for scripted / repair use.
#[tauri::command]
pub async fn install_tun_service(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        if state.is_shutting_down() {
            return Err("应用正在退出，无法安装服务".to_string());
        }
        crate::modes::run_service_install(true, &state)
    })
    .await
    .map_err(|e| format!("install task failed: {e}"))?
}

/// `async`: removes the built-in TUN helper (settings → 诊断与排障).
#[tauri::command]
pub async fn uninstall_tun_service(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        if state.is_shutting_down() {
            return Err("应用正在退出，无法卸载服务".to_string());
        }
        crate::modes::run_service_install(false, &state)
    })
    .await
    .map_err(|e| format!("uninstall task failed: {e}"))?
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn sanitize_diagnostic(json_text: String) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(&json_text).map_err(|e| format!("invalid json: {e}"))?;
    let (sanitized, stats) = redact::sanitize_diagnostic(&value);
    let violations = redact::self_check(&sanitized);
    if !violations.is_empty() {
        return Err(format!(
            "diagnostic self-check failed with {} violation(s): {}",
            violations.len(),
            serde_json::to_string(&violations).unwrap_or_default()
        ));
    }
    let envelope = serde_json::json!({ "sanitized": sanitized, "stats": stats });
    Ok(envelope.to_string())
}

/// Build a fresh diagnostic bundle (sanitised) from the current runtime state.
#[tauri::command]
pub async fn export_diagnostic(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let kernel = state.kernel_machine();
        let mode = state.mode_machine();
        let status = CoreStatus::from_machines(&kernel, &mode);
        drop(kernel);
        drop(mode);
        let mut nodes: Vec<serde_json::Value> = Vec::new();
        if let Ok(proxies) = state.workflow.kernel.list_proxies() {
            for (name, v) in proxies.iter().take(50) {
                nodes.push(serde_json::json!({
                    "name": name,
                    "type": v.get("type").and_then(|t| t.as_str()).unwrap_or(""),
                }));
            }
        }
        // Recent kernel logs (already redacted when they entered the ring buffer).
        // Format as parseable `level=… msg="…"` lines so the sanitiser treats them
        // as structured fields rather than whole-line placeholders.
        let log_lines: Vec<String> = crate::obs::logs_snapshot(&state.obs, 100)
            .into_iter()
            .map(|l| {
                let escaped = l.payload.replace('\\', "\\\\").replace('"', "\\\"");
                format!("level={} msg=\"{}\"", l.level, escaped)
            })
            .collect();
        let bundle = serde_json::json!({
            "app_version": env!("CARGO_PKG_VERSION"),
            "core_version": aether_core::CORE_VERSION,
            "kernel_version": "v1.19.35",
            "platform": aether_sys::current_platform().as_str(),
            "kernel_state": status.kernel_state,
            "mode": status.mode,
            "proxy_allowed": status.proxy_allowed,
            "last_good_valid": status.last_good_valid,
            "last_good_version": status.last_good,
            "nodes_count": nodes.len(),
            "nodes": nodes,
            "logs": log_lines
        });
        sanitize_diagnostic(bundle.to_string())
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

// ---------------------------------------------------------------------------
// Launch preferences (auto start kernel / restore last mode)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn app_prefs_get(state: tauri::State<'_, AppState>) -> crate::prefs::AppPrefs {
    state.prefs_snapshot()
}

/// Patch the launch preferences. Any field left `None` keeps its current value,
/// so the UI can toggle one switch without round-tripping the whole struct.
/// The read-modify-write runs under one lock, so a patch cannot overwrite a
/// field the tray or the floating ball committed in the meantime.
#[tauri::command]
pub fn app_prefs_set(
    state: tauri::State<'_, AppState>,
    auto_start_kernel: Option<bool>,
    restore_last_mode: Option<bool>,
    close_action: Option<crate::prefs::CloseAction>,
    floating_enabled: Option<bool>,
    floating_style: Option<crate::prefs::FloatingStyle>,
    floating_pos: Option<(i32, i32)>,
    auto_check_updates: Option<bool>,
    skipped_update_version: Option<String>,
    auto_check_kernel_updates: Option<bool>,
    skipped_kernel_update_version: Option<String>,
) -> Result<crate::prefs::AppPrefs, String> {
    state.update_prefs(|next| {
        if let Some(v) = auto_start_kernel {
            next.auto_start_kernel = v;
        }
        if let Some(v) = restore_last_mode {
            next.restore_last_mode = v;
        }
        if let Some(v) = close_action {
            next.close_action = v;
        }
        if let Some(v) = floating_enabled {
            next.floating_enabled = v;
        }
        if let Some(v) = floating_style {
            next.floating_style = v;
        }
        if let Some(v) = floating_pos {
            next.floating_pos = Some(v);
        }
        if let Some(v) = auto_check_updates {
            next.auto_check_updates = v;
        }
        if let Some(v) = skipped_update_version {
            let trimmed = v.trim();
            next.skipped_update_version = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Some(v) = auto_check_kernel_updates {
            next.auto_check_kernel_updates = v;
        }
        if let Some(v) = skipped_kernel_update_version {
            let trimmed = v.trim();
            next.skipped_kernel_update_version = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
    })
}

#[tauri::command]
pub fn app_close_to_tray(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    crate::flush_main_window_bounds(&state);
    if let Some(window) = app.get_webview_window("main") {
        window.hide().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `async` + `spawn_blocking`: the teardown waits for any in-flight proxy mode
/// operation (a TUN bootstrap behind a UAC prompt can hold it for a minute) and
/// must not freeze the WebView's main thread while the window is closing.
#[tauri::command]
pub async fn app_quit(app: tauri::AppHandle) -> Result<(), String> {
    crate::request_quit(&app, 0);
    Ok(())
}

// ---------------------------------------------------------------------------
// App self-update (GitHub Releases)
// ---------------------------------------------------------------------------

pub(crate) fn subscription_getter(state: &AppState) -> aether_sys::FallbackHttpGetter {
    aether_sys::FallbackHttpGetter {
        local_proxy: running_proxy_hint(state),
    }
}

fn running_proxy_hint(state: &AppState) -> Option<String> {
    let active = state.workflow.kernel.active_kernel();
    if active == crate::kernel::ActiveKernel::None {
        None
    } else {
        Some(format!("127.0.0.1:{}", state.workflow.kernel.mixed_port()))
    }
}

#[tauri::command]
pub fn app_update_status(state: tauri::State<'_, AppState>) -> crate::app_update::AppUpdateSnapshot {
    state.app_updater.snapshot()
}

#[tauri::command]
pub async fn app_update_check(
    app: tauri::AppHandle,
) -> Result<crate::app_update::AppUpdateSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let proxy = running_proxy_hint(&state);
        state.app_updater.check_for_updates(proxy.as_deref())
    })
    .await
    .map_err(|e| format!("检查更新任务失败：{e}"))
}

#[tauri::command]
pub async fn app_update_download(
    app: tauri::AppHandle,
) -> Result<crate::app_update::AppUpdateSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let proxy = running_proxy_hint(&state);
        state.app_updater.start_download(proxy)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

static APP_UPDATE_EXIT_SCHEDULED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Decide whether `apply_update` actually entered the install-and-restart
/// path and whether this call should schedule the process exit.
///
/// `apply_update` can legitimately return `Ok` without applying anything —
/// e.g. a corrupt/missing cached update package downgrades status back to
/// `"available"` (or returns `"error"`) and asks the user to re-download.
/// Only `status == "applying"` means an updater script was spawned to replace
/// the executable; exiting on `"available"` would just close the user's app
/// with no update applied. `already_scheduled` deduplicates concurrent
/// invocations so teardown/exit is scheduled at most once per process.
fn should_schedule_app_update_exit(status: &str, already_scheduled: bool) -> bool {
    status == "applying" && !already_scheduled
}

#[tauri::command]
pub async fn app_update_apply(
    app: tauri::AppHandle,
) -> Result<crate::app_update::AppUpdateSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let snap = state.app_updater.apply_update()?;
        if !should_schedule_app_update_exit(&snap.status, false) {
            return Ok(snap);
        }
        if APP_UPDATE_EXIT_SCHEDULED
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            return Ok(snap);
        }
        // Give the frontend a brief moment to receive this IPC response, then
        // run the ONE unified teardown + exit path (idempotent with tray quit,
        // close-to-exit and ExitRequested).
        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            crate::request_quit(&handle, 0);
        });
        Ok(snap)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))?
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") {
        return Err("仅支持打开 https:// 链接".to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd.exe")
            .args(["/C", "start", "", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("打开浏览器失败：{e}"))?;
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        let _ = trimmed;
        Err("当前平台暂不支持打开外部链接".to_string())
    }
}

// ---------------------------------------------------------------------------
// Kernel version / update
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn kernel_version_info(
    app: tauri::AppHandle,
) -> Result<crate::kernel_update::KernelVersionInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::kernel_update::version_info(&state.workflow.kernel)
    })
    .await
    .map_err(|e| format!("后台任务失败：{e}"))
}

/// Profile id of the currently active subscription (if any).
pub(crate) fn active_profile_id(state: &AppState) -> Option<String> {
    state
        .workflow
        .profiles
        .list()
        .ok()
        .and_then(|l| l.iter().find(|p| p.active).map(|p| p.id.clone()))
}

/// Restart the kernel with the current `KernelManager::kernel_exe`. Prefers the
/// **forced** re-apply: the config is byte-identical after a binary swap, and
/// the non-forced path would short-circuit on "same content" and leave the old
/// process running.
fn restart_kernel_with_current_exe(state: &AppState) -> UpdateReport {
    match active_profile_id(state) {
        Some(id) => state.workflow.reapply_override_forced(&id),
        None => state.workflow.ensure_running_forced(),
    }
}

/// `true` when the version string a kernel reports on `GET /version` (`actual`)
/// is the release we asked for (`want`).
///
/// Both sides are compared numerically when they parse as versions, so
/// `1.19.35` and `v1.19.35` are the same release; unparseable strings (custom
/// builds) fall back to a case-insensitive exact match.
fn version_reported_is(actual: &str, want: &str) -> bool {
    match (
        crate::paths::parse_version(actual),
        crate::paths::parse_version(want),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => actual.trim().eq_ignore_ascii_case(want.trim()),
    }
}

/// Is the kernel that is running right now the one we expect?
///
/// * **Sidecar** — it must have been spawned from `expected_exe` (the process
///   records the binary it was started from).
/// * **TUN** — the helper resolves `cores/<ver>` itself and always takes the
///   highest version, so a path says nothing; `reported` (`GET /version`) is
///   the authority.
/// * Nothing answering on the controller is never a success.
/// * `expected_version = None` (the binary did not live under `cores/<ver>/`)
///   → any kernel that answers counts. Only used on the rollback path, after
///   the new binary was proven to be gone from the selection range.
fn update_took_effect(
    active: crate::kernel::ActiveKernel,
    sidecar_exe: Option<&std::path::Path>,
    expected_exe: &std::path::Path,
    reported: Option<&str>,
    expected_version: Option<&str>,
) -> bool {
    use crate::kernel::ActiveKernel;
    let binary_ok = match active {
        ActiveKernel::None => false,
        ActiveKernel::Sidecar => sidecar_exe.map(|p| p == expected_exe).unwrap_or(false),
        ActiveKernel::Tun => true,
    };
    if !binary_ok {
        return false;
    }
    match (reported, expected_version) {
        (Some(actual), Some(want)) => version_reported_is(actual, want),
        (Some(_), None) => true,
        // Nothing answers on the controller: we cannot claim anything ran.
        (None, _) => false,
    }
}

/// (Re)attach the traffic / log collectors to the kernel that is serving now.
/// Pruning of older kernel binaries lives here only: callers must not call
/// `prune_verified_kernel_if_running` separately, and pruning is skipped when
/// there is no live controller endpoint.
pub(crate) fn attach_collectors(state: &AppState) {
    if let Some((port, secret)) = state.workflow.kernel.controller_info() {
        state
            .collectors
            .attach(port, secret, std::sync::Arc::clone(&state.obs));
        // Only reached once a kernel is actually up and answering its
        // controller: safe to prune older kernel binaries now.
        crate::prune_verified_kernel_if_running(state);
    }
}

/// `async` + `spawn_blocking`: performs a network request (GitHub API), must
/// not block the main thread or starve Tokio workers.
#[tauri::command]
pub async fn kernel_check_update(
    app: tauri::AppHandle,
) -> Result<crate::kernel_update::KernelUpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::kernel_update::check_update(&state.workflow.kernel)
    })
    .await
    .map_err(|e| format!("检查内核更新任务失败：{e}"))?
}

/// `async` + `spawn_blocking`: downloads + verifies + installs the new kernel,
/// then swaps the binary path. When a kernel is already running the active
/// profile is **force-restarted** (a binary swap keeps the config identical),
/// and the kernel that answers afterwards is verified to be the new one —
/// sidecar: the binary it was spawned from; both kinds: `GET /version`. If that
/// fails the new binary is stopped, removed from the version selection range
/// and the previous kernel is brought back and re-verified; if that also fails
/// the proxy state is cleaned up and an explicit error returned.
#[tauri::command]
pub async fn kernel_update(
    app: tauri::AppHandle,
) -> Result<crate::kernel_update::KernelUpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let km = &state.workflow.kernel;
        let mut info = crate::kernel_update::check_update(km)?;
        if !info.has_update {
            return Ok(info);
        }
        if state.is_shutting_down() {
            return Err("应用正在退出，已取消内核更新".to_string());
        }
        // Download + extract + self-check WITHOUT holding mode_op (a download
        // can take up to 60 s and must never block manual stop/switch/exit).
        let configured_before_download = km.kernel_exe();
        // `download_and_install` stages in `<data_root>/updates/kernel-stage-*`
        // (outside `cores/`), runs `-v` verification, and atomically commits to
        // `cores/<ver>/` (clearing any stale quarantine marker on success).
        let installed = crate::kernel_update::download_and_install(km, &info)?;

        // Serialise the swap + restart + rollback with switch_mode /
        // kernel_stop / shutdown / profile apply (mode_op).
        let _op = state.begin_mode_op();
        if state.is_shutting_down() {
            // Never leave an unverified kernel in cores/ for next launch to
            // auto-select when the app is exiting right now.
            let _ = remove_installed_kernel(&km.data_root, &installed);
            return Err("应用正在退出，已取消内核切换（新内核未启用）".to_string());
        }
        if km.kernel_exe() != configured_before_download {
            let _ = remove_installed_kernel(&km.data_root, &installed);
            return Err("下载期间内核路径已被其他操作更改，已放弃本次内核切换".to_string());
        }
        // Snapshot the state that is ACTUALLY serving under the lock (not 60 s
        // ago before the download): rollback restores exactly this.
        let previous = km.kernel_exe();
        let previous_version = crate::paths::version_of_kernel_path(&previous);
        // What the running kernel has to report afterwards: the version directory
        // it was installed under, or the release tag when that is not a version
        // path. An update is never accepted without this matching.
        let want_version = crate::paths::version_of_kernel_path(&installed)
            .unwrap_or_else(|| info.latest_version.clone());
        // Snapshot what is serving traffic at the moment of the swap: which kind of
        // kernel it is and what it reports on `GET /version`. Under TUN the helper
        // picks the binary itself, so the reported version — not the configured
        // path — is what a rollback has to bring back.
        let previous_kind = km.active_kernel();
        let previous_reported = if previous_kind != crate::kernel::ActiveKernel::None {
            km.controller_version()
        } else {
            None
        };
        let previous_profile = km.active_profile().or_else(|| active_profile_id(&state));
        km.set_kernel_exe(installed.clone());

        if previous_kind != crate::kernel::ActiveKernel::None {
            let restart = restart_kernel_with_current_exe(&state);
            let active = km.active_kernel();
            let sidecar_exe = km.sidecar_exe();
            let reported = km.controller_version();
            if restart.outcome.ok
                && update_took_effect(
                    active,
                    sidecar_exe.as_deref(),
                    &installed,
                    reported.as_deref(),
                    Some(want_version.as_str()),
                )
            {
                attach_collectors(&state);
                let _ = crate::kernel_update::prune_old_versions(&km.data_root, &installed);
                crate::request_tray_sync(&app);
                notify_state_changed(&app);
                info.has_update = false;
                info.current_version = Some(info.latest_version.clone());
                return Ok(info);
            }
            let reason = if !restart.outcome.ok {
                restart.error.unwrap_or_else(|| "unknown error".to_string())
            } else if active == crate::kernel::ActiveKernel::None {
                "no kernel is running after the restart".to_string()
            } else if active == crate::kernel::ActiveKernel::Sidecar
                && sidecar_exe.as_deref() != Some(installed.as_path())
            {
                "new kernel started from the wrong executable".to_string()
            } else {
                format!(
                    "kernel reports {} instead of {}",
                    reported.as_deref().unwrap_or("nothing"),
                    want_version
                )
            };
            let err = rollback_failed_update(
                &state,
                previous,
                previous_version,
                previous_reported,
                previous_kind,
                previous_profile,
                installed,
                &reason,
            );
            crate::request_tray_sync(&app);
            notify_state_changed(&app);
            return Err(err);
        }
        // No kernel was running: the new binary is in place for the next start.
        // Keep the previous version directory on disk (do NOT prune) until the
        // new binary has actually run and been verified, so next launch can
        // still fall back if the new binary fails at runtime.
        crate::request_tray_sync(&app);
        notify_state_changed(&app);
        info.has_update = false;
        info.current_version = Some(info.latest_version.clone());
        Ok(info)
    })
    .await
    .map_err(|e| format!("更新内核任务失败：{e}"))?
}

/// Undo an update that did not take over: stop **every** kernel process (so the
/// new binary is unlocked on Windows and the helper can no longer pick it),
/// delete the new binary and confirm it left the `<data_root>/cores`
/// version-selection range, restore the previous path, restart, and verify
/// through `GET /version` that the previous version is serving again.
///
/// Returns the error string for the caller to surface.
fn rollback_failed_update(
    state: &AppState,
    previous: std::path::PathBuf,
    previous_version: Option<String>,
    previous_reported: Option<String>,
    previous_kind: crate::kernel::ActiveKernel,
    previous_profile: Option<String>,
    installed: std::path::PathBuf,
    reason: &str,
) -> String {
    use crate::kernel::ActiveKernel;
    let km = &state.workflow.kernel;
    // Hold a transition guard for the whole rollback so the background health
    // monitor does not mistake the stop/re-start window for a kernel crash
    // (mode machine is still pointing at the previous mode, e.g. Tun).
    let _tg = km.begin_transition();

    // 1) Stop whatever is running: a live process keeps the new exe locked on
    //    Windows, and the helper would keep selecting it.
    state.collectors.stop();
    km.stop_active();
    //    A start that failed half-way can leave a helper-owned kernel behind
    //    that this process no longer tracks, so ask the helper directly and stop
    //    it. Nothing may still be running when the new binary is deleted below.
    let helper_note = match aether_sys::TunController::status(state.tun_controller()) {
        Ok(status) if status.running => {
            match aether_sys::TunController::stop(state.tun_controller()) {
                Ok(()) => "TUN helper kernel stopped".to_string(),
                Err(e) => format!("stopping the TUN helper kernel failed: {e}"),
            }
        }
        // Not running, or no helper installed / not supported here: nothing to stop.
        Ok(_) | Err(aether_sys::SysError::HelperUnavailable(_))
        | Err(aether_sys::SysError::Unsupported(_)) => String::new(),
        Err(e) => format!("TUN helper status unavailable: {e}"),
    };
    //    Whatever the helper answered, this manager must not keep pointing at a
    //    TUN endpoint any more: `active_kernel()` would otherwise report `Tun`
    //    for a kernel that is gone and the verification below would be bogus.
    km.clear_external_controller();

    // 2) Remove the new binary: it must be gone from `cores/` before anything
    //    is restarted, otherwise the helper (highest version wins) would pick
    //    the very binary we are rolling back.
    let removal = remove_installed_kernel(&km.data_root, &installed);
    if let Err(detail) = removal {
        // Caller already holds mode_op: use _locked cleanup directly (never
        // re-enter mode_op — re-entering used to time out and skip cleanup).
        let cleanup =
            crate::modes::stop_kernel_and_converge_locked(state, "kernel update rollback failed");
        let cleanup_note = match cleanup {
            Ok(note) => note,
            Err(e) => format!("cleanup also failed: {e}"),
        };
        let mut msg = format!(
            "kernel update failed ({reason}); could not remove the new kernel ({detail}); {cleanup_note}"
        );
        if !helper_note.is_empty() {
            msg.push_str(&format!("; {helper_note}"));
        }
        return msg;
    }

    // 3) Restore the previous binary and bring the previous kernel kind back.
    km.set_kernel_exe(previous.clone());
    let restored: Result<(), String> = match previous_kind {
        // The helper resolves the binary itself (highest `cores/<ver>`), so the
        // deleted new version can no longer be picked. Prefer the profile the
        // kernel was actually serving over whatever `profiles.json` marks now.
        ActiveKernel::Tun => match previous_profile
            .clone()
            .or_else(|| active_profile_id(state))
        {
            Some(id) => {
                if crate::paths::find_kernel(&km.data_root).as_deref() == Some(installed.as_path())
                {
                    Err("failed new kernel is still selected under cores/; refusing to launch TUN with it".to_string())
                } else {
                    km.activate_tun(&id)
                }
            }
            None => Err("no active profile for TUN".to_string()),
        },
        _ => {
            let report = restart_kernel_with_current_exe(state);
            if report.outcome.ok {
                Ok(())
            } else {
                Err(report
                    .error
                    .unwrap_or_else(|| "unknown error".to_string()))
            }
        }
    };
    // Verify through the controller that the *previous* kernel is serving again.
    //
    // What it has to report: the sidecar runs exactly the binary we point it at,
    // so the version parsed from that path. Under TUN, prefer what the controller
    // actually reported before the update (falling back to the configured path
    // version, then the highest remaining directory) so a different leftover
    // version on disk cannot be misreported as restoring the original kernel.
    let expected_version: Option<String> = match previous_kind {
        ActiveKernel::Tun => previous_reported
            .clone()
            .or_else(|| previous_version.clone())
            .or_else(|| {
                crate::paths::find_kernel(&km.data_root)
                    .as_deref()
                    .and_then(crate::paths::version_of_kernel_path)
            }),
        _ => previous_version
            .clone()
            .or_else(|| previous_reported.clone()),
    };
    let active = km.active_kernel();
    let sidecar_exe = km.sidecar_exe();
    let reported = km.controller_version();
    let verified = restored.is_ok()
        && update_took_effect(
            active,
            sidecar_exe.as_deref(),
            &previous,
            reported.as_deref(),
            expected_version.as_deref(),
        );
    if verified {
        attach_collectors(state);
        // Name the version that is actually serving: under TUN the helper picks
        // the binary itself, so the configured path is not what runs.
        let mut msg = format!(
            "new kernel failed to take over, rolled back to {} (running {}): {reason}",
            previous.display(),
            reported.as_deref().unwrap_or("unknown")
        );
        if !helper_note.is_empty() {
            msg.push_str(&format!("; {helper_note}"));
        }
        return msg;
    }

    // 4) Rollback failed too: stop everything and restore the system proxy so
    //    the user is not left offline.
    let rollback_err = restored.err().unwrap_or_else(|| {
        format!(
            "restored kernel is not the expected version (reports {}, expected {}; before the update it reported {})",
            reported.as_deref().unwrap_or("nothing"),
            expected_version.as_deref().unwrap_or("the previous binary"),
            previous_reported.as_deref().unwrap_or("nothing"),
        )
    });
    let cleanup =
        crate::modes::stop_kernel_and_converge_locked(state, "kernel update rollback failed");
    let cleanup_note = match cleanup {
        Ok(note) => note,
        Err(e) => format!("cleanup also failed: {e}"),
    };
    let mut msg = format!(
        "kernel update failed ({reason}); rollback to {} also failed ({rollback_err}); {cleanup_note}",
        previous.display()
    );
    if !helper_note.is_empty() {
        msg.push_str(&format!("; {helper_note}"));
    }
    msg
}

/// How many times to try deleting the new kernel before giving up (a process
/// that was just terminated can keep the file locked for a moment).
const REMOVE_ATTEMPTS: u32 = 5;

/// Delete the freshly installed kernel so neither binary scanner can pick it
/// again.
///
/// Both the desktop (`paths::find_kernel`) and the helper (`aether-service`)
/// only ever consider a `cores/<ver>/mihomo.exe` that **exists as a file**, so
/// a deleted binary is out of their version-selection range by construction;
/// the `find_kernel` check below additionally catches the file coming back
/// (a second app instance installing the same release concurrently). The caller
/// must have stopped every kernel process first — on Windows a running process
/// keeps the file locked.
///
/// Returns `Err(detail)` while the binary is still selectable: the caller must
/// then treat the rollback as failed instead of reporting a restored kernel.
fn remove_installed_kernel(
    data_root: &std::path::Path,
    installed: &std::path::Path,
) -> Result<(), String> {
    let mut last_err = String::new();
    for attempt in 1..=REMOVE_ATTEMPTS {
        match std::fs::remove_file(installed) {
            Ok(()) => break,
            Err(e) => {
                if !installed.exists() {
                    break; // already gone
                }
                last_err = e.to_string();
                if attempt < REMOVE_ATTEMPTS {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
        }
    }
    if installed.is_file() {
        // Still locked on disk: use the shared quarantine helper (writes the
        // shared `.aether-quarantined` marker FIRST, renames mihomo.exe away,
        // and best-effort moves the version directory out of `cores/`).
        if let Err(q_err) = crate::kernel_update::quarantine_failed_kernel(data_root, installed) {
            return Err(if last_err.is_empty() {
                q_err
            } else {
                format!("{last_err}; quarantine also failed: {q_err}")
            });
        }
    }
    if crate::paths::find_kernel(data_root).as_deref() == Some(installed) {
        return Err("the new binary is still the highest version under cores/".to_string());
    }
    if !installed.is_file() {
        if let Some(dir) = installed.parent() {
            // Remove leftover bookkeeping so an emptied version directory is
            // deleted cleanly (a leftover marker used to keep it non-empty).
            let _ = std::fs::remove_file(dir.join(crate::paths::KERNEL_QUARANTINE_MARKER));
            let _ = std::fs::remove_file(dir.join("manifest.json"));
            if std::fs::read_dir(dir)
                .map(|mut it| it.next().is_none())
                .unwrap_or(false)
            {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Egress (public) IP + geo
// ---------------------------------------------------------------------------

/// Public egress information shown on the dashboard's status card.
#[derive(Debug, Clone, Serialize)]
pub struct EgressInfo {
    /// Public IP as seen by the probe (through the tunnel when one is running).
    pub ip: String,
    /// ISO-3166 alpha-2 country code, upper case (`TW`, `US`, …), when known.
    pub country_code: Option<String>,
    /// Organisation / ISP reported by the probe, when known.
    pub org: Option<String>,
    /// Classified IP origin: `"residential"`, `"datacenter"`, or `"mobile"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_type: Option<String>,
    /// Classified quality tier: `"excellent"`, `"good"`, `"fair"`, or `"poor"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    /// Measured HTTP round-trip latency of the successful probe (ms).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
    /// Whether the probe flagged this exit as a known proxy/VPN.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_proxy: Option<bool>,
}

/// Cap for a geo-IP reply (a few hundred bytes in practice).
const EGRESS_MAX_BODY: usize = 64 * 1024;

/// Geo-IP probes, in order. Plain HTTP on purpose: the point is to learn what
/// the *network path* sees, and an HTTPS probe through a fake-ip tunnel would
/// add a TLS handshake for no extra information.
const EGRESS_PROBES: &[(&str, EgressShape)] = &[
    (
        "http://ip-api.com/json/?fields=status,countryCode,isp,org,as,mobile,proxy,hosting,query",
        EgressShape::IpApi,
    ),
    ("https://api.ip.sb/geoip", EgressShape::IpSb),
    ("https://ipinfo.io/json", EgressShape::IpInfo),
];

#[derive(Clone, Copy)]
enum EgressShape {
    IpApi,
    IpSb,
    IpInfo,
}

fn non_empty(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn classify_ip_type(
    hosting: Option<bool>,
    mobile: Option<bool>,
    org: Option<&str>,
) -> Option<&'static str> {
    if mobile == Some(true) {
        return Some("mobile");
    }
    if hosting == Some(true) {
        return Some("datacenter");
    }
    if hosting == Some(false) {
        return Some("residential");
    }
    let low = org?.to_ascii_lowercase();
    const DC_KEYS: &[&str] = &[
        "aws", "amazon", "google", "gcp", "microsoft", "azure", "oracle", "alibaba",
        "aliyun", "tencent", "digitalocean", "vultr", "linode", "akamai", "cloudflare",
        "hetzner", "ovh", "choopa", "zenlayer", "dmit", "bandwagon", "datacamp",
        "leaseweb", "cdn", "cloud", "hosting", "server", "vps", "datacenter",
    ];
    if DC_KEYS.iter().any(|k| low.contains(k)) {
        return Some("datacenter");
    }
    const RES_KEYS: &[&str] = &[
        "telecom", "chinanet", "unicom", "mobile", "pccw", "hkt", "chunghwa", "hinet",
        "ntt", "kddi", "softbank", "comcast", "verizon", "at&t", "singtel", "starhub",
        "broadband", "communications", "cable", "fiber", "isp",
    ];
    if RES_KEYS.iter().any(|k| low.contains(k)) {
        return Some("residential");
    }
    None
}

fn classify_quality(
    ip_type: Option<&str>,
    is_proxy: Option<bool>,
    latency_ms: Option<u32>,
) -> &'static str {
    if is_proxy == Some(true) {
        return if latency_ms.map(|ms| ms < 500).unwrap_or(true) {
            "fair"
        } else {
            "poor"
        };
    }
    match ip_type {
        Some("residential") | Some("mobile") => match latency_ms {
            None => "excellent",
            Some(ms) if ms <= 450 => "excellent",
            Some(ms) if ms <= 900 => "good",
            Some(_) => "fair",
        },
        Some("datacenter") => match latency_ms {
            Some(ms) if ms <= 220 => "excellent",
            None => "good",
            Some(ms) if ms <= 550 => "good",
            Some(ms) if ms <= 1000 => "fair",
            Some(_) => "poor",
        },
        _ => match latency_ms {
            None => "good",
            Some(ms) if ms <= 400 => "good",
            Some(ms) if ms <= 900 => "fair",
            Some(_) => "poor",
        },
    }
}

/// Parse one probe reply. `None` when it does not carry a usable IP.
fn parse_egress(shape: EgressShape, body: &[u8]) -> Option<EgressInfo> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let field = |k: &str| v.get(k).and_then(|x| x.as_str());
    let flag = |k: &str| v.get(k).and_then(|x| x.as_bool());
    let (ip, country, org, hosting, mobile, is_proxy) = match shape {
        EgressShape::IpApi => {
            // `status: "fail"` is a valid reply (rate limited / private IP).
            if field("status") != Some("success") {
                return None;
            }
            let org_text = field("org")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| field("isp"))
                .or_else(|| field("as"));
            (
                field("query"),
                field("countryCode"),
                org_text,
                flag("hosting"),
                flag("mobile"),
                flag("proxy"),
            )
        }
        EgressShape::IpSb => (
            field("ip"),
            field("country_code"),
            field("organization").or_else(|| field("isp")),
            None,
            None,
            None,
        ),
        EgressShape::IpInfo => (
            field("ip"),
            field("country"),
            field("org"),
            None,
            None,
            None,
        ),
    };
    let ip = non_empty(ip)?;
    // Reject anything that is not a real public address: the card must never
    // show a fake-ip / private address as "the egress IP".
    let parsed: std::net::IpAddr = ip.parse().ok()?;
    let usable = match parsed {
        std::net::IpAddr::V4(v4) => {
            !v4.is_loopback()
                && !v4.is_private()
                && !v4.is_link_local()
                && !v4.is_unspecified()
                && !aether_sys::is_virtual_ipv4(v4)
        }
        std::net::IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unspecified(),
    };
    if !usable {
        return None;
    }
    let org = non_empty(org);
    let ip_type = classify_ip_type(hosting, mobile, org.as_deref()).map(str::to_string);
    let quality = Some(classify_quality(ip_type.as_deref(), is_proxy, None).to_string());
    Some(EgressInfo {
        ip,
        country_code: non_empty(country).map(|c| c.to_ascii_uppercase()),
        org,
        ip_type,
        quality,
        latency_ms: None,
        is_proxy,
    })
}

/// `async`: performs network requests — must not block the main thread.
///
/// Resolves the public IP the internet sees. When a kernel is running the
/// probe goes **through its mixed port**, so the answer is the tunnel's exit;
/// otherwise it goes through the system configuration. Returns `null` when no
/// probe answered (offline, blocked, …) — the caller degrades gracefully.
#[tauri::command]
pub async fn egress_ip_info(
    state: tauri::State<'_, AppState>,
) -> Result<Option<EgressInfo>, String> {
    let kernel = &state.workflow.kernel;
    let proxy = (kernel.active_kernel() != crate::kernel::ActiveKernel::None)
        .then(|| format!("127.0.0.1:{}", kernel.mixed_port()));
    // WinHTTP is blocking and each probe may take its full 4 s budget: run the
    // sequence off the async runtime so a slow / unreachable probe can never
    // stall a runtime worker (the UI keeps polling).
    tauri::async_runtime::spawn_blocking(move || probe_egress(proxy.as_deref()))
        .await
        .map_err(|e| format!("egress probe task failed: {e}"))
}

const EGRESS_PROBE_TIMEOUT_MS: u32 = 2600;
const EGRESS_TOTAL_BUDGET: std::time::Duration = std::time::Duration::from_millis(3000);

/// Race `items` concurrently and return the first valid `Some(EgressInfo)`
/// immediately, or `None` once all fail or `budget` elapses.
fn race_egress_probes<I, F>(
    items: Vec<I>,
    budget: std::time::Duration,
    probe_fn: F,
) -> Option<EgressInfo>
where
    I: Send + 'static,
    F: Fn(I) -> Option<EgressInfo> + Send + Sync + 'static,
{
    use std::sync::mpsc::{self, RecvTimeoutError};
    let total = items.len();
    if total == 0 {
        return None;
    }
    let probe_fn = std::sync::Arc::new(probe_fn);
    let (tx, rx) = mpsc::channel::<Option<EgressInfo>>();
    for item in items {
        let tx = tx.clone();
        let f = std::sync::Arc::clone(&probe_fn);
        std::thread::spawn(move || {
            let _ = tx.send(f(item));
        });
    }
    drop(tx);

    let deadline = std::time::Instant::now() + budget;
    let mut remaining = total;
    while remaining > 0 {
        let wait = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(wait) {
            Ok(Some(info)) => return Some(info),
            Ok(None) => remaining -= 1,
            Err(RecvTimeoutError::Disconnected) | Err(RecvTimeoutError::Timeout) => return None,
        }
    }
    None
}

/// Blocking part of [`egress_ip_info`]: race all probes concurrently and
/// return the first valid public address within [`EGRESS_TOTAL_BUDGET`].
fn probe_egress(proxy: Option<&str>) -> Option<EgressInfo> {
    let proxy_owned = proxy.map(str::to_string);
    let items: Vec<(&'static str, EgressShape)> = EGRESS_PROBES.to_vec();
    race_egress_probes(items, EGRESS_TOTAL_BUDGET, move |(url, shape)| {
        let headers = vec![("Accept".to_string(), "application/json".to_string())];
        let started = std::time::Instant::now();
        let reply = aether_sys::WinHttpGet.get_raw_capped_via(
            url,
            &headers,
            EGRESS_PROBE_TIMEOUT_MS,
            EGRESS_MAX_BODY,
            proxy_owned.as_deref(),
        );
        let elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        let Ok((status, _headers, body)) = reply else {
            return None;
        };
        if status != 200 {
            return None;
        }
        let mut info = parse_egress(shape, &body)?;
        info.latency_ms = Some(elapsed_ms);
        info.quality = Some(
            classify_quality(info.ip_type.as_deref(), info.is_proxy, info.latency_ms).to_string(),
        );
        Some(info)
    })
}

// ---------------------------------------------------------------------------
// Traffic statistics
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn traffic_stats(state: tauri::State<'_, AppState>) -> crate::traffic_stats::TrafficStatsView {
    state.stats.view()
}

#[tauri::command]
pub fn reset_traffic_stats(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.stats.reset()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::ActiveKernel;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "aether-commands-test-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn version_reported_is_compares_numerically() {
        assert!(version_reported_is("v1.19.35", "v1.19.35"));
        assert!(version_reported_is("1.19.35", "v1.19.35"));
        assert!(version_reported_is(" v1.19.35 ", "1.19.35"));
        assert!(!version_reported_is("v1.19.9", "v1.19.35"));
        assert!(!version_reported_is("", "v1.19.35"));
        // Unparseable strings fall back to an exact, case-insensitive match.
        assert!(version_reported_is("Nightly", "nightly"));
        assert!(!version_reported_is("nightly", "v1.19.35"));
    }

    #[test]
    fn collector_action_reconnects_after_successful_rollback() {
        assert_eq!(
            collector_action_after_apply(true, false, true),
            CollectorAction::Attach
        );
        // Rollback succeeded and a kernel is serving again -> re-attach to its
        // new controller endpoint.
        assert_eq!(
            collector_action_after_apply(false, false, true),
            CollectorAction::Attach
        );
        // Rollback succeeded by stopping the kernel (nothing ran before).
        assert_eq!(
            collector_action_after_apply(false, false, false),
            CollectorAction::Stop
        );
        assert_eq!(
            collector_action_after_apply(false, true, false),
            CollectorAction::ConvergeAndStop
        );
    }

    #[test]
    fn remove_profile_stop_decision_does_not_kill_other_running_profile() {
        // B has stale meta.active=true, but A is actually serving: removing B
        // must NOT stop A or touch the system proxy.
        assert!(!should_stop_for_removed_profile(
            "B",
            true,
            Some("A"),
            Some("B"),
            true,
        ));
        // Removing the profile actually serving traffic does stop and converge.
        assert!(should_stop_for_removed_profile(
            "A",
            true,
            Some("A"),
            Some("A"),
            true,
        ));
        // Fallback to km.active_profile when running_target is unknown.
        assert!(should_stop_for_removed_profile(
            "A",
            true,
            None,
            Some("A"),
            false,
        ));
        assert!(!should_stop_for_removed_profile(
            "B",
            true,
            None,
            Some("A"),
            true,
        ));
        // Kernel was not running at all: clean up stale active-flag proxy state
        // only for the active profile.
        assert!(should_stop_for_removed_profile(
            "B", false, None, None, true
        ));
        assert!(!should_stop_for_removed_profile(
            "B", false, None, None, false
        ));
    }

    #[test]
    fn a_tun_kernel_counts_only_when_it_reports_the_new_version() {
        // The helper resolves `cores/<ver>` itself, so a path says nothing:
        // `GET /version` is the only authority for a TUN kernel.
        let installed = Path::new("/data/cores/v1.20.0/mihomo.exe");
        assert!(update_took_effect(
            ActiveKernel::Tun,
            None,
            installed,
            Some("v1.20.0"),
            Some("v1.20.0")
        ));
        assert!(!update_took_effect(
            ActiveKernel::Tun,
            None,
            installed,
            Some("v1.19.35"),
            Some("v1.20.0")
        ));
        // Nothing answering on the controller is never a success.
        assert!(!update_took_effect(
            ActiveKernel::Tun,
            None,
            installed,
            None,
            Some("v1.20.0")
        ));
        assert!(!update_took_effect(
            ActiveKernel::None,
            None,
            installed,
            Some("v1.20.0"),
            Some("v1.20.0")
        ));
    }

    #[test]
    fn a_sidecar_must_have_been_spawned_from_the_expected_binary() {
        let installed = Path::new("/data/cores/v1.20.0/mihomo.exe");
        let old = Path::new("/data/cores/v1.19.35/mihomo.exe");
        assert!(update_took_effect(
            ActiveKernel::Sidecar,
            Some(installed),
            installed,
            Some("1.20.0"),
            Some("v1.20.0")
        ));
        // Right version string, wrong process: the old binary is still serving.
        assert!(!update_took_effect(
            ActiveKernel::Sidecar,
            Some(old),
            installed,
            Some("1.20.0"),
            Some("v1.20.0")
        ));
        assert!(!update_took_effect(
            ActiveKernel::Sidecar,
            None,
            installed,
            Some("1.20.0"),
            Some("v1.20.0")
        ));
    }

    #[test]
    fn removing_the_new_kernel_takes_it_out_of_the_selection_range() {
        let dir = TempDir::new("remove-ok");
        let root = dir.path();
        let old_dir = root.join("cores").join("v1.19.35");
        let new_dir = root.join("cores").join("v1.20.0");
        std::fs::create_dir_all(&old_dir).expect("old dir");
        std::fs::create_dir_all(&new_dir).expect("new dir");
        std::fs::write(old_dir.join("mihomo.exe"), b"old").expect("old exe");
        let installed = new_dir.join("mihomo.exe");
        std::fs::write(&installed, b"new").expect("new exe");
        std::fs::write(new_dir.join("manifest.json"), b"{}").expect("manifest");
        assert_eq!(
            crate::paths::find_kernel(root).as_deref(),
            Some(installed.as_path()),
            "the new version is what both scanners would pick before the rollback"
        );

        remove_installed_kernel(root, &installed).expect("remove");

        assert!(!installed.exists());
        assert!(!new_dir.exists(), "the emptied version directory is cleaned up");
        assert_eq!(
            crate::paths::find_kernel(root),
            Some(old_dir.join("mihomo.exe")),
            "the previous version is the highest one left"
        );
    }

    #[test]
    fn a_new_kernel_that_cannot_be_deleted_is_quarantined_out_of_selection() {
        let dir = TempDir::new("remove-locked-quarantine");
        let root = dir.path();
        // Put a non-empty subdirectory named mihomo.exe in place of the binary:
        // remove_file cannot delete a non-empty directory, mimicking a binary
        // that is still locked on disk. It must still leave cores/<ver>/mihomo.exe
        // so the NEXT launch's find_kernel (and the helper's find_kernel) never
        // picks the failed version again.
        let old_dir = root.join("cores").join("v1.19.35");
        std::fs::create_dir_all(&old_dir).expect("old dir");
        std::fs::write(old_dir.join("mihomo.exe"), b"old").expect("old exe");
        let installed = root.join("cores").join("v1.20.0").join("mihomo.exe");
        std::fs::create_dir_all(installed.join("locked-child")).expect("locked dir");
        std::fs::write(installed.join("locked-child").join("keep"), b"x").unwrap();
        assert_eq!(
            crate::paths::find_kernel(root),
            Some(old_dir.join("mihomo.exe"))
        );

        remove_installed_kernel(root, &installed).expect("quarantined out of cores/");
        assert_ne!(
            crate::paths::find_kernel(root).as_deref(),
            Some(installed.as_path()),
            "failed version must never be selected on the next launch"
        );
        assert_eq!(
            crate::paths::find_kernel(root),
            Some(old_dir.join("mihomo.exe")),
            "previous version is selected again for the next launch"
        );
    }

    #[test]
    fn a_still_selectable_kernel_file_fails_removal_explicitly() {
        let dir = TempDir::new("remove-unremovable");
        let root = dir.path();
        let installed = root.join("cores").join("v1.20.0").join("mihomo.exe");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::write(&installed, b"mz").unwrap();
        assert_eq!(
            crate::paths::find_kernel(root).as_deref(),
            Some(installed.as_path())
        );
        // Even when the binary is still present on disk, the shared quarantine
        // marker immediately takes it out of find_kernel selection.
        std::fs::write(
            installed
                .parent()
                .unwrap()
                .join(crate::paths::KERNEL_QUARANTINE_MARKER),
            b"failed",
        )
        .unwrap();
        assert_eq!(crate::paths::find_kernel(root), None);
    }

    #[test]
    fn app_update_exit_is_only_scheduled_once_and_only_while_applying() {
        assert!(should_schedule_app_update_exit("applying", false));
        assert!(!should_schedule_app_update_exit("applying", true));
        // Corrupt cached package / non-applying statuses must never exit.
        assert!(!should_schedule_app_update_exit("available", false));
        assert!(!should_schedule_app_update_exit("error", false));
        assert!(!should_schedule_app_update_exit("idle", false));
        assert!(!should_schedule_app_update_exit("downloading", false));
    }

    #[test]
    fn egress_replies_are_parsed_and_private_answers_rejected() {
        let api = br#"{"status":"success","countryCode":"tw","isp":"HiNet","org":"Chunghwa Telecom","query":"61.228.108.95"}"#;
        let info = parse_egress(EgressShape::IpApi, api).expect("ip-api reply");
        assert_eq!(info.ip, "61.228.108.95");
        assert_eq!(info.country_code.as_deref(), Some("TW"));
        assert_eq!(info.org.as_deref(), Some("Chunghwa Telecom"));

        let sb = br#"{"ip":"8.8.8.8","country_code":"US","organization":"Google LLC"}"#;
        let info = parse_egress(EgressShape::IpSb, sb).expect("ip.sb reply");
        assert_eq!(info.ip, "8.8.8.8");
        assert_eq!(info.country_code.as_deref(), Some("US"));
        assert_eq!(info.org.as_deref(), Some("Google LLC"));

        let ipinfo = br#"{"ip":"1.1.1.1","country":"AU","org":"Cloudflare"}"#;
        let info = parse_egress(EgressShape::IpInfo, ipinfo).expect("ipinfo reply");
        assert_eq!(info.ip, "1.1.1.1");
        assert_eq!(info.org.as_deref(), Some("Cloudflare"));

        // Rate limited / failed probes and non-public answers are not results.
        assert!(parse_egress(EgressShape::IpApi, br#"{"status":"fail","message":"private range"}"#).is_none());
        assert!(parse_egress(EgressShape::IpApi, br#"{"status":"success","query":"192.168.1.2"}"#).is_none());
        assert!(parse_egress(EgressShape::IpSb, br#"{"ip":"198.18.0.1"}"#).is_none());
        assert!(parse_egress(EgressShape::IpInfo, br#"{"ip":"127.0.0.1"}"#).is_none());
        assert!(parse_egress(EgressShape::IpInfo, b"<html>nope</html>").is_none());
        assert!(parse_egress(EgressShape::IpInfo, br#"{"ip":""}"#).is_none());
    }

    #[test]
    fn egress_ip_type_and_quality_classification() {
        let res = br#"{"status":"success","countryCode":"HK","org":"PCCW IMS Limited","hosting":false,"mobile":false,"proxy":false,"query":"58.152.106.194"}"#;
        let info = parse_egress(EgressShape::IpApi, res).expect("residential");
        assert_eq!(info.ip_type.as_deref(), Some("residential"));
        assert_eq!(info.quality.as_deref(), Some("excellent"));
        assert_eq!(info.is_proxy, Some(false));

        let dc = br#"{"status":"success","countryCode":"SG","org":"Amazon Web Services","hosting":true,"mobile":false,"proxy":false,"query":"13.212.1.2"}"#;
        let info = parse_egress(EgressShape::IpApi, dc).expect("datacenter");
        assert_eq!(info.ip_type.as_deref(), Some("datacenter"));
        assert_eq!(info.quality.as_deref(), Some("good"));
        assert_eq!(classify_quality(Some("datacenter"), Some(false), Some(150)), "excellent");
        assert_eq!(classify_quality(Some("datacenter"), Some(false), Some(700)), "fair");
        assert_eq!(classify_quality(Some("datacenter"), Some(false), Some(1200)), "poor");

        let mob = br#"{"status":"success","countryCode":"JP","org":"NTT Docomo","hosting":false,"mobile":true,"proxy":false,"query":"126.10.20.30"}"#;
        let info = parse_egress(EgressShape::IpApi, mob).expect("mobile");
        assert_eq!(info.ip_type.as_deref(), Some("mobile"));
        assert_eq!(info.quality.as_deref(), Some("excellent"));

        let prx = br#"{"status":"success","countryCode":"US","org":"Choopa LLC","hosting":true,"mobile":false,"proxy":true,"query":"45.76.1.2"}"#;
        let info = parse_egress(EgressShape::IpApi, prx).expect("proxy");
        assert_eq!(info.quality.as_deref(), Some("fair"));
        assert_eq!(classify_quality(Some("datacenter"), Some(true), Some(800)), "poor");

        // Fallback keyword classification when hosting/mobile flags are absent (ip.sb / ipinfo).
        assert_eq!(classify_ip_type(None, None, Some("Cloudflare")), Some("datacenter"));
        assert_eq!(classify_ip_type(None, None, Some("Chunghwa Telecom")), Some("residential"));
        assert_eq!(classify_ip_type(None, None, Some("Unknown Org")), None);
    }

    fn fake_egress(ip: &str) -> EgressInfo {
        EgressInfo {
            ip: ip.to_string(),
            country_code: Some("SG".to_string()),
            org: None,
            ip_type: None,
            quality: None,
            latency_ms: Some(20),
            is_proxy: None,
        }
    }

    #[test]
    fn race_egress_probes_returns_fastest_valid_winner() {
        let started = std::time::Instant::now();
        let res = race_egress_probes(
            vec![0u8, 1, 2],
            std::time::Duration::from_millis(2000),
            |idx| match idx {
                0 => {
                    std::thread::sleep(std::time::Duration::from_millis(5000));
                    Some(fake_egress("1.1.1.1"))
                }
                1 => None,
                _ => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    Some(fake_egress("8.8.8.8"))
                }
            },
        )
        .expect("winner");
        assert_eq!(res.ip, "8.8.8.8");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "expected fast winner, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn race_egress_probes_returns_none_immediately_when_all_fail() {
        let started = std::time::Instant::now();
        let res = race_egress_probes(
            vec![0u8, 1, 2],
            std::time::Duration::from_millis(3000),
            |_| None,
        );
        assert!(res.is_none());
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "expected immediate None, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn race_egress_probes_honors_total_budget_when_all_stall() {
        let started = std::time::Instant::now();
        let res = race_egress_probes(
            vec![0u8, 1, 2],
            std::time::Duration::from_millis(150),
            |_| {
                std::thread::sleep(std::time::Duration::from_millis(2000));
                Some(fake_egress("8.8.4.4"))
            },
        );
        assert!(res.is_none());
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "expected bounded wait, took {:?}",
            started.elapsed()
        );
    }

    struct ClosureTransport<F>(F);

    impl<F> aether_core::controller::HttpTransport for ClosureTransport<F>
    where
        F: Fn(
                &aether_core::controller::HttpRequest,
            ) -> aether_core::CoreResult<aether_core::controller::HttpResponse>
            + Send
            + Sync,
    {
        fn request(
            &self,
            req: &aether_core::controller::HttpRequest,
        ) -> aether_core::CoreResult<aether_core::controller::HttpResponse> {
            (self.0)(req)
        }
    }

    fn mock_controller_client<F>(f: F) -> aether_core::controller::ControllerClient
    where
        F: Fn(
                &aether_core::controller::HttpRequest,
            ) -> aether_core::CoreResult<aether_core::controller::HttpResponse>
            + Send
            + Sync
            + 'static,
    {
        aether_core::controller::ControllerClient::with_transport(
            Box::new(ClosureTransport(f)),
            "test-secret",
        )
    }

    fn http_json(status: u16, body: &str) -> aether_core::controller::HttpResponse {
        aether_core::controller::HttpResponse {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    fn uninit_http_entry(name: &str, updated_at: serde_json::Value) -> (String, serde_json::Value) {
        (
            name.to_string(),
            serde_json::json!({
                "name": name,
                "type": "Rule",
                "vehicleType": "HTTP",
                "ruleCount": 0,
                "updatedAt": updated_at,
            }),
        )
    }

    fn providers_map(
        entries: Vec<(String, serde_json::Value)>,
    ) -> std::collections::BTreeMap<String, serde_json::Value> {
        entries.into_iter().collect()
    }

    #[test]
    fn uninitialized_http_rule_providers_counts_only_zero_time_unloaded_http() {
        let map = providers_map(vec![
            uninit_http_entry("rp-zero", serde_json::json!("0001-01-01T00:00:00Z")),
            uninit_http_entry("rp-empty", serde_json::json!("")),
            uninit_http_entry("rp-blank", serde_json::json!("   ")),
            uninit_http_entry("rp-null", serde_json::Value::Null),
            (
                "rp-lower-http".to_string(),
                serde_json::json!({ "type": "Rule", "vehicleType": "http", "ruleCount": 0 }),
            ),
        ]);
        assert_eq!(count_uninitialized_http_rule_providers(&map), 5);
    }

    #[test]
    fn uninitialized_http_rule_providers_no_false_positives() {
        let map = providers_map(vec![
            // Legitimately loaded empty rule set: non-zero updatedAt.
            (
                "loaded-empty".into(),
                serde_json::json!({ "type": "Rule", "vehicleType": "HTTP", "ruleCount": 0, "updatedAt": "2026-12-25T10:00:00Z" }),
            ),
            // Cached provider with rules loaded from local cache.
            (
                "cached".into(),
                serde_json::json!({ "type": "Rule", "vehicleType": "HTTP", "ruleCount": 128, "updatedAt": "2026-12-20T09:30:00Z" }),
            ),
            // Fallback payload present in memory.
            (
                "fallback".into(),
                serde_json::json!({ "type": "Rule", "vehicleType": "HTTP", "ruleCount": 3, "updatedAt": "0001-01-01T00:00:00Z" }),
            ),
            // Non-HTTP rule providers.
            (
                "file-rp".into(),
                serde_json::json!({ "type": "Rule", "vehicleType": "File", "ruleCount": 0, "updatedAt": "0001-01-01T00:00:00Z" }),
            ),
            (
                "inline-rp".into(),
                serde_json::json!({ "type": "Rule", "vehicleType": "Inline", "ruleCount": 0, "updatedAt": "0001-01-01T00:00:00Z" }),
            ),
            (
                "unknown-vehicle".into(),
                serde_json::json!({ "type": "Rule", "ruleCount": 0, "updatedAt": "0001-01-01T00:00:00Z" }),
            ),
            (
                "conflicting-vehicle".into(),
                serde_json::json!({ "type": "http", "vehicleType": "File", "ruleCount": 0, "updatedAt": "0001-01-01T00:00:00Z" }),
            ),
            // Malformed ruleCount / updatedAt types are never guessed.
            (
                "bad-rule-count".into(),
                serde_json::json!({ "vehicleType": "HTTP", "ruleCount": "0", "updatedAt": "" }),
            ),
            (
                "bad-updated-at".into(),
                serde_json::json!({ "vehicleType": "HTTP", "ruleCount": 0, "updatedAt": 0 }),
            ),
            ("string-entry".into(), serde_json::json!("not-an-object")),
            ("null-entry".into(), serde_json::Value::Null),
        ]);
        assert_eq!(count_uninitialized_http_rule_providers(&map), 0);
        assert_eq!(
            count_uninitialized_http_rule_providers(&std::collections::BTreeMap::new()),
            0
        );
    }

    #[test]
    fn rule_provider_probe_skips_non_rule_mode_and_extra_requests() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let uninit_body = r#"{"providers":{"a":{"type":"Rule","vehicleType":"HTTP","ruleCount":0,"updatedAt":"0001-01-01T00:00:00Z"}}}"#;

        for mode in ["global", "direct", "Global", "DIRECT"] {
            let calls = std::sync::Arc::new(AtomicUsize::new(0));
            let calls_inner = std::sync::Arc::clone(&calls);
            let body = format!(r#"{{"mode":"{mode}"}}"#);
            let client = mock_controller_client(move |req| {
                calls_inner.fetch_add(1, Ordering::SeqCst);
                match req.path.as_str() {
                    "/configs" => Ok(http_json(200, &body)),
                    other => panic!("unexpected extra request: {other}"),
                }
            });
            assert_eq!(probe_rule_provider_warning(&client), None);
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "only /configs for mode {mode}"
            );
        }

        // Missing mode or incompatible /configs payload: no extra request, no warning.
        for bad_cfg in ["{}", "[]", "{\"mode\":null}", "{\"mode\":123}"] {
            let body = bad_cfg.to_string();
            let client = mock_controller_client(move |req| match req.path.as_str() {
                "/configs" => Ok(http_json(200, &body)),
                other => panic!("unexpected extra request: {other}"),
            });
            assert_eq!(probe_rule_provider_warning(&client), None);
        }

        // Rule mode + uninitialized provider: warns and recovers without sticky state.
        let uninit_client = mock_controller_client(move |req| match req.path.as_str() {
            "/configs" => Ok(http_json(200, r#"{"mode":"Rule"}"#)),
            "/providers/rules" => Ok(http_json(200, uninit_body)),
            other => panic!("unexpected path {other}"),
        });
        let msg = probe_rule_provider_warning(&uninit_client).expect("warning in rule mode");
        assert!(msg.contains('1'));

        let recovered_client = mock_controller_client(move |req| match req.path.as_str() {
            "/configs" => Ok(http_json(200, r#"{"mode":"rule"}"#)),
            "/providers/rules" => Ok(http_json(
                200,
                r#"{"providers":{"a":{"type":"Rule","vehicleType":"HTTP","ruleCount":0,"updatedAt":"2026-12-25T12:00:00Z"}}}"#,
            )),
            other => panic!("unexpected path {other}"),
        });
        assert_eq!(probe_rule_provider_warning(&recovered_client), None);

        // Empty subscription (`{}` or null/absent provider entries): no warning.
        for empty_body in [r#"{"providers":{}}"#, "{}"] {
            let body = empty_body.to_string();
            let client = mock_controller_client(move |req| match req.path.as_str() {
                "/configs" => Ok(http_json(200, r#"{"mode":"rule"}"#)),
                "/providers/rules" => Ok(http_json(200, &body)),
                other => panic!("unexpected path {other}"),
            });
            assert_eq!(probe_rule_provider_warning(&client), None);
        }
    }

    #[test]
    fn rule_provider_probe_treats_incompatible_endpoint_and_errors_as_none() {
        let scenarios: Vec<(u16, String, u16, String)> = vec![
            // configs status/body, providers status/body
            (
                500,
                "server boom token=abc".into(),
                200,
                r#"{"providers":{}}"#.into(),
            ),
            (
                200,
                "not-json https://leak.invalid".into(),
                200,
                r#"{"providers":{}}"#.into(),
            ),
            (
                200,
                r#"{"mode":"rule"}"#.into(),
                404,
                "404 not found https://secret.invalid/a".into(),
            ),
            (
                200,
                r#"{"mode":"rule"}"#.into(),
                502,
                "bad gateway token=xyz".into(),
            ),
            (
                200,
                r#"{"mode":"rule"}"#.into(),
                200,
                "<html>bad gateway</html>".into(),
            ),
            (
                200,
                r#"{"mode":"rule"}"#.into(),
                200,
                r#"{"providers":null}"#.into(),
            ),
            (
                200,
                r#"{"mode":"rule"}"#.into(),
                200,
                r#"{"providers":[]}"#.into(),
            ),
        ];
        for (cs, cb, ps, pb) in scenarios {
            let client = mock_controller_client(move |req| match req.path.as_str() {
                "/configs" => Ok(http_json(cs, &cb)),
                "/providers/rules" => Ok(http_json(ps, &pb)),
                _ => Ok(http_json(500, "unexpected")),
            });
            assert_eq!(
                probe_rule_provider_warning(&client),
                None,
                "scenario status {cs}/{ps}"
            );
        }

        // Transport-level failure (connection refused / timeout): never returns Err or raw error.
        let io_client = mock_controller_client(|_req| {
            Err(aether_core::error::CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "connect timeout to https://sensitive-host.invalid/rules?key=secret123",
            )))
        });
        assert_eq!(probe_rule_provider_warning(&io_client), None);
    }

    #[test]
    fn rule_provider_gate_skips_startup_transition_and_shutdown() {
        use aether_core::state::KernelState;
        assert!(rule_provider_probe_allowed(false, false, false, false, KernelState::Running));

        // Every non-running lifecycle state (starting, verifying, reloading,
        // rolling back, stopped, failed) is skipped.
        for ks in [
            KernelState::Stopped,
            KernelState::Starting,
            KernelState::Verifying,
            KernelState::Reloading,
            KernelState::RollingBack,
            KernelState::Failed,
        ] {
            assert!(
                !rule_provider_probe_allowed(false, false, false, false, ks),
                "kernel state {ks:?} must be skipped"
            );
        }
        assert!(!rule_provider_probe_allowed(true, false, false, false, KernelState::Running));
        assert!(!rule_provider_probe_allowed(false, true, false, false, KernelState::Running));
        assert!(!rule_provider_probe_allowed(false, false, true, false, KernelState::Running));
        assert!(!rule_provider_probe_allowed(false, false, false, true, KernelState::Running));
    }

    #[test]
    fn rule_provider_loopback_http_client_warns_then_clears_after_recovery() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        let recovered = Arc::new(AtomicBool::new(false));
        let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();

        let recovered_srv = Arc::clone(&recovered);
        let paths_srv = Arc::clone(&seen_paths);
        let handle = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                    continue;
                }
                let path = request_line.split_whitespace().nth(1).unwrap_or("").to_string();
                paths_srv.lock().unwrap().push(path.clone());
                // Drain headers so the request is fully read.
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let body = match path.as_str() {
                    "/configs" => r#"{"mode":"rule"}"#.to_string(),
                    "/providers/rules" if recovered_srv.load(Ordering::SeqCst) => {
                        r#"{"providers":{"rp1":{"type":"Rule","vehicleType":"HTTP","ruleCount":0,"updatedAt":"2026-12-25T12:00:00Z"},"rp2":{"type":"Rule","vehicleType":"File","ruleCount":0,"updatedAt":"0001-01-01T00:00:00Z"}}}"#
                            .to_string()
                    }
                    "/providers/rules" => {
                        r#"{"providers":{"rp1":{"type":"Rule","vehicleType":"HTTP","ruleCount":0,"updatedAt":"0001-01-01T00:00:00Z"},"rp2":{"type":"Rule","vehicleType":"File","ruleCount":0,"updatedAt":"0001-01-01T00:00:00Z"},"rp3":{"type":"Rule","vehicleType":"HTTP","ruleCount":0,"updatedAt":""}}}"#
                            .to_string()
                    }
                    _ => r#"{}"#.to_string(),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let client = aether_core::controller::ControllerClient::new(
            port,
            "loopback-test-secret",
            std::time::Duration::from_secs(5),
        )
        .unwrap();

        let msg = probe_rule_provider_warning(&client).expect("warns over loopback HTTP");
        assert!(msg.contains('2'));
        assert!(!msg.contains("rp1") && !msg.contains("rp3"));

        recovered.store(true, Ordering::SeqCst);
        assert_eq!(probe_rule_provider_warning(&client), None);

        handle.join().unwrap();
        let paths = seen_paths.lock().unwrap();
        assert_eq!(paths.as_slice(), ["/configs", "/providers/rules", "/configs", "/providers/rules"]);
    }

    #[test]
    fn rule_provider_warning_has_count_impact_recovery_and_no_sensitive_leak() {
        let map = providers_map(vec![
            (
                "敏感名称-secret-provider-xyz".into(),
                serde_json::json!({
                    "name": "敏感名称-secret-provider-xyz",
                    "url": "https://user:pass@secret-host.invalid/rules?token=topsecret999",
                    "type": "Rule",
                    "vehicleType": "HTTP",
                    "ruleCount": 0,
                    "updatedAt": "0001-01-01T00:00:00Z"
                }),
            ),
            (
                "second-provider-name".into(),
                serde_json::json!({
                    "type": "Rule",
                    "vehicleType": "HTTP",
                    "ruleCount": 0,
                    "updatedAt": ""
                }),
            ),
        ]);
        let msg = uninitialized_rule_provider_message(&map).expect("non-empty warning");
        assert!(msg.contains('2'), "contains count: {msg}");
        assert!(msg.contains("规则集"));
        assert!(msg.contains("分流"));
        assert!(msg.contains("自动重试"));
        assert!(!msg.contains("更新订阅"));
        let lower = msg.to_ascii_lowercase();
        for forbidden in [
            "http",
            "token",
            "secret",
            "topsecret",
            "pass",
            "xyz",
            "second-provider",
        ] {
            assert!(!lower.contains(forbidden), "leaked {forbidden:?} in {msg}");
        }
        assert!(!msg.contains("敏感名称"));
    }

    #[test]
    fn rule_provider_retry_batch_rotates_fairly_without_starvation() {
        let names: Vec<String> = (1..=10).map(|i| format!("rp-{i}")).collect();
        let (b1, next) = select_retry_batch(&names, 0, 4);
        assert_eq!(b1, vec!["rp-1", "rp-2", "rp-3", "rp-4"]);
        assert_eq!(next, 4);
        let (b2, next) = select_retry_batch(&names, next, 4);
        assert_eq!(b2, vec!["rp-5", "rp-6", "rp-7", "rp-8"]);
        assert_eq!(next, 8);
        let (b3, next) = select_retry_batch(&names, next, 4);
        assert_eq!(b3, vec!["rp-9", "rp-10", "rp-1", "rp-2"]);
        assert_eq!(next, 2);

        let (empty, next_empty) = select_retry_batch(&[], 5, 4);
        assert!(empty.is_empty());
        assert_eq!(next_empty, 0);
    }

    #[test]
    fn ad_block_only_rule_providers_do_not_trigger_banner_while_core_providers_do() {
        let ad_only = providers_map(vec![
            (
                "adrules".into(),
                serde_json::json!({
                    "type": "Rule",
                    "vehicleType": "HTTP",
                    "ruleCount": 0,
                    "updatedAt": "0001-01-01T00:00:00Z"
                }),
            ),
            (
                "BanAD".into(),
                serde_json::json!({
                    "type": "Rule",
                    "vehicleType": "HTTP",
                    "ruleCount": 0,
                    "updatedAt": ""
                }),
            ),
            (
                "yn-ads".into(),
                serde_json::json!({
                    "type": "Rule",
                    "vehicleType": "HTTP",
                    "ruleCount": 0,
                    "updatedAt": "0001-01-01T00:00:00Z"
                }),
            ),
        ]);
        assert_eq!(count_uninitialized_http_rule_providers(&ad_only), 3);
        assert_eq!(uninitialized_rule_provider_message(&ad_only), None);

        let mixed = providers_map(vec![
            (
                "adrules".into(),
                serde_json::json!({
                    "type": "Rule",
                    "vehicleType": "HTTP",
                    "ruleCount": 0,
                    "updatedAt": "0001-01-01T00:00:00Z"
                }),
            ),
            (
                "non-cn".into(),
                serde_json::json!({
                    "type": "Rule",
                    "vehicleType": "HTTP",
                    "ruleCount": 0,
                    "updatedAt": "0001-01-01T00:00:00Z"
                }),
            ),
        ]);
        let msg = uninitialized_rule_provider_message(&mixed).expect("core provider warns");
        assert!(msg.contains("1 个"), "expected only core count 1, got: {msg}");
        assert!(!msg.contains("2 个"), "must not count adrules: {msg}");
        assert!(!msg.contains("adrules") && !msg.contains("non-cn"), "must not leak names: {msg}");
    }

    #[test]
    fn autostart_target_mode_avoids_uac_when_tun_helper_not_ready() {
        use aether_core::state::ProxyMode;

        assert_eq!(autostart_target_mode(ProxyMode::Direct, false), ProxyMode::Direct);
        assert_eq!(autostart_target_mode(ProxyMode::Direct, true), ProxyMode::Direct);
        assert_eq!(autostart_target_mode(ProxyMode::SystemProxy, false), ProxyMode::SystemProxy);
        assert_eq!(autostart_target_mode(ProxyMode::SystemProxy, true), ProxyMode::SystemProxy);
        assert_eq!(autostart_target_mode(ProxyMode::Tun, false), ProxyMode::Direct);
        assert_eq!(autostart_target_mode(ProxyMode::Tun, true), ProxyMode::Tun);
        assert_eq!(autostart_target_mode(ProxyMode::Both, false), ProxyMode::SystemProxy);
        assert_eq!(autostart_target_mode(ProxyMode::Both, true), ProxyMode::Both);
    }
}
