//! Two invariants enforced in code (see architecture proposal §3.5 ② / ④):
//!
//! 1. **Kernel lifecycle machine** (`Stopped / Starting / Verifying / Running /
//!    Reloading / RollingBack / Failed`). `/version` answering is *not* enough:
//!    the machine only reports [`KernelMachine::proxy_allowed`] when the kernel is
//!    `Running` **and** a valid `last_good` version exists. The proxy mode machine
//!    refuses to enable `SystemProxy`/`Tun` otherwise.

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};

/// Kernel lifecycle states (architecture proposal §3.5 ②, v1.1 naming).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelState {
    Stopped,
    Starting,
    Verifying,
    Running,
    Reloading,
    RollingBack,
    Failed,
}

impl KernelState {
    pub fn as_str(self) -> &'static str {
        match self {
            KernelState::Stopped => "stopped",
            KernelState::Starting => "starting",
            KernelState::Verifying => "verifying",
            KernelState::Running => "running",
            KernelState::Reloading => "reloading",
            KernelState::RollingBack => "rolling_back",
            KernelState::Failed => "failed",
        }
    }

    /// Allowed transitions (v1.1 state diagram).
    ///
    /// `Stopped → Starting → Verifying → Running`; `Running → Reloading →
    /// Verifying`; any failure path goes to `RollingBack` or `Failed`;
    /// `RollingBack → Running` (old version re-verified) or `Failed`; any state
    /// may shut down to `Stopped`.
    pub fn allowed_next(self) -> &'static [KernelState] {
        use KernelState::*;
        match self {
            Stopped => &[Starting],
            Starting => &[Verifying, Failed, Stopped],
            Verifying => &[Running, RollingBack, Failed, Stopped],
            Running => &[Reloading, Failed, Stopped],
            Reloading => &[Verifying, RollingBack, Failed, Stopped],
            RollingBack => &[Running, Failed, Stopped],
            Failed => &[Starting, Stopped],
        }
    }
}

/// Kernel lifecycle state machine plus the `last_good` validity flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KernelMachine {
    state: KernelState,
    last_good_valid: bool,
    last_good: Option<String>,
}

impl Default for KernelMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl KernelMachine {
    pub fn new() -> Self {
        KernelMachine {
            state: KernelState::Stopped,
            last_good_valid: false,
            last_good: None,
        }
    }

    pub fn state(&self) -> KernelState {
        self.state
    }

    pub fn last_good_valid(&self) -> bool {
        self.last_good_valid
    }

    pub fn last_good(&self) -> Option<&str> {
        self.last_good.as_deref()
    }

    /// Record (or clear) the currently confirmed `last_good` version.
    /// `None` marks `last_good` as **unavailable** (e.g. after a failed rollback).
    pub fn set_last_good(&mut self, version: Option<&str>) {
        match version {
            Some(v) => {
                self.last_good = Some(v.to_string());
                self.last_good_valid = true;
            }
            None => {
                self.last_good = None;
                self.last_good_valid = false;
            }
        }
    }

    /// **The** proxy invariant: proxy modes are only allowed when the kernel is
    /// `Running` and a valid `last_good` exists.
    pub fn proxy_allowed(&self) -> bool {
        self.state == KernelState::Running && self.last_good_valid
    }

    /// Returns `Err(NotAllowed)` unless [`Self::proxy_allowed`] holds.
    pub fn require_proxy_allowed(&self, action: &str) -> CoreResult<()> {
        if self.proxy_allowed() {
            Ok(())
        } else {
            Err(CoreError::NotAllowed {
                state: self.state.as_str().to_string(),
                action: action.to_string(),
            })
        }
    }

    /// Attempt a transition; invalid transitions leave the machine untouched.
    pub fn transition(&mut self, to: KernelState) -> CoreResult<()> {
        let from = self.state;
        if from == to {
            // Idempotent self-transition is not part of the diagram; reject it so
            // callers cannot mask logic errors.
            return Err(CoreError::InvalidTransition {
                from: from.as_str().to_string(),
                to: to.as_str().to_string(),
            });
        }
        if !from.allowed_next().contains(&to) {
            return Err(CoreError::InvalidTransition {
                from: from.as_str().to_string(),
                to: to.as_str().to_string(),
            });
        }
        self.state = to;
        Ok(())
    }

    /// Convenience: G1–G4 passed on the main kernel → record `last_good` (G5)
    /// and enter `Running`.
    pub fn confirm_running(&mut self, version: &str) -> CoreResult<()> {
        if !matches!(self.state, KernelState::Verifying | KernelState::RollingBack) {
            return Err(CoreError::InvalidTransition {
                from: self.state.as_str().to_string(),
                to: KernelState::Running.as_str().to_string(),
            });
        }
        // Set last_good first so proxy_allowed becomes true together with Running.
        self.set_last_good(Some(version));
        self.transition(KernelState::Running)
    }

    /// Hard-failure entry: from **any** state, clear `last_good` and enter
    /// `Failed`. Used when a rollback itself fails (the kernel has been stopped
    /// and no version is trusted any more), where the normal transition table
    /// would forbid `Stopped → Failed`.
    pub fn fail(&mut self) {
        self.set_last_good(None);
        self.state = KernelState::Failed;
    }
}

/// Proxy modes. `SystemProxy` and `Tun` are mutually exclusive (proposal §3.5 ④).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    Direct,
    SystemProxy,
    Tun,
    Both,
}

impl ProxyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ProxyMode::Direct => "direct",
            ProxyMode::SystemProxy => "system_proxy",
            ProxyMode::Tun => "tun",
            ProxyMode::Both => "both",
        }
    }

    pub fn system_proxy(self) -> bool {
        matches!(self, Self::SystemProxy | Self::Both)
    }

    pub fn tun(self) -> bool {
        matches!(self, Self::Tun | Self::Both)
    }

    pub fn with_switch(self, switch: Self, enabled: bool) -> Self {
        let system = if switch == Self::SystemProxy { enabled } else { self.system_proxy() };
        let tun = if switch == Self::Tun { enabled } else { self.tun() };
        match (system, tun) {
            (true, true) => Self::Both,
            (true, false) => Self::SystemProxy,
            (false, true) => Self::Tun,
            (false, false) => Self::Direct,
        }
    }

    pub fn uses_proxy(self) -> bool {
        !matches!(self, ProxyMode::Direct)
    }
}

/// Individual action produced by the mode transition planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeAction {
    RestoreSystemProxy,
    StopTun,
    EnableSystemProxy,
    EnableTun,
}

pub fn plan_mode_transition(from: ProxyMode, to: ProxyMode) -> Vec<ModeAction> {
    use ModeAction::*;
    let mut plan = Vec::new();
    let changing_kernel = from.tun() != to.tun();
    if from.system_proxy() && (!to.system_proxy() || changing_kernel) {
        plan.push(RestoreSystemProxy);
    }
    if changing_kernel {
        plan.push(if to.tun() { EnableTun } else { StopTun });
    }
    if to.system_proxy() && (!from.system_proxy() || changing_kernel) {
        plan.push(EnableSystemProxy);
    }
    plan
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModeMachine {
    mode: ProxyMode,
    pending: Option<ProxyMode>,
}

impl Default for ModeMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl ModeMachine {
    pub fn new() -> Self {
        ModeMachine {
            mode: ProxyMode::Direct,
            pending: None,
        }
    }

    pub fn mode(&self) -> ProxyMode {
        self.mode
    }

    pub fn pending(&self) -> Option<ProxyMode> {
        self.pending
    }

    /// Begin a transition. Fails if a transition is already in flight, or if the
    /// target uses the proxy while the kernel does not allow it.
    pub fn begin_transition(
        &mut self,
        target: ProxyMode,
        kernel: &KernelMachine,
    ) -> CoreResult<Vec<ModeAction>> {
        if self.pending.is_some() {
            return Err(CoreError::NotAllowed {
                state: self.mode.as_str().to_string(),
                action: "begin_transition (another transition is in flight)".to_string(),
            });
        }
        if target.uses_proxy() {
            kernel.require_proxy_allowed(&format!("enter mode '{}'", target.as_str()))?;
        }
        let plan = plan_mode_transition(self.mode, target);
        self.pending = Some(target);
        Ok(plan)
    }

    /// Finish the in-flight transition. If the kernel lost the right to use a
    /// proxy in the meantime, the machine converges to `Direct` instead.
    pub fn finish_transition(&mut self, kernel: &KernelMachine) -> CoreResult<ProxyMode> {
        let target = self.pending.take().ok_or_else(|| CoreError::InvalidInput(
            "finish_transition called without an in-flight transition".to_string(),
        ))?;
        if target.uses_proxy() && !kernel.proxy_allowed() {
            self.mode = ProxyMode::Direct;
            return Ok(self.mode);
        }
        self.mode = target;
        Ok(self.mode)
    }

    /// Abort the in-flight transition; the previous mode stays active.
    pub fn abort_transition(&mut self) {
        self.pending = None;
    }

    /// If the kernel no longer permits a proxy while a proxy mode is (still)
    /// active, the machine must converge to `Direct` (caller then restores the
    /// system proxy with the ownership-checked snapshot).
    pub fn on_kernel_state(&mut self, kernel: &KernelMachine) -> Option<ProxyMode> {
        if self.mode.uses_proxy() && !kernel.proxy_allowed() {
            self.pending = None;
            Some(ProxyMode::Direct)
        } else {
            None
        }
    }

    pub fn clear_system_proxy(&mut self) {
        self.pending = None;
        self.mode = self.mode.with_switch(ProxyMode::SystemProxy, false);
    }

    pub fn force_direct(&mut self) {
        self.pending = None;
        self.mode = ProxyMode::Direct;
    }
}

/// Serializable snapshot exposed to the UI (`core_status` IPC command).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoreStatus {
    pub kernel_state: KernelState,
    pub mode: ProxyMode,
    pub preferred_mode: ProxyMode,
    pub proxy_allowed: bool,
    pub last_good_valid: bool,
    pub last_good: Option<String>,
    pub pending_mode: Option<ProxyMode>,
}

impl CoreStatus {
    pub fn from_machines(kernel: &KernelMachine, mode: &ModeMachine) -> Self {
        CoreStatus {
            kernel_state: kernel.state(),
            mode: mode.mode(),
            preferred_mode: mode.mode(),
            proxy_allowed: kernel.proxy_allowed(),
            last_good_valid: kernel.last_good_valid(),
            last_good: kernel.last_good().map(str::to_string),
            pending_mode: mode.pending(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running_machine() -> KernelMachine {
        let mut k = KernelMachine::new();
        k.transition(KernelState::Starting).unwrap();
        k.transition(KernelState::Verifying).unwrap();
        k.confirm_running("v0001").unwrap();
        k
    }

    #[test]
    fn starting_and_verifying_do_not_allow_proxy() {
        let mut k = KernelMachine::new();
        assert_eq!(k.state(), KernelState::Stopped);
        assert!(!k.proxy_allowed());
        k.transition(KernelState::Starting).unwrap();
        assert!(!k.proxy_allowed());
        k.transition(KernelState::Verifying).unwrap();
        assert!(!k.proxy_allowed(), "G3/G4 not passed yet → proxy must stay forbidden");
        assert!(matches!(
            k.require_proxy_allowed("enable system proxy"),
            Err(CoreError::NotAllowed { .. })
        ));
    }

    #[test]
    fn version_answer_alone_is_not_running() {
        // Starting (process spawned, /version ok) must not be enough.
        let mut k = KernelMachine::new();
        k.transition(KernelState::Starting).unwrap();
        assert_ne!(k.state(), KernelState::Running);
        assert!(!k.proxy_allowed());
    }

    #[test]
    fn running_with_last_good_allows_proxy() {
        let k = running_machine();
        assert_eq!(k.state(), KernelState::Running);
        assert!(k.last_good_valid());
        assert_eq!(k.last_good(), Some("v0001"));
        assert!(k.proxy_allowed());
        assert!(k.require_proxy_allowed("enable tun").is_ok());
    }

    #[test]
    fn running_without_valid_last_good_forbids_proxy() {
        let mut k = KernelMachine::new();
        k.transition(KernelState::Starting).unwrap();
        k.transition(KernelState::Verifying).unwrap();
        // Confirm without last_good via plain transition.
        k.transition(KernelState::Running).unwrap();
        assert_eq!(k.state(), KernelState::Running);
        assert!(!k.last_good_valid());
        assert!(!k.proxy_allowed());
        assert!(k.require_proxy_allowed("enable system proxy").is_err());

        // Clearing last_good later also revokes the permission.
        k.set_last_good(Some("v0002"));
        assert!(k.proxy_allowed());
        k.set_last_good(None);
        assert!(!k.proxy_allowed());
    }

    #[test]
    fn invalid_transitions_are_rejected_and_state_unchanged() {
        let mut k = KernelMachine::new();
        let err = k.transition(KernelState::Running).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTransition { .. }));
        assert_eq!(k.state(), KernelState::Stopped);

        let mut k = running_machine();
        assert!(k.transition(KernelState::Verifying).is_err());
        assert_eq!(k.state(), KernelState::Running);

        // self transition is rejected
        assert!(k.transition(KernelState::Running).is_err());
    }

    #[test]
    fn reload_and_failure_paths() {
        let mut k = running_machine();
        k.transition(KernelState::Reloading).unwrap();
        assert!(!k.proxy_allowed());
        k.transition(KernelState::Verifying).unwrap();
        k.confirm_running("v0002").unwrap();
        assert!(k.proxy_allowed());

        // verification failure → RollingBack → Running (old version re-verified)
        k.transition(KernelState::Reloading).unwrap();
        k.transition(KernelState::RollingBack).unwrap();
        k.transition(KernelState::Running).unwrap();
        assert!(k.proxy_allowed());

        // hard failure → Failed → restart path
        k.transition(KernelState::Failed).unwrap();
        assert!(!k.proxy_allowed());
        k.transition(KernelState::Starting).unwrap();
        k.transition(KernelState::Verifying).unwrap();
        k.confirm_running("v0001").unwrap();
        assert!(k.proxy_allowed());
    }

    #[test]
    fn any_state_can_shutdown_to_stopped() {
        let mut k = running_machine();
        k.transition(KernelState::Stopped).unwrap();
        assert_eq!(k.state(), KernelState::Stopped);
        assert!(!k.proxy_allowed());

        let mut k = KernelMachine::new();
        k.transition(KernelState::Starting).unwrap();
        k.transition(KernelState::Failed).unwrap();
        k.transition(KernelState::Stopped).unwrap();
        assert_eq!(k.state(), KernelState::Stopped);
    }

    #[test]
    fn plan_orders_restore_before_enable() {
        use ModeAction::*;
        use ProxyMode::*;
        assert_eq!(SystemProxy.with_switch(Tun, true), Both);
        assert_eq!(Both.with_switch(SystemProxy, false), Tun);
        assert_eq!(Both.with_switch(Tun, false), SystemProxy);
        assert_eq!(plan_mode_transition(Tun, Both), vec![EnableSystemProxy]);
        assert_eq!(plan_mode_transition(Both, Tun), vec![RestoreSystemProxy]);
        assert_eq!(plan_mode_transition(Both, SystemProxy), vec![RestoreSystemProxy, StopTun, EnableSystemProxy]);
        assert_eq!(plan_mode_transition(Direct, SystemProxy), vec![EnableSystemProxy]);
        assert_eq!(plan_mode_transition(Direct, Tun), vec![EnableTun]);
        assert_eq!(plan_mode_transition(SystemProxy, Direct), vec![RestoreSystemProxy]);
        assert_eq!(plan_mode_transition(Tun, Direct), vec![StopTun]);
        assert_eq!(
            plan_mode_transition(SystemProxy, Tun),
            vec![RestoreSystemProxy, EnableTun]
        );
        assert_eq!(
            plan_mode_transition(Tun, SystemProxy),
            vec![StopTun, EnableSystemProxy]
        );
        assert!(plan_mode_transition(Tun, Tun).is_empty());
        assert!(plan_mode_transition(Direct, Direct).is_empty());
    }

    #[test]
    fn mode_transition_requires_proxy_allowed_kernel() {
        let k = KernelMachine::new(); // Stopped, no last_good
        let mut m = ModeMachine::new();
        assert!(m.begin_transition(ProxyMode::SystemProxy, &k).is_err());
        assert!(m.begin_transition(ProxyMode::Tun, &k).is_err());
        // Direct is always allowed (no-op plan) but must still be finished.
        let plan = m.begin_transition(ProxyMode::Direct, &k).unwrap();
        assert!(plan.is_empty());
        assert_eq!(m.finish_transition(&k).unwrap(), ProxyMode::Direct);
    }

    #[test]
    fn mode_lifecycle_system_proxy_then_tun() {
        let k = running_machine();
        let mut m = ModeMachine::new();

        let plan = m.begin_transition(ProxyMode::SystemProxy, &k).unwrap();
        assert_eq!(plan, vec![ModeAction::EnableSystemProxy]);
        assert_eq!(m.pending(), Some(ProxyMode::SystemProxy));
        // In-flight: cannot start another transition.
        assert!(m.begin_transition(ProxyMode::Tun, &k).is_err());
        assert_eq!(m.finish_transition(&k).unwrap(), ProxyMode::SystemProxy);

        let plan = m.begin_transition(ProxyMode::Tun, &k).unwrap();
        assert_eq!(plan, vec![ModeAction::RestoreSystemProxy, ModeAction::EnableTun]);
        assert_eq!(m.finish_transition(&k).unwrap(), ProxyMode::Tun);
        assert_eq!(m.mode(), ProxyMode::Tun);

        // Tun → Direct
        let plan = m.begin_transition(ProxyMode::Direct, &k).unwrap();
        assert_eq!(plan, vec![ModeAction::StopTun]);
        assert_eq!(m.finish_transition(&k).unwrap(), ProxyMode::Direct);
        assert_eq!(m.pending(), None);
    }

    #[test]
    fn abort_transition_keeps_previous_mode() {
        let k = running_machine();
        let mut m = ModeMachine::new();
        m.begin_transition(ProxyMode::SystemProxy, &k).unwrap();
        m.finish_transition(&k).unwrap();
        m.begin_transition(ProxyMode::Tun, &k).unwrap();
        m.abort_transition();
        assert_eq!(m.pending(), None);
        assert_eq!(m.mode(), ProxyMode::SystemProxy);
    }

    #[test]
    fn kernel_loss_mid_flight_converges_to_direct() {
        let mut k = running_machine();
        let mut m = ModeMachine::new();
        m.begin_transition(ProxyMode::SystemProxy, &k).unwrap();
        m.finish_transition(&k).unwrap();
        assert_eq!(m.mode(), ProxyMode::SystemProxy);

        // Kernel crashes → Failed: proxy_allowed is false.
        k.transition(KernelState::Failed).unwrap();
        assert_eq!(m.on_kernel_state(&k), Some(ProxyMode::Direct));
        m.force_direct();
        assert_eq!(m.mode(), ProxyMode::Direct);

        // Finishing an in-flight proxy transition after the kernel degraded also converges.
        let k2 = running_machine();
        m.begin_transition(ProxyMode::Tun, &k2).unwrap();
        let mut k3 = k2.clone();
        k3.transition(KernelState::Failed).unwrap();
        assert_eq!(m.finish_transition(&k3).unwrap(), ProxyMode::Direct);
    }

    #[test]
    fn status_snapshot_reflects_machines() {
        let mut k = running_machine();
        let m = ModeMachine::new();
        let s = CoreStatus::from_machines(&k, &m);
        assert_eq!(s.kernel_state, KernelState::Running);
        assert_eq!(s.mode, ProxyMode::Direct);
        assert!(s.proxy_allowed);
        assert!(s.last_good_valid);
        assert_eq!(s.last_good.as_deref(), Some("v0001"));

        k.transition(KernelState::Reloading).unwrap();
        let s = CoreStatus::from_machines(&k, &m);
        assert!(!s.proxy_allowed);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"reloading\""));
        assert!(json.contains("\"direct\""));
    }

    #[test]
    fn fail_from_any_state_clears_last_good_and_enters_failed() {
        // From Running.
        let mut k = running_machine();
        assert!(k.proxy_allowed());
        k.fail();
        assert_eq!(k.state(), KernelState::Failed);
        assert!(!k.last_good_valid());
        assert!(k.last_good().is_none());
        assert!(!k.proxy_allowed());

        // From Stopped (the rollback path: kernel stopped, then Failed).
        let mut k = KernelMachine::new();
        k.transition(KernelState::Starting).unwrap();
        k.transition(KernelState::Verifying).unwrap();
        k.confirm_running("v0001").unwrap();
        k.transition(KernelState::Stopped).unwrap();
        assert!(k.transition(KernelState::Failed).is_err(), "Stopped → Failed is not a legal transition");
        k.fail();
        assert_eq!(k.state(), KernelState::Failed);
        assert!(!k.last_good_valid());
        // A failed machine can still restart (Failed → Starting).
        k.transition(KernelState::Starting).unwrap();
    }
}
