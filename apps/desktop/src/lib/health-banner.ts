/**
 * Health banner state machine (pure, no runes / IPC).
 *
 * Two independent producers share the single `health` banner:
 * - `status` poll failures ("无法读取内核状态：…") — replaced/cleared by later status polls.
 * - `kernel_health_check` warnings (e.g. remote rule-set temporarily unavailable).
 *
 * For health-check warnings:
 * - Repeated identical warnings in the same continuous episode are deduplicated,
 *   and once acknowledged ("知道了") they stay hidden without triggering extra
 *   status/profile refreshes.
 * - A *new* message, a relapse after recovery (`null`), or a kernel / active
 *   profile switch clears acknowledgement and surfaces the warning again.
 * - Stale / out-of-order responses and responses arriving after dismiss or a
 *   context switch are ignored via monotonic request tokens.
 */
export const RULE_PROVIDER_WARNING_KEY = 'rule-providers-uninitialized';

export function healthWarningKey(msg: string): string {
  return /^有\s*\d+\s*个在线规则集尚未加载/.test(msg)
    ? RULE_PROVIDER_WARNING_KEY
    : msg;
}

export interface HealthAlertState {
  visible: string | null;
  source: 'check' | 'status' | null;
  /** Monotonic id of the latest health-check request / invalidation event. */
  req: number;
  /** Message (or category key) acknowledged by the user in the current continuous problem episode. */
  acked: string | null;
  /** True while the latest applied health-check response reported a problem. */
  probeActive: boolean;
}

export function initialHealthAlertState(): HealthAlertState {
  return {
    visible: null,
    source: null,
    req: 0,
    acked: null,
    probeActive: false,
  };
}

/** Result of the periodic `coreStatus` poll; never touches an active check warning on success. */
export function applyStatusPoll(
  state: HealthAlertState,
  errorText: string | null,
): HealthAlertState {
  if (errorText !== null) {
    // A persistent kernel-health warning (or its acknowledgement) takes
    // precedence over transient status-poll errors so banners don't flap.
    if (state.probeActive) return state;
    if (state.source === 'status' && state.visible === errorText) return state;
    return { ...state, visible: errorText, source: 'status' };
  }
  if (state.source === 'status' && state.visible !== null) {
    return { ...state, visible: null, source: null };
  }
  return state;
}

export function beginHealthCheck(state: HealthAlertState): { state: HealthAlertState; req: number } {
  const req = state.req + 1;
  return { state: { ...state, req }, req };
}

export function applyHealthCheckResult(
  state: HealthAlertState,
  req: number,
  msg: string | null,
): { state: HealthAlertState; refresh: boolean } {
  // Drop responses from before a dismiss / context change, or superseded requests.
  if (req !== state.req) return { state, refresh: false };

  if (msg !== null) {
    const key = healthWarningKey(msg);
    const ackedInEpisode =
      state.acked === key && (state.probeActive || key === RULE_PROVIDER_WARNING_KEY);
    if (ackedInEpisode) {
      return { state: { ...state, probeActive: true }, refresh: false };
    }
    const alreadyShownSameKey =
      state.source === 'check' &&
      state.visible !== null &&
      healthWarningKey(state.visible) === key;
    return {
      state: {
        ...state,
        visible: msg,
        source: 'check',
        acked: null,
        probeActive: true,
      },
      refresh: !alreadyShownSameKey,
    };
  }

  // Healthy / recovered: forget acknowledgement so a future relapse alerts again.
  const next: HealthAlertState = { ...state, probeActive: false, acked: null };
  if (state.source === 'check' && state.visible !== null) {
    return { state: { ...next, visible: null, source: null }, refresh: false };
  }
  return { state: next, refresh: false };
}

/** User clicked 「知道了」. */
export function dismissHealthAlert(state: HealthAlertState): HealthAlertState {
  const isCheckBanner = state.source === 'check';
  return {
    ...state,
    visible: null,
    source: null,
    req: state.req + 1, // invalidate any in-flight health check
    acked:
      isCheckBanner && state.visible !== null
        ? healthWarningKey(state.visible)
        : state.acked,
    probeActive: isCheckBanner && state.visible !== null ? true : state.probeActive,
  };
}

/** Sync persisted rule-provider warning acknowledgement for the active profile. */
export function hydrateRuleWarningAck(
  state: HealthAlertState,
  dismissed: boolean,
): HealthAlertState {
  if (dismissed && state.visible === null) {
    return { ...state, acked: RULE_PROVIDER_WARNING_KEY };
  }
  if (!dismissed && state.acked === RULE_PROVIDER_WARNING_KEY) {
    return { ...state, acked: null };
  }
  return state;
}

/**
 * Context changed (kernel restarted / switched profile / stopped polling).
 * - `clearAcked`: reset user acknowledgement so a persisting problem can re-notify.
 * - `clearVisible`: also hide a currently shown check banner (used on profile switch).
 */
export function resetHealthContext(
  state: HealthAlertState,
  opts: { clearAcked: boolean; clearVisible: boolean },
): HealthAlertState {
  const next: HealthAlertState = {
    ...state,
    req: state.req + 1,
  };
  if (opts.clearAcked) {
    next.acked = null;
    next.probeActive = false;
  }
  if (opts.clearVisible && state.source === 'check') {
    next.visible = null;
    next.source = null;
  }
  return next;
}
