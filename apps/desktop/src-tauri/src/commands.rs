//! Tauri IPC commands (M1.2/M1.3 backend surface).
//!
//! Every command is synchronous (`#[tauri::command]` blocking on the IPC thread)
//! except where noted. Heavy work (fetch, kernel gates) is expected to be called
//! from the UI via `invoke` which Tauri runs on a worker thread pool by default.

use aether_core::profile::manager::ProfileMeta;
use aether_core::profile::local_import::LocalSourceLink;
use aether_core::redact;
use aether_core::state::CoreStatus;
#[cfg(windows)]
use aether_sys::autostart;
use serde::Serialize;
use tauri::Manager;

use crate::workflow::{LocalImportReport, UpdateReport, VpnScanReport};
use crate::AppState;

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
    CoreStatus::from_machines(&kernel, &mode)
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
pub fn list_profiles(state: tauri::State<'_, AppState>) -> Result<Vec<ProfileSummary>, String> {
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
            meta,
            versions,
            active_version,
            last_good,
            local_source,
        });
    }
    Ok(out)
}

#[tauri::command]
pub fn save_profile(
    state: tauri::State<'_, AppState>,
    id: String,
    name: String,
    url: Option<String>,
    user_agent: Option<String>,
) -> Result<(), String> {
    let mut meta = ProfileMeta::new(id, name);
    meta.url = url;
    meta.user_agent = user_agent;
    state.workflow.save_profile_meta(meta)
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
        let _op = state.begin_mode_op();
        let was_active = state
            .workflow
            .profiles
            .get(&id)
            .ok()
            .flatten()
            .map(|p| p.active)
            .unwrap_or(false);
        let result = state.workflow.remove_profile(&id);
        if was_active {
            // The active profile is gone: the kernel must not keep serving a
            // deleted profile with the system proxy still pointing at it. The
            // lock is already held, so the locked cleanup is used directly
            // (re-entering the lock here would deadlock).
            if let Err(e) =
                crate::modes::stop_kernel_and_converge_locked(&state, "active profile removed")
            {
                eprintln!("remove_profile cleanup: {e}");
                return Err(format!("订阅已删除，但停止内核 / 还原系统代理失败：{e}"));
            }
        }
        result
    })
    .await
    .map_err(|e| format!("删除订阅任务失败：{e}"))?
}

#[tauri::command]
pub fn switch_profile(state: tauri::State<'_, AppState>, id: String) -> UpdateReport {
    let report = state.workflow.switch_profile(&id);
    attach_obs_after(&state, &report);
    report
}

#[tauri::command]
pub fn import_pasted(
    state: tauri::State<'_, AppState>,
    id: String,
    name: String,
    content: String,
) -> UpdateReport {
    let report = state.workflow.import_pasted(&id, &name, &content, None);
    attach_obs_after(&state, &report);
    report
}

#[tauri::command]
pub fn refresh_profile(state: tauri::State<'_, AppState>, id: String) -> UpdateReport {
    let getter = aether_sys::SysHttpGetter;
    let report = state.workflow.refresh_profile(&id, &getter, None);
    attach_obs_after(&state, &report);
    report
}

#[tauri::command]
pub fn refresh_profile_metadata(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<bool, String> {
    let getter = aether_sys::SysHttpGetter;
    state.workflow.refresh_profile_metadata(&id, &getter)
}

#[tauri::command]
pub fn scan_vpn_profiles(state: tauri::State<'_, AppState>) -> VpnScanReport {
    state.workflow.scan_vpn_profiles()
}

/// Re-read the local file linked to `id`; changed content becomes a pending
/// version (still not applied).
#[tauri::command]
pub fn sync_local_file(state: tauri::State<'_, AppState>, id: String) -> LocalImportReport {
    state.workflow.sync_local_file(&id)
}

/// Move a locally discovered profile into the user's own subscription list
/// (`我的订阅`) without restarting or switching the active kernel.
#[tauri::command]
pub fn adopt_local_profile(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    state.workflow.adopt_local_profile(&id)
}

/// After an apply attempt: on success (re)attach the traffic/log collectors; on
/// a **failed rollback** run the unified cleanup (restore system proxy,
/// converge mode to Direct) so the user is not left offline.
///
/// The cleanup is the "unless busy" variant: these commands run on the WebView's
/// main thread and must never sit behind a pending UAC prompt.
fn attach_obs_after(state: &AppState, report: &UpdateReport) {
    if report.outcome.ok {
        if let Some((port, secret)) = state.workflow.kernel.controller_info() {
            state
                .collectors
                .attach(port, secret, std::sync::Arc::clone(&state.obs));
        }
        return;
    }
    if report.outcome.rollback_failed {
        match crate::modes::stop_kernel_and_converge_unless_busy(
            state,
            "rollback failed",
            std::time::Duration::from_millis(200),
        ) {
            Ok(note) => eprintln!("apply failed and rollback failed: {note}"),
            Err(e) => eprintln!("apply failed, rollback failed, and cleanup failed: {e}"),
        }
    }
}

#[tauri::command]
pub fn read_override(state: tauri::State<'_, AppState>, id: String) -> Result<Option<String>, String> {
    state.workflow.profiles.read_override(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_override(
    state: tauri::State<'_, AppState>,
    id: String,
    text: Option<String>,
) -> UpdateReport {
    let report = state.workflow.save_override(&id, text.as_deref());
    attach_obs_after(&state, &report);
    report
}

#[tauri::command]
pub fn reapply_profile(state: tauri::State<'_, AppState>, id: String) -> UpdateReport {
    let report = state.workflow.reapply_override(&id);
    attach_obs_after(&state, &report);
    report
}

// ---------------------------------------------------------------------------
// Kernel
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn kernel_start(state: tauri::State<'_, AppState>, id: String) -> UpdateReport {
    let report = state.workflow.reapply_override(&id);
    attach_obs_after(&state, &report);
    report
}

#[tauri::command]
pub fn kernel_running(state: tauri::State<'_, AppState>) -> bool {
    // Either the sidecar or the helper-owned TUN kernel counts as running.
    state.workflow.kernel.active_kernel() != crate::kernel::ActiveKernel::None
}

#[tauri::command]
pub fn list_proxies(
    state: tauri::State<'_, AppState>,
) -> Result<std::collections::BTreeMap<String, serde_json::Value>, String> {
    state.workflow.kernel.list_proxies()
}

#[tauri::command]
pub async fn preview_proxies(app: tauri::AppHandle, id: String) -> Result<crate::proxy_preview::ProxyPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::proxy_preview::load(&app.state::<AppState>().workflow, &id)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn select_proxy(
    state: tauri::State<'_, AppState>,
    group: String,
    name: String,
) -> Result<(), String> {
    state.workflow.kernel.select_proxy(&group, &name)
}

/// `async` on purpose: Tauri runs non-async commands on the main thread, and a
/// delay probe blocks for up to `timeout_ms` while mihomo measures (plus the
/// transport margin). As an async command it runs on the runtime's worker
/// pool, so the window stays responsive while a probe is in flight.
#[tauri::command]
pub async fn proxy_delay(
    state: tauri::State<'_, AppState>,
    name: String,
    url: String,
    timeout_ms: Option<u32>,
) -> Result<u64, String> {
    state
        .workflow
        .kernel
        .proxy_delay(&name, &url, timeout_ms.unwrap_or(5000))
}

/// See [`proxy_delay`] — same blocking profile, same reason to be async.
#[tauri::command]
pub async fn group_delay(
    state: tauri::State<'_, AppState>,
    group: String,
    url: String,
    timeout_ms: Option<u32>,
) -> Result<std::collections::BTreeMap<String, u64>, String> {
    state
        .workflow
        .kernel
        .group_delay(&group, &url, timeout_ms.unwrap_or(5000))
}

#[tauri::command]
pub fn connections(state: tauri::State<'_, AppState>) -> Result<serde_json::Value, String> {
    state.workflow.kernel.connections()
}

#[tauri::command]
pub async fn system_connections() -> Result<Vec<aether_sys::SystemConnection>, String> {
    tauri::async_runtime::spawn_blocking(aether_sys::system_connections)
        .await
        .map_err(|error| error.to_string())?
}

/// Recent traffic samples from the background `/traffic` collector.
#[tauri::command]
pub fn traffic_recent(state: tauri::State<'_, AppState>, limit: Option<usize>) -> Vec<crate::obs::TrafficPoint> {
    crate::obs::traffic_snapshot(&state.obs, limit.unwrap_or(60))
}

/// Recent kernel log lines from the background `/logs` collector.
#[tauri::command]
pub fn logs_recent(state: tauri::State<'_, AppState>, limit: Option<usize>) -> Vec<crate::obs::LogLine> {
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
pub fn kernel_health_check(state: tauri::State<'_, AppState>) -> Option<String> {
    if crate::modes::kernel_health_problem(&state) {
        Some("内核似乎已异常退出，正在自动恢复系统代理…".to_string())
    } else {
        None
    }
}

#[tauri::command]
pub fn close_connections(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.workflow.kernel.close_connections()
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
        let _op = state.begin_mode_op();
        state.workflow.kernel.patch_mode(&mode)
    })
    .await
    .map_err(|e| format!("切换规则模式任务失败：{e}"))?
}

#[tauri::command]
pub async fn get_rule_mode(state: tauri::State<'_, AppState>) -> Result<String, String> {
    state.workflow.kernel.rule_mode()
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
pub async fn set_mode(app: tauri::AppHandle, mode: String) -> ModeResult {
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
        crate::modes::switch_mode(&state, target)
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
        crate::modes::stop_kernel_and_converge(&state, "user stopped the kernel").map(|_| ())
    })
    .await
    .map_err(|e| format!("停止内核任务失败：{e}"))?
}

#[tauri::command]
pub fn reset_proxy(state: tauri::State<'_, AppState>, force: bool) -> Result<String, String> {
    crate::modes::reset_proxy(&state, force)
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

/// `async`: a busy helper pipe can stall `WaitNamedPipeW` for up to 10 s, which
/// must not freeze the window (non-async commands run on the main thread).
#[tauri::command]
pub async fn tun_status(state: tauri::State<'_, AppState>) -> Result<aether_sys::TunStatus, String> {
    let ctl = state.tun_controller();
    match aether_sys::TunController::status(ctl) {
        Ok(s) => Ok(s),
        Err(aether_sys::SysError::HelperUnavailable(_)) => Ok(aether_sys::TunStatus::default()),
        Err(e) => Err(e.to_string()),
    }
}

/// `async` for the same reason as [`tun_status`] (pipe round-trip).
///
/// Answers "is the service **registered**", not "does the pipe answer": a
/// registered-but-stopped service must still offer its uninstall entry.
#[tauri::command]
pub async fn tun_service_installed() -> Result<bool, String> {
    #[cfg(windows)]
    {
        if let Some(state) = aether_sys::tun_service_state(aether_sys::windows::TUN_SERVICE_NAME) {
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
}

/// `async`: registers (and starts) the built-in privileged TUN helper through
/// one UAC prompt. The UI never needs this any more — `set_mode` brings the
/// helper up on demand — it stays for scripted / repair use.
#[tauri::command]
pub async fn install_tun_service(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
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
pub fn export_diagnostic(state: tauri::State<'_, AppState>) -> Result<String, String> {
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
    floating_pos: Option<(i32, i32)>,
    auto_check_updates: Option<bool>,
    skipped_update_version: Option<String>,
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
    tauri::async_runtime::spawn_blocking(move || {
        // Restore the system proxy (ownership-checked), stop TUN and the kernel.
        let state = app.state::<AppState>();
        crate::flush_main_window_bounds(&state);
        crate::modes::shutdown(&state);
        app.exit(0);
    })
    .await
    .map_err(|e| format!("退出任务失败：{e}"))
}

// ---------------------------------------------------------------------------
// App self-update (GitHub Releases)
// ---------------------------------------------------------------------------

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
pub fn app_update_download(
    state: tauri::State<'_, AppState>,
) -> Result<crate::app_update::AppUpdateSnapshot, String> {
    let proxy = running_proxy_hint(&state);
    state.app_updater.start_download(proxy)
}

#[tauri::command]
pub fn app_update_apply(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<crate::app_update::AppUpdateSnapshot, String> {
    let snap = state.app_updater.apply_update()?;
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let state = handle.state::<AppState>();
        crate::flush_main_window_bounds(&state);
        crate::modes::shutdown(&state);
        handle.exit(0);
    });
    Ok(snap)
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
pub fn kernel_version_info(
    state: tauri::State<'_, AppState>,
) -> crate::kernel_update::KernelVersionInfo {
    crate::kernel_update::version_info(&state.workflow.kernel)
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
/// Shared with the tray actions in `lib.rs`, which start kernels themselves.
pub(crate) fn attach_collectors(state: &AppState) {
    if let Some((port, secret)) = state.workflow.kernel.controller_info() {
        state
            .collectors
            .attach(port, secret, std::sync::Arc::clone(&state.obs));
    }
}

/// `async`: performs a network request (GitHub API), must not block the main
/// thread.
#[tauri::command]
pub async fn kernel_check_update(
    state: tauri::State<'_, AppState>,
) -> Result<crate::kernel_update::KernelUpdateInfo, String> {
    crate::kernel_update::check_update(&state.workflow.kernel)
}

/// `async`: downloads + verifies + installs the new kernel, then swaps the
/// binary path. When a kernel is already running the active profile is
/// **force-restarted** (a binary swap keeps the config identical), and the
/// kernel that answers afterwards is verified to be the new one — sidecar: the
/// binary it was spawned from; both kinds: `GET /version`. If that fails the
/// new binary is stopped, removed from the version selection range and the
/// previous kernel is brought back and re-verified; if that also fails the
/// proxy state is cleaned up and an explicit error returned.
#[tauri::command]
pub async fn kernel_update(
    state: tauri::State<'_, AppState>,
) -> Result<crate::kernel_update::KernelUpdateInfo, String> {
    let km = &state.workflow.kernel;
    let mut info = crate::kernel_update::check_update(km)?;
    if !info.has_update {
        return Ok(info);
    }
    let previous = km.kernel_exe();
    let previous_version = crate::paths::version_of_kernel_path(&previous);
    let installed = crate::kernel_update::download_and_install(km, &info)?;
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
        return Err(rollback_failed_update(
            &state,
            previous,
            previous_version,
            previous_reported,
            previous_kind,
            installed,
            &reason,
        ));
    }
    // No kernel was running: the new binary is in place for the next start.
    info.has_update = false;
    info.current_version = Some(info.latest_version.clone());
    Ok(info)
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
        let cleanup = crate::modes::stop_kernel_and_converge_unless_busy(
            state,
            "kernel update rollback failed",
            std::time::Duration::from_secs(2),
        );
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
        ActiveKernel::Tun => match active_profile_id(state).or_else(|| km.active_profile()) {
            Some(id) => km.activate_tun(&id),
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
    let cleanup = crate::modes::stop_kernel_and_converge_unless_busy(
        state,
        "kernel update rollback failed",
        std::time::Duration::from_secs(2),
    );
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
    if installed.exists() {
        return Err(if last_err.is_empty() {
            "file still present".to_string()
        } else {
            last_err
        });
    }
    if crate::paths::find_kernel(data_root).as_deref() == Some(installed) {
        return Err("the new binary is still the highest version under cores/".to_string());
    }
    if let Some(dir) = installed.parent() {
        let _ = std::fs::remove_file(dir.join("manifest.json"));
        let _ = std::fs::remove_dir(dir);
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
}

/// Cap for a geo-IP reply (a few hundred bytes in practice).
const EGRESS_MAX_BODY: usize = 64 * 1024;

/// Geo-IP probes, in order. Plain HTTP on purpose: the point is to learn what
/// the *network path* sees, and an HTTPS probe through a fake-ip tunnel would
/// add a TLS handshake for no extra information.
const EGRESS_PROBES: &[(&str, EgressShape)] = &[
    ("http://ip-api.com/json/?fields=status,countryCode,isp,org,query", EgressShape::IpApi),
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

/// Parse one probe reply. `None` when it does not carry a usable IP.
fn parse_egress(shape: EgressShape, body: &[u8]) -> Option<EgressInfo> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let field = |k: &str| v.get(k).and_then(|x| x.as_str());
    let (ip, country, org) = match shape {
        EgressShape::IpApi => {
            // `status: "fail"` is a valid reply (rate limited / private IP).
            if field("status") != Some("success") {
                return None;
            }
            (field("query"), field("countryCode"), field("org").or_else(|| field("isp")))
        }
        EgressShape::IpSb => (field("ip"), field("country_code"), field("organization").or_else(|| field("isp"))),
        EgressShape::IpInfo => (field("ip"), field("country"), field("org")),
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
    Some(EgressInfo {
        ip,
        country_code: non_empty(country).map(|c| c.to_ascii_uppercase()),
        org: non_empty(org),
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

/// Blocking part of [`egress_ip_info`]: try each probe until one answers with a
/// usable public address.
fn probe_egress(proxy: Option<&str>) -> Option<EgressInfo> {
    let headers = vec![("Accept".to_string(), "application/json".to_string())];
    for probe in EGRESS_PROBES {
        let (url, shape) = *probe;
        let reply = aether_sys::WinHttpGet.get_raw_capped_via(
            url,
            &headers,
            4000,
            EGRESS_MAX_BODY,
            proxy,
        );
        let Ok((status, _headers, body)) = reply else {
            continue;
        };
        if status != 200 {
            continue;
        }
        if let Some(info) = parse_egress(shape, &body) {
            return Some(info);
        }
    }
    None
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
    fn a_new_kernel_that_cannot_be_deleted_fails_the_rollback() {
        let dir = TempDir::new("remove-locked");
        let root = dir.path();
        // A directory in place of the binary: `remove_file` can never succeed,
        // which is what a still-running (locked) executable looks like here.
        let installed = root.join("cores").join("v1.20.0").join("mihomo.exe");
        std::fs::create_dir_all(&installed).expect("fake locked binary");

        let err = remove_installed_kernel(root, &installed).expect_err("must not report success");
        assert!(!err.is_empty());
        assert!(installed.exists());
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
}
