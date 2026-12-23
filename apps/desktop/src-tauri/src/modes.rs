//! Proxy mode switching (`Direct` / `SystemProxy` / `Tun`), system-proxy reset,
//! kernel health monitoring and TUN service installation helpers.
//!
//! Mode invariants (proposal §3.5 ④):
//! * `SystemProxy` and `Tun` are mutually exclusive;
//! * enabling either requires the kernel machine to allow it
//!   (`Running` + valid `last_good`);
//! * a failed switch converges back to the previous mode (or `Direct`).
//!
//! Kernel ownership:
//! * `ActiveKernel::Sidecar` — the desktop `mihomo` child process;
//! * `ActiveKernel::Tun` — the helper-owned kernel behind the Named Pipe.
//! Every mode switch, subscription apply, rollback and health check goes
//! through `KernelManager::active_kernel()` so the two never get out of sync.

use std::sync::atomic::Ordering;
use std::time::Duration;

use aether_core::state::{ModeAction, ProxyMode};
use aether_sys::ProxyEndpoint;

use crate::kernel::ActiveKernel;
use crate::AppState;

/// Switch the proxy mode. Applies the ordered plan produced by
/// `ModeMachine::begin_transition`.
///
/// Serialised against stop / helper install / uninstall through the mode-op
/// lock, so a switch that is waiting for a UAC prompt can never be overtaken by
/// a kernel stop (and vice versa). Returns the mode that **actually** took
/// effect (the machine converges to `Direct` when the kernel lost the right to
/// use a proxy while the plan was running).
pub fn switch_mode(state: &AppState, target: ProxyMode) -> Result<ProxyMode, String> {
    // Announce the switch before queueing for the lock: a caller that is
    // waiting behind another operation must already be visible to the UI.
    let _announce = ModeSwitchAnnouncement::begin(state);
    let _op = state.begin_mode_op();
    switch_mode_locked(state, target)
}

/// Marks "a mode switch is in progress" for the whole process, including the
/// time a caller spends queued behind another mode operation.
struct ModeSwitchAnnouncement<'a>(&'a AppState);

impl<'a> ModeSwitchAnnouncement<'a> {
    fn begin(state: &'a AppState) -> Self {
        state.mode_switches.fetch_add(1, Ordering::SeqCst);
        ModeSwitchAnnouncement(state)
    }
}

impl Drop for ModeSwitchAnnouncement<'_> {
    fn drop(&mut self) {
        self.0.mode_switches.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `true` while any thread is inside [`switch_mode`] — including one that is
/// still queued for the mode-op lock, and one that is waiting for an
/// administrator prompt. Polled by the UI (`mode_switch_active`).
pub fn mode_switch_active(state: &AppState) -> bool {
    state.mode_switches.load(Ordering::SeqCst) > 0
}

fn switch_mode_locked(state: &AppState, target: ProxyMode) -> Result<ProxyMode, String> {
    // Queued behind the lock while the app is already tearing down: do not
    // start a kernel again after the shutdown.
    if state.is_shutting_down() {
        return Err("应用正在退出，已取消模式切换".to_string());
    }
    let _tg = state.workflow.kernel.begin_transition();
    let plan = {
        let kernel_guard = state.kernel_machine();
        let mut mode_guard = state.mode_machine();
        mode_guard
            .begin_transition(target, &kernel_guard)
            .map_err(|e| e.to_string())?
    };

    // Everything that can block for a long time must run **before** the first
    // destructive step of the plan. Enabling TUN may have to register the
    // built-in helper (a UAC prompt the user can leave open for minutes), and
    // the plan for `SystemProxy → Tun` starts by restoring the system proxy —
    // doing that first would leave the machine without a proxy for as long as
    // the prompt is open, with the UI still showing "系统代理".
    if plan_needs_tun_helper(&plan) {
        if let Err(e) = ensure_tun_helper(state) {
            // Nothing has been touched yet: abort and keep the current mode
            // (a declined elevation leaves the system proxy exactly as it was).
            state.mode_machine().abort_transition();
            return Err(e);
        }
        // The wait may have been long (UAC prompt / pipe timeout): re-check.
        if state.is_shutting_down() {
            state.mode_machine().abort_transition();
            return Err("应用正在退出，已取消模式切换".to_string());
        }
    }

    let result = apply_plan(state, &plan);
    // Always acquire in the same order (kernel → mode) to avoid lock inversion.
    let kernel_guard = state.kernel_machine();
    let mut mode_guard = state.mode_machine();
    match result {
        Ok(()) => {
            // Commit **what actually took effect**, never what was requested:
            // `finish_transition` refuses (or converges to `Direct`) when the
            // machine lost our pending transition or the kernel lost the right
            // to use a proxy while the plan was running. In both cases the plan
            // must not stay behind — otherwise the UI would show one mode while
            // another kernel is running.
            let actual = mode_guard.finish_transition(&kernel_guard);
            drop(mode_guard);
            drop(kernel_guard);
            match actual {
                Ok(mode) if mode == target => {
                    state.remember_mode(mode);
                    Ok(mode)
                }
                Ok(_) => {
                    let note = stop_kernel_and_converge_locked(state, "mode switch converged");
                    Err(format!(
                        "当前内核状态不允许 {}，已回退到直连{}",
                        target.as_str(),
                        note.map(|n| format!("（{n}）")).unwrap_or_default()
                    ))
                }
                Err(e) => {
                    let note = stop_kernel_and_converge_locked(state, "mode switch cancelled");
                    Err(format!(
                        "模式切换被中断：{e}{}",
                        note.map(|n| format!("（{n}）")).unwrap_or_default()
                    ))
                }
            }
        }
        Err(e) => {
            // Abort: keep the previous mode; if that mode was SystemProxy and the
            // plan already restored it, re-apply it.
            mode_guard.abort_transition();
            let prev = mode_guard.mode();
            drop(kernel_guard);
            drop(mode_guard);
            // …but never bring a kernel back up while the app is tearing down.
            if prev == ProxyMode::SystemProxy && !state.is_shutting_down() {
                if let Err(restore_err) = enable_system_proxy(state) {
                    // The previous mode cannot be restored: converge to Direct
                    // instead of leaving the UI claiming "系统代理" with nothing
                    // applied. The failure is reported, never swallowed.
                    let note =
                        stop_kernel_and_converge_locked(state, "restoring the previous mode failed");
                    return Err(format!(
                        "{e}；恢复系统代理失败：{restore_err}{}",
                        note.map(|n| format!("（{n}）")).unwrap_or_default()
                    ));
                }
            }
            Err(e)
        }
    }
}

fn apply_plan(state: &AppState, plan: &[ModeAction]) -> Result<(), String> {
    for action in plan {
        // The app may have started tearing down while a long step (UAC prompt,
        // pipe wait) was running: do not start another kernel after that.
        if state.is_shutting_down() {
            return Err("应用正在退出，已取消模式切换".to_string());
        }
        match action {
            ModeAction::RestoreSystemProxy => restore_system_proxy(state)?,
            ModeAction::StopTun => stop_tun(state)?,
            ModeAction::EnableSystemProxy => enable_system_proxy(state)?,
            ModeAction::EnableTun => enable_tun(state)?,
        }
    }
    Ok(())
}

/// `true` when the plan will start the helper-owned TUN kernel, i.e. the
/// privileged helper has to be ready **before** the plan's first destructive
/// step (`RestoreSystemProxy` / `StopTun`) runs.
fn plan_needs_tun_helper(plan: &[ModeAction]) -> bool {
    plan.contains(&ModeAction::EnableTun)
}

fn enable_system_proxy(state: &AppState) -> Result<(), String> {
    // Switching back from TUN: stop the helper-owned kernel first, so the
    // re-apply below starts the *sidecar* (whose mixed port the system proxy
    // points at) instead of restarting the TUN kernel again.
    if state.workflow.kernel.active_kernel() == ActiveKernel::Tun {
        state.workflow.kernel.deactivate_tun()?;
    }
    // The sidecar may not be running yet (first switch, or after TUN) — bring
    // it back up first.
    if state.workflow.kernel.active_kernel() != ActiveKernel::Sidecar {
        if state.is_shutting_down() {
            return Err("应用正在退出，已取消模式切换".to_string());
        }
        let report = state.workflow.ensure_running();
        if let Some(err) = report.error {
            return Err(format!("kernel not running and restart failed: {err}"));
        }
        // The sidecar has a new controller endpoint: move the collectors over so
        // live traffic / cumulative statistics keep updating in this session.
        if let Some((port, secret)) = state.workflow.kernel.controller_info() {
            state
                .collectors
                .attach(port, secret, std::sync::Arc::clone(&state.obs));
        }
    }
    let port = state.workflow.kernel.mixed_port();
    let ctl = state.proxy_controller();
    let endpoint = ProxyEndpoint::loopback(port);
    ctl.apply(&endpoint)
        .map(|_| ())
        .map_err(|e| format!("enable system proxy: {e}"))
}

fn restore_system_proxy(state: &AppState) -> Result<(), String> {
    let ctl = state.proxy_controller();
    let snapshot = ctl.load_snapshot().map_err(|e| format!("load proxy snapshot: {e}"))?;
    let Some(snapshot) = snapshot else {
        // Nothing recorded by us → nothing to restore (treat as already restored).
        return Ok(());
    };
    ctl.restore(&snapshot)
        .map(|_| ())
        .map_err(|e| format!("restore system proxy: {e}"))
}

fn enable_tun(state: &AppState) -> Result<(), String> {
    // KernelManager owns the whole TUN transition: stop the sidecar, start the
    // helper-owned kernel from the active profile's confirmed version, register
    // its controller endpoint, verify G2 + G3 and re-attach the collectors.
    //
    // The privileged helper was already brought up by `switch_mode_locked`
    // **before** the plan started, so the first-time UAC prompt never overlaps
    // with the previous mode already being torn down. This is a pure probe: it
    // must never raise a second elevation prompt now that the old mode is gone.
    if !helper_answers(state) {
        return Err("内置 TUN 后台服务未响应，请重试".to_string());
    }
    let active_profile = state
        .workflow
        .kernel
        .active_profile()
        .or_else(|| {
            state
                .workflow
                .profiles
                .list()
                .ok()
                .and_then(|l| l.iter().find(|p| p.active).map(|p| p.id.clone()))
        })
        .ok_or_else(|| "no active profile for TUN".to_string())?;
    if let Err(e) = state.workflow.kernel.activate_tun(&active_profile) {
        // `activate_tun` stops the sidecar *before* starting the helper, so a
        // failed TUN start leaves no kernel at all. Bring the normal kernel
        // back so the app keeps working (the mode machine stays on `Direct`) —
        // unless the app is already tearing down.
        if state.workflow.kernel.active_kernel() == ActiveKernel::None && !state.is_shutting_down()
        {
            let recovered = state.workflow.ensure_running();
            if recovered.outcome.ok {
                if let Some((port, secret)) = state.workflow.kernel.controller_info() {
                    state
                        .collectors
                        .attach(port, secret, std::sync::Arc::clone(&state.obs));
                }
            } else {
                let restore_err = recovered
                    .error
                    .unwrap_or_else(|| "unknown error".to_string());
                return Err(format!("{e}; restoring the normal kernel also failed: {restore_err}"));
            }
        }
        return Err(e);
    }
    // Collectors follow the kernel that is actually serving traffic.
    if let Some((port, secret)) = state.workflow.kernel.controller_info() {
        state
            .collectors
            .attach(port, secret, std::sync::Arc::clone(&state.obs));
    }
    Ok(())
}

fn stop_tun(state: &AppState) -> Result<(), String> {
    let result = state.workflow.kernel.deactivate_tun();
    // No kernel is serving traffic any more: keep the lifecycle machine honest
    // so the health monitor does not read a stale `Running`.
    state.workflow.kernel.stop_main();
    result
}

/// What the Named Pipe probe found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum PipeProbe {
    /// The helper answered.
    Answered,
    /// No pipe instance: the service is not registered or not running.
    Unavailable,
    /// The pipe exists but the round-trip failed (busy / transient).
    Failed,
}

/// What `enable_tun` has to do about the privileged helper before it can start
/// the TUN kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum HelperBootstrap {
    /// The helper already answers on its Named Pipe — nothing to do (no UAC).
    Ready,
    /// The helper must be registered and started (one UAC prompt).
    Install,
    /// The helper is there (or the pipe is merely busy): wait and re-probe.
    /// Re-running the installer here would ask for UAC again for nothing.
    Retry,
}

/// Decide what to do from the pipe probe and the SCM state of the service.
/// Kept pure so the on-demand bootstrap is unit-testable without a service.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn helper_bootstrap(
    pipe: PipeProbe,
    service: Option<aether_sys::TunServiceState>,
) -> HelperBootstrap {
    match pipe {
        PipeProbe::Answered => HelperBootstrap::Ready,
        // The pipe is there but did not answer: never re-run the installer.
        PipeProbe::Failed => HelperBootstrap::Retry,
        PipeProbe::Unavailable => match service {
            // Registered and up (or still coming up), yet no pipe instance:
            // wait instead of re-installing (that would ask for UAC again).
            Some(s) if s.registered && (s.running || s.pending) => HelperBootstrap::Retry,
            // Not registered, or registered but stopped → install / start it.
            _ => HelperBootstrap::Install,
        },
    }
}

/// Probe the helper's Named Pipe and classify the outcome.
#[cfg(windows)]
fn pipe_probe(state: &AppState) -> PipeProbe {
    match aether_sys::TunController::status(state.tun_controller()) {
        Ok(_) => PipeProbe::Answered,
        Err(aether_sys::SysError::HelperUnavailable(_)) => PipeProbe::Unavailable,
        Err(_) => PipeProbe::Failed,
    }
}

/// `true` when the helper answers on its Named Pipe — a **pure probe**: it
/// waits a little for a busy pipe but never bootstraps and never raises an
/// elevation prompt (the bootstrap already ran before the plan started).
#[cfg(windows)]
fn helper_answers(state: &AppState) -> bool {
    for attempt in 0..5 {
        if pipe_probe(state) == PipeProbe::Answered {
            return true;
        }
        if state.is_shutting_down() || attempt == 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    false
}

#[cfg(not(windows))]
fn helper_answers(_state: &AppState) -> bool {
    false
}

/// Make sure the built-in privileged TUN helper answers on its Named Pipe.
///
/// * already answering → nothing to do (the everyday case, no UAC);
/// * not registered / stopped → the installer registers (or reconfigures) the
///   service **and starts it in one elevated process**, then waits for the pipe;
/// * registered and running, or a busy pipe → wait a few seconds and re-probe,
///   never a second UAC prompt.
///
/// The error is user-facing: the UI shows it when the switch fails.
#[cfg(windows)]
fn ensure_tun_helper(state: &AppState) -> Result<(), String> {
    let service = aether_sys::tun_service_state(aether_sys::windows::TUN_SERVICE_NAME);
    match helper_bootstrap(pipe_probe(state), service) {
        HelperBootstrap::Ready => Ok(()),
        HelperBootstrap::Install => run_service_install_locked(true, state).map(|_| ()),
        HelperBootstrap::Retry => {
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if pipe_probe(state) == PipeProbe::Answered {
                    return Ok(());
                }
            }
            Err("内置 TUN 后台服务正在运行，但命名管道暂时无响应，请稍后重试".to_string())
        }
    }
}

#[cfg(not(windows))]
fn ensure_tun_helper(_state: &AppState) -> Result<(), String> {
    Err("TUN 模式仅支持 Windows".to_string())
}

/// Restore a leftover system-proxy snapshot (startup crash recovery) and, when
/// `force` is set, restore regardless of the current mode machine state.
///
/// After restoring, the mode machine is synced to the **actual** state: if the
/// system proxy was `SystemProxy` and we just restored the original registry
/// values, the mode becomes `Direct` (otherwise the UI would still show
/// "系统代理" and clicking it again would be a no-op).
pub fn reset_proxy(state: &AppState, _force: bool) -> Result<String, String> {
    // Main-thread command: never sit behind an in-flight mode operation.
    let Some(_op) = state.try_begin_mode_op(Duration::from_millis(200)) else {
        return Err("另一个代理模式操作正在进行（例如等待管理员授权），请稍后重试".to_string());
    };
    let _tg = state.workflow.kernel.begin_transition();
    let ctl = state.proxy_controller();
    let Some(snapshot) = ctl
        .load_snapshot()
        .map_err(|e| format!("load proxy snapshot: {e}"))?
    else {
        // No snapshot: still sync the mode if it claims SystemProxy but nothing
        // is written any more.
        sync_mode_after_reset(state);
        return Ok("no leftover proxy snapshot".to_string());
    };
    let outcome = ctl
        .restore(&snapshot)
        .map_err(|e| format!("restore system proxy: {e}"))?;
    sync_mode_after_reset(state);
    let summary = serde_json::to_string(&outcome).unwrap_or_default();
    if outcome.has_external_owner() {
        Ok(format!(
            "restored {} field(s); {} field(s) were changed by another program and left alone: {summary}",
            outcome.restored.len(),
            outcome.taken_over.len()
        ))
    } else {
        Ok(format!("restored system proxy: {summary}"))
    }
}

/// Bring the mode machine in line with what is actually on disk after a reset:
/// a `SystemProxy` mode whose snapshot has just been restored (or is already
/// gone) is no longer active, so the machine converges to `Direct`.
fn sync_mode_after_reset(state: &AppState) {
    let mut m = state.mode_machine();
    if m.mode() == ProxyMode::SystemProxy {
        m.abort_transition();
        m.force_direct();
    }
}

/// Startup recovery: if a snapshot from a previous (crashed) session exists,
/// restore it before doing anything else.
pub fn recover_proxy_on_startup(state: &AppState) -> Option<String> {
    let ctl = state.proxy_controller();
    match ctl.load_snapshot() {
        Ok(Some(snapshot)) => match ctl.restore(&snapshot) {
            Ok(outcome) => Some(format!(
                "recovered leftover system proxy snapshot (restored {}, taken_over {})",
                outcome.restored.len(),
                outcome.taken_over.len()
            )),
            Err(e) => Some(format!("failed to recover leftover proxy snapshot: {e}")),
        },
        Ok(None) => None,
        Err(e) => Some(format!("failed to read proxy snapshot: {e}")),
    }
}

/// Shutdown path: restore system proxy (ownership-checked), stop TUN, stop kernel.
///
/// Runs on the tray / event-loop thread, so it only waits briefly for an
/// in-flight mode operation (e.g. a pending UAC prompt) and then tears down
/// anyway — the process is going away either way. The flag makes a switch that
/// is still queued give up instead of restarting a kernel afterwards.
pub fn shutdown(state: &AppState) {
    state.begin_shutdown();
    let _op = state.try_begin_mode_op(Duration::from_secs(2));
    let _tg = state.workflow.kernel.begin_transition();
    state.collectors.stop();
    let _ = state.workflow.kernel.deactivate_tun();
    let ctl = state.proxy_controller();
    if let Ok(Some(snapshot)) = ctl.load_snapshot() {
        let _ = ctl.restore(&snapshot);
    }
    state.workflow.kernel.stop_main();
}

/// Unified cleanup when the kernel stops **for any reason** (manual stop,
/// active profile deleted, abnormal exit, failed rollback):
///
/// 1. stop the observability collectors;
/// 2. stop whichever kernel is active (sidecar or helper-owned TUN);
/// 3. restore the system proxy with the ownership-checked snapshot;
/// 4. converge the mode machine to `Direct` (the kernel is no longer Running).
///
/// Serialised against `switch_mode` through the mode-op lock: a stop that
/// overtakes a switch waiting for UAC would otherwise abort the switch's
/// pending transition while it keeps going and starts the kernel again.
///
/// Returns `Ok(summary)` when every step succeeded, `Err(detail)` when the
/// system-proxy restore failed — the caller must surface that to the user
/// instead of claiming success.
pub fn stop_kernel_and_converge(state: &AppState, reason: &str) -> Result<String, String> {
    let _op = state.begin_mode_op();
    stop_kernel_and_converge_locked(state, reason)
}

/// [`stop_kernel_and_converge`] for callers on the WebView's main thread: it
/// never waits behind an in-flight mode operation (a TUN bootstrap can hold
/// that lock for a minute behind a UAC prompt) and reports "busy" instead.
pub fn stop_kernel_and_converge_unless_busy(
    state: &AppState,
    reason: &str,
    timeout: Duration,
) -> Result<String, String> {
    let Some(_op) = state.try_begin_mode_op(timeout) else {
        return Err("另一个代理模式操作正在进行（例如等待管理员授权），请稍后重试".to_string());
    };
    stop_kernel_and_converge_locked(state, reason)
}

/// [`stop_kernel_and_converge`] for callers that already hold the mode-op lock.
///
/// Public within the crate so a command that took the lock itself (e.g.
/// `remove_profile`, which must not delete anything before it holds the lock)
/// can finish its own cleanup without re-entering the lock.
pub(crate) fn stop_kernel_and_converge_locked(
    state: &AppState,
    reason: &str,
) -> Result<String, String> {
    let _tg = state.workflow.kernel.begin_transition();
    let mut notes = Vec::new();
    // 0) Stop the observability collectors (their sockets die with the kernel).
    state.collectors.stop();
    // 1) Stop whichever kernel is active (sidecar and/or helper-owned TUN).
    let was_tun = state.workflow.kernel.active_kernel() == ActiveKernel::Tun;
    if let Err(e) = state.workflow.kernel.deactivate_tun() {
        notes.push(format!("stop TUN: {e}"));
        if was_tun && state.workflow.kernel.active_kernel() == ActiveKernel::Tun {
            // The TUN kernel is still tracked as alive: do not claim Direct or
            // forget the TUN state — abort any pending transition, restore
            // collectors so the user still sees real state, and surface the
            // error for retry.
            state.mode_machine().abort_transition();
            if let Some((port, secret)) = state.workflow.kernel.controller_info() {
                state
                    .collectors
                    .attach(port, secret, std::sync::Arc::clone(&state.obs));
            }
            return Err(format!(
                "停止虚拟网卡内核失败（虚拟网卡可能仍在运行，请重试）：{e} ({reason})"
            ));
        }
    } else if was_tun {
        notes.push("TUN stopped".to_string());
    }
    state.workflow.kernel.stop_main();
    notes.push("kernel stopped".to_string());
    // 2) Restore the system proxy (ownership-checked; no snapshot → no-op).
    let restore_err = match restore_system_proxy(state) {
        Ok(()) => {
            notes.push("system proxy restored".to_string());
            None
        }
        Err(e) => {
            notes.push(format!("restore system proxy failed: {e}"));
            Some(e)
        }
    };
    // 3) Converge the mode machine to Direct.
    {
        let mut m = state.mode_machine();
        m.abort_transition();
        m.force_direct();
    }
    // The kernel is gone: a remembered SystemProxy/Tun must not be restored on
    // the next launch (there would be no kernel serving traffic yet).
    state.remember_mode(ProxyMode::Direct);
    let summary = format!("{} ({reason})", notes.join("; "));
    match restore_err {
        Some(e) => Err(format!("{summary}; {e}")),
        None => Ok(summary),
    }
}

/// Background monitor (runs on a Rust thread, independent of the WebView):
///
/// * if the machine claims `Running` but the active kernel is gone (crash /
///   killed), run the unified cleanup so the system proxy is not left pointing
///   at a dead port;
/// * while TUN is active, verify the helper-owned kernel is still reachable on
///   its controller endpoint.
///
/// Skipped while an intentional transition is in progress (`begin_transition`).
pub fn check_kernel_health(state: &AppState) -> Option<String> {
    if !kernel_health_problem(state) {
        return None;
    }
    Some(recover_unhealthy_kernel(state))
}

/// `true` when the kernel machine claims `Running` but the active kernel is not
/// actually alive (or the TUN helper's controller does not answer).
pub fn kernel_health_problem(state: &AppState) -> bool {
    if state.workflow.kernel.in_transition() {
        return false;
    }
    let claimed_running = {
        let m = state.kernel_machine();
        m.state() == aether_core::state::KernelState::Running
    };
    if !claimed_running {
        return false;
    }
    let mode = state.mode_machine().mode();
    let active = state.workflow.kernel.active_kernel();
    let healthy = match mode {
        // The helper-owned TUN kernel has no child handle to poll: ask its
        // controller (`GET /version`) whether it is still alive.
        ProxyMode::Tun => active == ActiveKernel::Tun && state.workflow.kernel.probe_controller(),
        _ => active != ActiveKernel::None,
    };
    !healthy
}

/// Run the unified cleanup for an unhealthy kernel and return a summary line.
///
/// Waits for the mode-op lock and then **re-checks**: a mode switch that was
/// waiting for elevation may have brought a healthy kernel back while this
/// thread was blocked, and tearing everything down then would kill a working
/// session.
pub fn recover_unhealthy_kernel(state: &AppState) -> String {
    let _op = state.begin_mode_op();
    if !kernel_health_problem(state) {
        return "kernel recovered before the cleanup ran".to_string();
    }
    match stop_kernel_and_converge_locked(state, "kernel exited unexpectedly") {
        Ok(note) => note,
        Err(e) => format!("kernel exited unexpectedly; {e}"),
    }
}

/// Run `aether-service.exe install|uninstall` elevated via UAC, then confirm the
/// service is actually running (install) or gone (uninstall).
///
/// Install steps: locate the exe → get the current user SID → **one**
/// UAC-elevated `install --owner-sid <SID>` (which registers *and starts* the
/// service in that same process) → poll the Named Pipe until the helper answers
/// or a 10 s timeout expires. No second elevation for `sc start`.
///
/// Uninstall never touches the running kernel **before** the user has granted
/// elevation: a declined prompt leaves TUN exactly as it was.
#[cfg(windows)]
pub fn run_service_install(install: bool, state: &AppState) -> Result<String, String> {
    let _op = state.begin_mode_op();
    run_service_install_locked(install, state)
}

/// [`run_service_install`] for callers that already hold the mode-op lock
/// (`switch_mode` → `enable_tun` → `ensure_tun_helper`).
#[cfg(windows)]
fn run_service_install_locked(install: bool, state: &AppState) -> Result<String, String> {
    let exe = find_service_exe()?;
    let exe_str = exe.to_string_lossy().to_string();
    let mut notes: Vec<String> = Vec::new();

    if install {
        let sid = aether_sys::current_user_sid()
            .ok_or_else(|| "无法获取当前用户 SID".to_string())?;
        let args = format!("install --owner-sid {sid}");
        match aether_sys::run_elevated(&exe_str, &args)? {
            aether_sys::ElevatedRun::Declined => {
                return Err("已取消管理员授权，内置 TUN 后台服务未安装".to_string());
            }
            aether_sys::ElevatedRun::TimedOut => {
                return Err("安装内置 TUN 后台服务超时，请重试".to_string());
            }
            aether_sys::ElevatedRun::Exited(0) => {}
            aether_sys::ElevatedRun::Exited(code) => {
                return Err(format!(
                    "内置 TUN 后台服务安装失败（退出码 {code}），请以管理员身份运行安装程序"
                ));
            }
        }
        notes.push(format!("service installed and started for owner {sid}"));
        // Confirm the helper answers on its Named Pipe.
        let ctl = state.tun_controller();
        let mut answered = false;
        for _ in 0..20 {
            if aether_sys::TunController::status(ctl).is_ok() {
                answered = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        if !answered {
            return Err(
                "服务已安装，但 TUN 后台服务在 10 秒内没有响应命名管道".to_string(),
            );
        }
        notes.push("helper answered on Named Pipe".to_string());
    } else {
        // Elevation first: nothing may be torn down while the prompt is open.
        match aether_sys::run_elevated(&exe_str, "uninstall")? {
            aether_sys::ElevatedRun::Declined => {
                return Err("已取消管理员授权，TUN 未受影响".to_string());
            }
            aether_sys::ElevatedRun::TimedOut => {
                return Err("卸载内置 TUN 后台服务超时，TUN 未受影响".to_string());
            }
            aether_sys::ElevatedRun::Exited(0) => {}
            aether_sys::ElevatedRun::Exited(code) => {
                return Err(format!("内置 TUN 后台服务卸载失败（退出码 {code}）"));
            }
        }
        notes.push("service removed".to_string());
        if let Some(svc) = aether_sys::tun_service_state(aether_sys::windows::TUN_SERVICE_NAME) {
            if svc.registered {
                return Err("卸载命令已执行，但服务仍然注册在系统中，请重试".to_string());
            }
        }
        // Only a session that was routed through the helper has to be rebuilt:
        // the helper (and with it the TUN kernel) is gone, so converge to Direct,
        // stop the collectors, restore the system proxy and start the normal
        // kernel again. A plain sidecar session is left untouched.
        let was_tun = state.workflow.kernel.active_kernel() == ActiveKernel::Tun
            || state.mode_machine().mode() == ProxyMode::Tun;
        if was_tun {
            let summary = stop_kernel_and_converge_locked(state, "TUN helper uninstalled")?;
            notes.push(summary);
            // A profile may have been removed while the prompt was open: bring
            // the normal kernel back only when one can actually start.
            if !state.is_shutting_down()
                && !state.workflow.profiles.list().map(|l| l.is_empty()).unwrap_or(true)
            {
                let report = state.workflow.ensure_running();
                if report.outcome.ok {
                    if let Some((port, secret)) = state.workflow.kernel.controller_info() {
                        state
                            .collectors
                            .attach(port, secret, std::sync::Arc::clone(&state.obs));
                    }
                    notes.push("normal kernel restarted".to_string());
                } else {
                    notes.push(format!(
                        "normal kernel could not be restarted: {}",
                        report.error.unwrap_or_else(|| "unknown error".to_string())
                    ));
                }
            }
        } else {
            state.workflow.kernel.clear_external_controller();
        }
    }
    Ok(notes.join("; "))
}

#[cfg(windows)]
fn find_service_exe() -> Result<std::path::PathBuf, String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .ok_or_else(|| "cannot resolve exe directory".to_string())?;
    let candidates = [exe_dir.join("aether-service.exe")];
    for c in candidates {
        if c.is_file() {
            return Ok(c);
        }
    }
    Err("aether-service.exe not found next to the app".to_string())
}

#[cfg(not(windows))]
pub fn run_service_install(_install: bool, _state: &AppState) -> Result<String, String> {
    Err("TUN service is only supported on Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_core::state::{KernelMachine, ModeMachine};
    use aether_sys::TunServiceState;

    const RUNNING: TunServiceState = TunServiceState {
        registered: true,
        running: true,
        pending: false,
    };
    const STARTING: TunServiceState = TunServiceState {
        registered: true,
        running: false,
        pending: true,
    };
    const STOPPED: TunServiceState = TunServiceState {
        registered: true,
        running: false,
        pending: false,
    };
    const MISSING: TunServiceState = TunServiceState {
        registered: false,
        running: false,
        pending: false,
    };

    #[test]
    fn a_running_helper_is_never_reinstalled() {
        // The everyday switch: the helper answers, so no elevation is needed.
        assert_eq!(helper_bootstrap(PipeProbe::Answered, Some(RUNNING)), HelperBootstrap::Ready);
        assert_eq!(helper_bootstrap(PipeProbe::Answered, None), HelperBootstrap::Ready);
    }

    #[test]
    fn a_missing_helper_is_bootstrapped_on_demand() {
        // Not registered / stopped: enable_tun must bring it up itself instead
        // of telling the user to install it from the settings page.
        assert_eq!(helper_bootstrap(PipeProbe::Unavailable, Some(MISSING)), HelperBootstrap::Install);
        assert_eq!(helper_bootstrap(PipeProbe::Unavailable, Some(STOPPED)), HelperBootstrap::Install);
        // Unknown SCM state falls back to installing (the old behaviour).
        assert_eq!(helper_bootstrap(PipeProbe::Unavailable, None), HelperBootstrap::Install);
    }

    #[test]
    fn a_registered_running_service_or_a_busy_pipe_never_prompts_again() {
        // Service is up but no pipe instance yet (still starting): wait, do not
        // ask for UAC a second time.
        assert_eq!(helper_bootstrap(PipeProbe::Unavailable, Some(RUNNING)), HelperBootstrap::Retry);
        assert_eq!(helper_bootstrap(PipeProbe::Unavailable, Some(STARTING)), HelperBootstrap::Retry);
        // The pipe exists but the round-trip failed: transient, never reinstall.
        assert_eq!(helper_bootstrap(PipeProbe::Failed, Some(RUNNING)), HelperBootstrap::Retry);
        assert_eq!(helper_bootstrap(PipeProbe::Failed, Some(MISSING)), HelperBootstrap::Retry);
    }

    /// The commit step of `switch_mode`: what the machine reports after the
    /// plan ran decides whether the switch is kept, and it must be the mode
    /// that gets remembered — never the requested one.
    #[test]
    fn a_converged_or_cancelled_switch_is_not_committed_as_requested() {
        use aether_core::state::KernelState;

        let mut running = KernelMachine::new();
        running.transition(KernelState::Starting).unwrap();
        running.transition(KernelState::Verifying).unwrap();
        running.confirm_running("v0001").unwrap();
        assert!(running.proxy_allowed());

        let commit = |machine: &mut ModeMachine, kernel: &KernelMachine| {
            match machine.finish_transition(kernel) {
                Ok(mode) if mode == ProxyMode::Tun => Ok(mode),
                Ok(_) => Err("converged"),
                Err(_) => Err("cancelled"),
            }
        };

        // Normal switch: the target was reached.
        let mut machine = ModeMachine::new();
        machine.begin_transition(ProxyMode::Tun, &running).expect("begin");
        assert_eq!(commit(&mut machine, &running), Ok(ProxyMode::Tun));

        // A pending transition that was aborted behind our back (a cleanup that
        // does not take the mode-op lock): `finish_transition` fails, so the
        // switch must be undone instead of committed.
        let mut machine = ModeMachine::new();
        machine.begin_transition(ProxyMode::Tun, &running).expect("begin");
        machine.abort_transition();
        assert_eq!(commit(&mut machine, &running), Err("cancelled"));
        assert_eq!(machine.mode(), ProxyMode::Direct);

        // The kernel lost the right to use a proxy while the plan was running:
        // the machine converges to Direct, so the switch cannot be reported as
        // `Tun`.
        let mut machine = ModeMachine::new();
        machine.begin_transition(ProxyMode::Tun, &running).expect("begin");
        let mut degraded = running.clone();
        degraded.set_last_good(None);
        assert_eq!(commit(&mut machine, &degraded), Err("converged"));
        assert_eq!(machine.mode(), ProxyMode::Direct);
    }

    /// The helper bootstrap must be decided **before** the plan runs: enabling
    /// TUN is the only action that needs it, and every other action is a
    /// destructive step (`RestoreSystemProxy` / `StopTun`) that must not happen
    /// while a UAC prompt is still open.
    #[test]
    fn only_a_plan_that_enables_tun_needs_the_helper_first() {
        use ModeAction::*;
        assert!(plan_needs_tun_helper(&[EnableTun]));
        // `SystemProxy → Tun`: the helper has to be ready before the system
        // proxy is restored.
        assert!(plan_needs_tun_helper(&[RestoreSystemProxy, EnableTun]));
        assert!(plan_needs_tun_helper(&[StopTun, EnableTun]));
        // Leaving TUN never needs it.
        assert!(!plan_needs_tun_helper(&[StopTun]));
        assert!(!plan_needs_tun_helper(&[RestoreSystemProxy]));
        assert!(!plan_needs_tun_helper(&[EnableSystemProxy]));
        assert!(!plan_needs_tun_helper(&[]));
    }
}
