// Shared reactive app state + polling. Uses Svelte 5 runes (`.svelte.ts`).

import * as api from './ipc';
import { GLOBAL_GROUP, groupProbeTargets, resolveOutbound } from './outbound';
import type { NodeSortMode } from './outbound';
import { stripFlagEmoji } from './flags';
import { ProxySwitchCoordinator } from './proxy-switch';
import { failedCheckSnapshot, shouldPollAppUpdateStatus } from './update-flow';
import { theme } from './theme.svelte';
import {
  canProbeProxyEgress,
  createProfileActions,
  isProxyEngaged,
  pickKernelStartProfile,
} from './profile-lifecycle';
import type { ProfileActions } from './profile-lifecycle';
import {
  applyHealthCheckResult,
  applyStatusPoll,
  beginHealthCheck,
  dismissHealthAlert,
  healthWarningKey,
  hydrateRuleWarningAck,
  initialHealthAlertState,
  resetHealthContext as resetHealthAlertContext,
  RULE_PROVIDER_WARNING_KEY,
} from './health-banner';
import type { HealthAlertState } from './health-banner';
import {
  defaultServicePrefs,
  MAX_PINNED_SERVICES,
  normalizeServiceUrl,
  resolvePinnedServices,
  resolveVisibleServices,
  sanitizeServicePrefs,
} from './services';
import type { ServicePrefs } from './services';
import type {
  AppInfo,
  AppPrefs,
  ConnectionEntry,
  CoreStatus,
  EgressInfo,
  LogLine,
  ProfileSummary,
  ProxyMap,
  ProxyPreview,
  RuleMode,
  RuntimeMetrics,
  TrafficPoint,
  TrafficStats,
  UpdateReport,
} from './ipc';

export interface ToastBadge {
  label: string;
  ok: boolean;
  title?: string;
}

export interface Toast {
  kind: 'ok' | 'err' | 'info';
  text: string;
  detail?: string;
  badges?: ToastBadge[];
  durationMs: number;
  id: number;
}

export type ConfirmTone = 'danger' | 'warn' | 'primary';

export interface ConfirmOptions {
  title: string;
  message: string;
  detail?: string;
  confirmText?: string;
  cancelText?: string;
  tone?: ConfirmTone;
  icon?: string;
}

export interface ConfirmDialogState extends ConfirmOptions {
  id: number;
  tone: ConfirmTone;
  icon: string;
  confirmText: string;
  cancelText: string;
}

export type Tab = 'dashboard' | 'proxies' | 'profiles' | 'traffic' | 'logs' | 'settings';

/**
 * Right-hand slide-over opened from the dashboard. `proxies` focuses one
 * strategy group (the rest stay collapsed); `profiles` offers quick
 * subscription switching, refresh and import without leaving the dashboard.
 */
export type DrawerState =
  | { kind: 'proxies'; group: string | null }
  | { kind: 'profiles'; mode?: 'switch' | 'info' }
  | { kind: 'services' }
  | { kind: 'memory' };

export interface MemorySample {
  ts: number;
  app: number;
  kernel: number;
  total: number;
}

const SERVICES_PREFS_KEY = 'aether-clash-services-v1';
const MEMORY_HISTORY_LIMIT = 60;

function loadServicePrefs(): ServicePrefs {
  try {
    const raw = localStorage.getItem(SERVICES_PREFS_KEY);
    if (!raw) return defaultServicePrefs();
    return sanitizeServicePrefs(JSON.parse(raw));
  } catch {
    return defaultServicePrefs();
  }
}

/**
 * Dashboard tiles (id = stable key, label = shown in the editor).
 * `span` is how many of the 12 grid columns the tile occupies
 * (3 = quarter, 5 / 7 = the bottom row, 6 = half); `tall` tiles span the two
 * bottom rows so the dashboard fills the window without a black hole below.
 *
 * DIY cards are extra tiles the user adds from the card library. They start
 * **hidden** (see `DEFAULT_DASH_HIDDEN`) so a fresh dashboard keeps the
 * designed layout until the user opts in.
 */
export const DASH_CARDS = [
  // Row 1 (6 + 3 + 3): hero command card + split upload / download tracks
  { id: 'status', label: '连接指挥', span: 6, tall: false, diy: false },
  { id: 'upload', label: '上传速率', span: 3, tall: false, diy: false },
  { id: 'download', label: '下载速率', span: 3, tall: false, diy: false },
  // Row 2 (6 + 3 + 3): outbound mode strip + system proxy / TUN switches
  { id: 'outbound', label: '出站模式', span: 6, tall: false, diy: false },
  { id: 'sysproxy', label: '系统代理', span: 3, tall: false, diy: false },
  { id: 'tun', label: '虚拟网卡', span: 3, tall: false, diy: false },
  // Row 3 (3 + 3 + 3 + 3): network, subscription quota, services, memory
  { id: 'lanip', label: '内网与端口', span: 3, tall: false, diy: false },
  { id: 'config', label: '配置与流量', span: 3, tall: false, diy: false },
  { id: 'services', label: '服务连通性', span: 3, tall: false, diy: false },
  { id: 'memory', label: '内存信息', span: 3, tall: false, diy: false },
  // Row 4 (7 + 5): matched-height live connections + strategy groups
  { id: 'connections', label: '实时连接', span: 7, tall: false, diy: false },
  { id: 'groups', label: '策略组', span: 5, tall: false, diy: false },
  // Optional / DIY cards (hidden by default, user can add them from the card library)
  { id: 'traffic', label: '实时流量（双轨）', span: 6, tall: false, diy: true },
  { id: 'system', label: '系统与网络（合并）', span: 5, tall: false, diy: true },
  { id: 'today', label: '今日流量', span: 3, tall: false, diy: true },
  { id: 'week', label: '近 7 天流量', span: 6, tall: false, diy: true },
  { id: 'top_rank', label: '流量排行', span: 6, tall: false, diy: true },
  { id: 'quick_speed', label: '快捷测速', span: 3, tall: false, diy: true },
  { id: 'kernel_info', label: '内核与版本', span: 3, tall: false, diy: true },
  { id: 'quick_actions', label: '快捷操作', span: 3, tall: false, diy: true },
  { id: 'mini_logs', label: '实时日志', span: 6, tall: false, diy: true },
  { id: 'uptime', label: '运行计时', span: 3, tall: false, diy: true },
] as const;

export type DashCardId = (typeof DASH_CARDS)[number]['id'];

/** Grid columns a tile spans (12-column Bento grid; see `.bento` in app.css). */
export function dashCardSpan(id: DashCardId): number {
  return DASH_CARDS.find((c) => c.id === id)?.span ?? 3;
}

/** `true` when the tile spans the two bottom rows (the connection table). */
export function dashCardTall(id: DashCardId): boolean {
  return DASH_CARDS.find((c) => c.id === id)?.tall ?? false;
}

export interface DashCardSize {
  span: number;
  tall: boolean;
  height?: number;
}

/** Narrowest / widest a tile may be resized to (12-column Bento grid). */
export const DASH_SPAN_MIN = 3;
export const DASH_SPAN_MAX = 12;
export const DASH_HEIGHT_MIN = 58;
export const DASH_HEIGHT_MAX = 640;

const DASH_KEY = 'aether-clash-dash-layout';
const NODE_SORT_KEY = 'aether-clash-node-sort';
const PROXY_DELAYS_KEY = 'aether-clash-proxy-delays-v1';
const PROXY_DELAYS_TTL_MS = 30 * 60_000;
const EGRESS_SYNC_KEY = 'aether-clash-egress-v1';
const EGRESS_SYNC_TTL_MS = 10 * 60_000;
/**
 * Current layout schema.
 * 4 → 5: the DIY cards arrived.
 * 5 → 6: balanced 4-row Bento layout (6+3+3 / 6+3+3 / 3+3+3+3 / 7+5).
 */
const DASH_VERSION = 6;
const DEFAULT_DASH_ORDER: DashCardId[] = DASH_CARDS.map((c) => c.id);
/** DIY cards start hidden; the user adds them from the card library. */
const DEFAULT_DASH_HIDDEN: DashCardId[] = DASH_CARDS.filter((c) => c.diy).map((c) => c.id);

/**
 * Schema 3 (the 4-card-per-row grid) → current (hero + dual-track traffic).
 * Several old tiles were merged, so the saved *order* is dropped, but the
 * user's *hidden* choices are carried over: a new tile stays hidden when every
 * old tile that fed into it was hidden.
 */
function migrateDashLayout(v: number, hidden: string[]): DashCardId[] | null {
  if (v !== 3) return null;
  const sourcesOf: Partial<Record<DashCardId, string[]>> = {
    status: ['status', 'outbound'],
    traffic: ['upload', 'download'],
    sysproxy: ['sysproxy'],
    tun: ['tun'],
    services: ['services'],
    config: ['config'],
    connections: ['connections'],
    groups: ['groups'],
    system: ['lanip', 'memory'],
  };
  const hiddenSet = new Set(hidden);
  return (Object.entries(sourcesOf) as [DashCardId, string[]][])
    .filter(([, sources]) => sources.every((src) => hiddenSet.has(src)))
    .map(([id]) => id);
}

/** Keep only the sizes that describe a known card with a usable span / height. */
function sanitizeDashSizes(
  raw: Record<string, { span: number; tall: boolean; height?: number }> | undefined,
  valid: Set<string>,
): Partial<Record<DashCardId, DashCardSize>> {
  const out: Partial<Record<DashCardId, DashCardSize>> = {};
  if (!raw || typeof raw !== 'object') return out;
  for (const [id, size] of Object.entries(raw)) {
    if (!valid.has(id) || !size || typeof size !== 'object') continue;
    const span = Number(size.span);
    if (!Number.isInteger(span) || span < DASH_SPAN_MIN || span > DASH_SPAN_MAX) continue;
    const entry: DashCardSize = { span, tall: size.tall === true };
    if (size.height !== undefined) {
      const h = Number(size.height);
      if (Number.isFinite(h) && h >= DASH_HEIGHT_MIN && h <= DASH_HEIGHT_MAX) {
        entry.height = Math.round(h);
        entry.tall = false;
      }
    }
    out[id as DashCardId] = entry;
  }
  return out;
}

/** Single poll cadence: status + traffic + metrics + proxies in one tick. */
const POLL_INTERVAL_MS = 2000;
/** The health probe runs every Nth tick (≈ 4 s). */
const HEALTH_EVERY_TICKS = 2;
/** Traffic statistics refresh every Nth tick (≈ 8 s). */
const STATS_EVERY_TICKS = 4;
/** Delay before retrying an exit that did not answer. */
const EGRESS_RETRY_MS = 10_000;
/** Minimum gap between probes when the exit itself changed. */
const EGRESS_MIN_GAP_MS = 1_500;

class AppStore {
  info = $state<AppInfo | null>(null);
  status = $state<CoreStatus | null>(null);
  profiles = $state<ProfileSummary[]>([]);
  ruleMode = $state<RuleMode>('rule');
  busy = $state<string | null>(null);
  /** Labels of the actions currently in flight (oldest first). */
  private busyStack: string[] = [];
  /** Label of the kernel / proxy state change in flight, if any. */
  private exclusiveBusy: string | null = null;
  /**
   * `true` while the backend is switching the proxy mode on its own thread
   * (tray menu, launch-time restore) or the mode machine has a pending
   * transition. Polled with the status; the UI must not start another kernel /
   * proxy operation while it holds.
   */
  backendSwitching = $state(false);
  toast = $state<Toast | null>(null);
  confirmDialog = $state<ConfirmDialogState | null>(null);
  private confirmSeq = 0;
  private confirmResolver: ((ok: boolean) => void) | null = null;
  health = $state<string | null>(null);
  /** Banner de-duplication / acknowledgement state (see `health-banner.ts`). */
  private healthAlert: HealthAlertState = initialHealthAlertState();
  traffic = $state<TrafficPoint[]>([]);
  logs = $state<LogLine[]>([]);
  connections = $state<ConnectionEntry[]>([]);
  lastReport = $state<UpdateReport | null>(null);
  metrics = $state<RuntimeMetrics | null>(null);
  memoryHistory = $state<MemorySample[]>([]);
  servicePrefs = $state<ServicePrefs>(loadServicePrefs());
  serviceResults = $state<Record<string, { key: string; ms: number; checkedAt: number }>>({});
  serviceTestingIds = $state<Record<string, boolean>>({});
  serviceBatchTesting = $state(false);
  private serviceSeq = 0;
  private serviceAutoKey = '';
  visibleServices = $derived(resolveVisibleServices(this.servicePrefs));
  pinnedServices = $derived(resolvePinnedServices(this.servicePrefs));
  proxies = $state<ProxyMap>({});
  proxyDelays = $state<Record<string, number>>({});
  testingProxyGroups = $state<Record<string, boolean>>({});
  private autoTestedGroups = new Set<string>();
  nodeSortMode = $state<NodeSortMode>('default');
  proxyPreview = $state<ProxyPreview | null>(null);
  proxyPreviewId = $state<string | null>(null);
  proxyPreviewError = $state<string | null>(null);
  private previewKey: string | null = null;
  private previewSequence = 0;
  private profilesSequence = 0;
  proxyCatalog = $derived(this.kernelIsRunning() && Object.keys(this.proxies).length
    ? this.proxies
    : this.proxyPreview?.proxies ?? {});
  tab = $state<Tab>('dashboard');
  /** Cumulative session totals (derived from the traffic ring, not fake). */
  totalUp = $state(0);
  totalDown = $state(0);
  /** Dashboard card visibility + order (editable via the ✎ button). */
  dashOrder = $state<DashCardId[]>([...DEFAULT_DASH_ORDER]);
  dashHidden = $state<DashCardId[]>([...DEFAULT_DASH_HIDDEN]);
  dashEditing = $state(false);
  /** Custom sizes for each card (persisted). */
  dashSizes = $state<Partial<Record<DashCardId, DashCardSize>>>({});
  /** Card library dialog visibility. */
  dashLibraryOpen = $state(false);
  /** Drag-and-drop state: the card being dragged / the card it would land on. */
  dashDragging = $state<DashCardId | null>(null);
  dashDragOver = $state<DashCardId | null>(null);
  /** Quick appearance popover visibility (header palette button). */
  appearanceOpen = $state(false);
  /** Shared node-switch coordinator across 代理 page and dashboard drawer. */
  readonly proxySwitch = new ProxySwitchCoordinator({
    session: () => this.sessionId,
    select: (group, name) => this.runVoid('切换节点', () => api.selectProxy(group, name)),
    list: () => api.listProxies(),
  });

  /** Slide-over drawer opened from the dashboard (null = closed). */
  drawer = $state<DrawerState | null>(null);
  /** Launch preferences (auto start kernel / restore last mode). */
  prefs = $state<AppPrefs | null>(null);
  /** In-app update state (GitHub Releases). */
  appUpdate = $state<api.AppUpdateSnapshot | null>(null);
  updateModalOpen = $state(false);
  /** mihomo kernel version & auto-update state (GitHub Releases). */
  kernelInfo = $state<api.KernelVersionInfo | null>(null);
  kernelUpdate = $state<api.KernelUpdateInfo | null>(null);
  kernelChecking = $state(false);
  kernelUpdating = $state(false);
  kernelUpdateError = $state<string | null>(null);
  kernelUpdateModalOpen = $state(false);
  private updatePollTimer: ReturnType<typeof setTimeout> | null = null;
  private autoUpdateTimer: ReturnType<typeof setTimeout> | null = null;
  private autoKernelUpdateTimer: ReturnType<typeof setTimeout> | null = null;
  private onlineUpdateRetryTimer: ReturnType<typeof setTimeout> | null = null;
  updateStartupPromptPending = true;
  kernelStartupPromptPending = true;
  private appUpdateSeq = 0;
  private appUpdateCheckPromise: Promise<api.AppUpdateSnapshot | null> | null = null;
  private kernelCheckPromise: Promise<api.KernelUpdateInfo | null> | null = null;
  private appDownloadStarting = false;
  private appApplyStarting = false;
  private appUpdatePollToken = 0;
  /** Persistent traffic statistics for the 流量统计 page. */
  stats = $state<TrafficStats | null>(null);
  /** Public egress IP + geo (null until the first probe answers). */
  egress = $state<EgressInfo | null>(null);
  /** `true` while an egress IP probe is currently in flight (visual shimmer). */
  egressProbing = $state(false);
  /** `true` once a probe for the current exit failed/timed out (suppresses retry shimmer). */
  egressFailed = $state(false);
  /**
   * Kernel session counter: bumped every time a new kernel process starts
   * (stopped → running, or a re-apply that restarts it). Anything cached per
   * session (service delays, egress IP) must be discarded when it changes — a
   * restart can select the *same* node name.
   */
  sessionId = $state(0);
  /** Group the 代理 page should scroll to and expand (set by the dashboard). */
  focusGroup = $state<string | null>(null);
  /** Egress probes currently running (a stale one may overlap a current one). */
  private egressInFlight = 0;
  /** Egress probes that should show the Hero shimmer skeleton. */
  private egressVisualInFlight = 0;
  /** Key the displayed `egress` belongs to (`''` when nothing is shown). */
  private egressKeyShown = '';
  /** Last key seen by `refreshEgress` (to detect that the exit changed). */
  private egressKeySeen = '';
  /** Key of the newest probe that was started. */
  private egressKeyProbed = '';
  private egressProbedAt = 0;
  private storageHandler: ((e: StorageEvent) => void) | null = null;
  private pollSurface: 'main' | 'floating-collapsed' | 'floating-expanded' = 'main';

  setPollSurface(surface: 'main' | 'floating-collapsed' | 'floating-expanded'): void {
    this.pollSurface = surface;
  }

  /** Append a live 1 Hz traffic sample pushed from Rust (`aether://traffic`). */
  pushLiveTraffic(point: TrafficPoint): void {
    if (!this.kernelIsRunning()) return;
    const next =
      this.traffic.length >= 60
        ? [...this.traffic.slice(-59), point]
        : [...this.traffic, point];
    this.traffic = next;
    this.totalUp = next.reduce((a, p) => a + p.up, 0);
    this.totalDown = next.reduce((a, p) => a + p.down, 0);
  }

  private readSharedEgress(): boolean {
    if (!canProbeProxyEgress(this.status, this.ruleMode)) return false;
    try {
      const raw = localStorage.getItem(EGRESS_SYNC_KEY);
      if (!raw) return false;
      const parsed = JSON.parse(raw) as {
        key?: string;
        ts?: number;
        info?: EgressInfo;
      };
      if (typeof parsed.ts !== 'number' || Date.now() - parsed.ts >= EGRESS_SYNC_TTL_MS) {
        return false;
      }
      const key = this.egressKey();
      if (!parsed.key || parsed.key !== key || !parsed.info?.ip) return false;
      this.egress = parsed.info;
      this.egressKeyShown = key;
      this.egressKeySeen = key;
      this.egressFailed = false;
      return true;
    } catch {
      return false;
    }
  }

  private persistSharedEgress(key: string, info: EgressInfo): void {
    try {
      localStorage.setItem(
        EGRESS_SYNC_KEY,
        JSON.stringify({ key, ts: Date.now(), info }),
      );
    } catch {
      /* ignore storage errors */
    }
  }

  private readSharedSortMode(): void {
    try {
      const saved = localStorage.getItem(NODE_SORT_KEY);
      if (
        (saved === 'default' || saved === 'delay' || saved === 'region') &&
        saved !== this.nodeSortMode
      ) {
        this.nodeSortMode = saved;
      }
    } catch {
      /* ignore unavailable storage */
    }
  }

  private delayKey(): string {
    const running = this.kernelIsRunning();
    const id = running ? this.profiles.find((profile) => profile.meta.active)?.meta.id : this.proxyPreviewId;
    const version = running ? this.status?.last_good : this.proxyPreview?.version;
    return id && version ? JSON.stringify([id, version]) : '';
  }

  private delayContext = '';
  private delayEpoch = 0;
  private delayTimes: Record<string, number> = {};

  delayMeasuredAt(name: string): number {
    return this.delayTimes[name] ?? 0;
  }

  private syncDelayContext(reset = false): void {
    const key = this.delayKey();
    if (!reset && key === this.delayContext) return;
    this.delayEpoch++;
    this.testingProxyGroups = {};
    this.autoTestedGroups.clear();
    if (key !== this.delayContext) {
      this.delayContext = key;
      this.proxyDelays = {};
      this.delayTimes = {};
      this.readSharedDelays();
    }
  }

  private readSharedDelays(): void {
    if (!this.delayContext) return;
    try {
      const raw = localStorage.getItem(PROXY_DELAYS_KEY + this.delayContext);
      if (!raw) return;
      const parsed = JSON.parse(raw) as {
        context?: string;
        times?: Record<string, number>;
        ts?: number;
        delays?: Record<string, unknown>;
      };
      if (typeof parsed.ts !== 'number' || Date.now() - parsed.ts >= PROXY_DELAYS_TTL_MS) return;
      if (parsed.context !== this.delayContext) return;
      if (!parsed.delays || typeof parsed.delays !== 'object') return;
      const valid: Record<string, number> = {};
      for (const [k, v] of Object.entries(parsed.delays)) {
        const time = parsed.times?.[k];
        if (typeof time !== 'number' || !Number.isFinite(time) || time <= this.delayMeasuredAt(k)) continue;
        if (Date.now() - time >= PROXY_DELAYS_TTL_MS || typeof v !== 'number' || !Number.isFinite(v)) continue;
        valid[k] = v;
        this.delayTimes[k] = time;
      }
      if (Object.keys(valid).length) this.proxyDelays = { ...this.proxyDelays, ...valid };
    } catch {
      /* ignore malformed or unavailable storage */
    }
  }

  private persistSharedDelays(): void {
    if (!this.delayContext) return;
    try {
      localStorage.setItem(
        PROXY_DELAYS_KEY + this.delayContext,
        JSON.stringify({
          context: this.delayContext,
          times: this.delayTimes,
          ts: Date.now(),
          delays: this.proxyDelays,
        }),
      );
    } catch {
      /* ignore storage quota/availability errors */
    }
  }

  /** Pull latest shared node sort mode, delays, egress & theme from localStorage. */
  syncSharedProxyState(): void {
    this.readSharedSortMode();
    theme.syncFromStorage();
    if (this.kernelIsRunning()) {
      this.readSharedDelays();
      this.readSharedEgress();
    }
  }

  initTheme(): void {
    theme.init();
    this.readSharedSortMode();
    if (!this.storageHandler && typeof window !== 'undefined') {
      this.storageHandler = (e: StorageEvent) => {
        if (e.key === NODE_SORT_KEY) {
          this.readSharedSortMode();
        } else if (e.key === PROXY_DELAYS_KEY + this.delayContext) {
          this.readSharedDelays();
        } else if (e.key === EGRESS_SYNC_KEY) {
          this.readSharedEgress();
        }
      };
      window.addEventListener('storage', this.storageHandler);
    }
  }

  setNodeSortMode(mode: NodeSortMode): void {
    this.nodeSortMode = mode;
    try {
      localStorage.setItem(NODE_SORT_KEY, mode);
    } catch {
      /* keep the current-session selection */
    }
  }

  disposeTheme(): void {
    if (this.storageHandler && typeof window !== 'undefined') {
      window.removeEventListener('storage', this.storageHandler);
      this.storageHandler = null;
    }
    theme.dispose();
  }

  /** Toggle light/dark quickly (auto → opposite of current). */
  toggleTheme(): void {
    theme.setMode(theme.resolved === 'dark' ? 'light' : 'dark');
  }

  loadDashLayout(): void {
    let raw: string | null = null;
    try {
      raw = localStorage.getItem(DASH_KEY);
    } catch {
      /* ignore */
    }
    if (!raw) return;
    try {
      const p = JSON.parse(raw) as {
        v?: number;
        order?: string[];
        hidden?: string[];
        sizes?: Record<string, { span: number; tall: boolean }>;
      };
      const valid = new Set<string>(DEFAULT_DASH_ORDER);
      const migrated = migrateDashLayout(p.v ?? 0, p.hidden ?? []);
      if (p.v === DASH_VERSION) {
        const order = (p.order ?? []).filter((x): x is DashCardId => valid.has(x));
        // Keep any newly added cards at the end.
        for (const id of DEFAULT_DASH_ORDER) if (!order.includes(id)) order.push(id);
        this.dashOrder = order;
        this.dashHidden = (p.hidden ?? []).filter((x): x is DashCardId => valid.has(x));
        this.dashSizes = sanitizeDashSizes(p.sizes, valid);
      } else if (p.v === 5 || p.v === 4) {
        // Migrate v4 / v5 into the balanced v6 4-row layout while keeping any
        // extra DIY cards the user explicitly enabled.
        const oldHidden = new Set((p.hidden ?? []).filter((x) => valid.has(x)));
        const keepVisibleDiy = new Set(
          DASH_CARDS.filter((c) => c.diy && !oldHidden.has(c.id)).map((c) => c.id),
        );
        // `traffic` and `system` were default cards in v5, now split into
        // `upload`/`download` and `lanip`/`memory`, so keep them hidden in v6.
        keepVisibleDiy.delete('traffic');
        keepVisibleDiy.delete('system');
        this.dashOrder = [...DEFAULT_DASH_ORDER];
        this.dashHidden = DEFAULT_DASH_HIDDEN.filter((id) => !keepVisibleDiy.has(id));
        this.dashSizes = {};
        this.saveDashLayout();
      } else if (migrated) {
        // Merged layout: default order, hidden choices preserved.
        this.dashOrder = [...DEFAULT_DASH_ORDER];
        const hidden = new Set(migrated.filter((x) => valid.has(x)));
        for (const id of DEFAULT_DASH_HIDDEN) hidden.add(id);
        this.dashHidden = [...hidden];
        this.dashSizes = {};
      }
    } catch {
      /* corrupt → defaults */
    }
  }

  private saveDashLayout(): void {
    try {
      localStorage.setItem(
        DASH_KEY,
        JSON.stringify({
          v: DASH_VERSION,
          order: this.dashOrder,
          hidden: this.dashHidden,
          sizes: this.dashSizes,
        }),
      );
    } catch {
      /* ignore */
    }
  }

  /**
   * Move a card one step up/down **in the visible list**. Hidden cards keep
   * their slots: only the two visible cards swap positions inside `dashOrder`,
   * so what the user sees moves and what is persisted matches it (no "clicked
   * 上移, nothing happened" when the neighbour slot is hidden).
   */
  moveDashCard(id: DashCardId, dir: -1 | 1): void {
    const visible = this.dashOrder.filter((x) => !this.dashHidden.includes(x));
    const i = visible.indexOf(id);
    const j = i + dir;
    if (i < 0 || j < 0 || j >= visible.length) return;
    const a = this.dashOrder.indexOf(visible[i]);
    const b = this.dashOrder.indexOf(visible[j]);
    if (a < 0 || b < 0) return;
    const next = [...this.dashOrder];
    [next[a], next[b]] = [next[b], next[a]];
    this.dashOrder = next;
    this.saveDashLayout();
  }

  resetDashLayout(): void {
    this.dashOrder = [...DEFAULT_DASH_ORDER];
    this.dashHidden = [...DEFAULT_DASH_HIDDEN];
    this.dashSizes = {};
    this.dashEditing = false;
    this.dashDragging = null;
    this.dashDragOver = null;
    this.saveDashLayout();
  }

  /**
   * Drop `fromId` onto `toId`, reordering the **visible** cards.
   *
   * Hidden cards keep their slots (as in [`moveDashCard`]): the move is applied
   * to the visible subsequence and written back, so what the user sees is what
   * moves and what is persisted matches it.
   */
  moveDashCardTo(fromId: DashCardId, toId: DashCardId): void {
    if (fromId === toId) return;
    const visible = this.dashOrder.filter((x) => !this.dashHidden.includes(x));
    const from = visible.indexOf(fromId);
    const to = visible.indexOf(toId);
    if (from < 0 || to < 0) return;

    const reordered = [...visible];
    const [moved] = reordered.splice(from, 1);
    reordered.splice(to, 0, moved);
    let i = 0;
    this.dashOrder = this.dashOrder.map((id) =>
      this.dashHidden.includes(id) ? id : reordered[i++],
    );
    this.saveDashLayout();
  }

  /** Update the size of a card (span and optional explicit pixel height are clamped). */
  setDashCardSize(id: DashCardId, span: number, tall: boolean, height?: number | null): void {
    const wanted = Math.round(span);
    const clampedSpan = Number.isFinite(wanted)
      ? Math.max(DASH_SPAN_MIN, Math.min(DASH_SPAN_MAX, wanted))
      : DASH_SPAN_MIN;
    if (height != null && Number.isFinite(height)) {
      const clampedHeight = Math.max(DASH_HEIGHT_MIN, Math.min(DASH_HEIGHT_MAX, Math.round(height)));
      this.dashSizes[id] = { span: clampedSpan, tall: false, height: clampedHeight };
    } else {
      this.dashSizes[id] = { span: clampedSpan, tall };
    }
    this.saveDashLayout();
  }

  /** Get the custom pixel height of a card (`null` for auto / row-span height). */
  getDashCardHeight(id: DashCardId): number | null {
    return this.dashSizes[id]?.height ?? null;
  }

  /** Drop the custom size of a card (back to the designed one). */
  resetDashCardSize(id: DashCardId): void {
    if (!(id in this.dashSizes)) return;
    const next = { ...this.dashSizes };
    delete next[id];
    this.dashSizes = next;
    this.saveDashLayout();
  }

  /** Get the effective span of a card (custom or default). */
  getDashCardSpan(id: DashCardId): number {
    return this.dashSizes[id]?.span ?? dashCardSpan(id);
  }

  /** Get the effective tall flag of a card (custom or default). */
  isDashCardTall(id: DashCardId): boolean {
    return this.dashSizes[id]?.tall ?? dashCardTall(id);
  }

  /** Add a card from the library (or bring a hidden one back). */
  addDashCard(id: DashCardId): void {
    if (this.dashHidden.includes(id)) {
      this.dashHidden = this.dashHidden.filter((x) => x !== id);
      this.saveDashLayout();
    } else if (!this.dashOrder.includes(id)) {
      // Card not in order at all (a future card that shipped hidden)
      this.dashOrder = [...this.dashOrder, id];
      this.saveDashLayout();
    }
  }

  /** Remove a card from the dashboard (any card can be removed). */
  removeDashCard(id: DashCardId): void {
    if (!this.dashHidden.includes(id)) {
      this.dashHidden = [...this.dashHidden, id];
      this.saveDashLayout();
    }
  }

  go(tab: Tab, focusGroup?: string): void {
    // Navigating is a page-level action: drawers, popovers and dashboard edit
    // mode never survive switching to another menu item.
    if (this.confirmDialog) this.resolveConfirm(false);
    this.drawer = null;
    this.appearanceOpen = false;
    if (tab !== 'dashboard') {
      this.dashEditing = false;
      this.dashLibraryOpen = false;
      this.dashDragging = null;
      this.dashDragOver = null;
    }
    this.tab = tab;
    // Only meaningful for the 代理 page; never leak a stale target elsewhere.
    this.focusGroup = tab === 'proxies' ? (focusGroup ?? null) : null;
  }

  confirm(opts: ConfirmOptions): Promise<boolean> {
    if (this.confirmResolver) {
      const prev = this.confirmResolver;
      this.confirmResolver = null;
      prev(false);
    }
    const tone: ConfirmTone = opts.tone ?? 'primary';
    const icon = opts.icon ?? (tone === 'danger' ? 'trash' : tone === 'warn' ? 'alert' : 'info');
    this.confirmDialog = {
      id: ++this.confirmSeq,
      ...opts,
      tone,
      icon,
      confirmText: opts.confirmText ?? '确定',
      cancelText: opts.cancelText ?? '取消',
    };
    return new Promise<boolean>((resolve) => {
      this.confirmResolver = resolve;
    });
  }

  resolveConfirm(ok: boolean): void {
    const resolver = this.confirmResolver;
    this.confirmResolver = null;
    this.confirmDialog = null;
    resolver?.(ok);
  }

  /** Open the right-hand slide-over from the dashboard. */
  openDrawer(next: DrawerState): void {
    this.drawer = next;
  }

  closeDrawer(): void {
    this.drawer = null;
  }

  /** Hand the pending 代理 target to the page (it clears it once applied). */
  takeFocusGroup(): string | null {
    return this.focusGroup;
  }

  clearFocusGroup(): void {
    this.focusGroup = null;
  }

  private toastSeq = 0;
  private toastTimer: ReturnType<typeof setTimeout> | null = null;
  private toastRemainingMs = 0;
  private toastStartedAt = 0;
  /** Single poll loop (status + traffic + metrics + proxies), see `pollTick`. */
  private pollTimer: ReturnType<typeof setInterval> | null = null;
  private pollBusy = false;
  private pollTicks = 0;
  private started = false;
  /**
   * Per-source request sequence. Every `await` result is committed only when
   * no newer request for that source has been issued meanwhile, so a slow
   * response can never overwrite fresher state (e.g. rings cleared after the
   * kernel stopped).
   */
  private seq = {
    status: 0,
    traffic: 0,
    metrics: 0,
    proxies: 0,
    connections: 0,
    logs: 0,
    egress: 0,
    ruleMode: 0,
    backendSwitching: 0,
    prefs: 0,
  };

  /**
   * `true` only when the kernel is fully running and allowed to serve traffic.
   * `verifying` is not ready yet (proxy_allowed is false during verification).
   */
  kernelIsRunning(): boolean {
    return this.status?.kernel_state === 'running' && this.status.proxy_allowed !== false;
  }

  /** `true` when normal app traffic is actually proxied (kernel running + system proxy / TUN). */
  proxyEngaged(): boolean {
    return isProxyEngaged(this.status);
  }

  readonly profileActions: ProfileActions = createProfileActions({
    runExclusive: <T>(label: string, fn: () => Promise<T>) => this.runExclusive(label, fn),
    api: {
      saveProfile: api.saveProfile,
      importPasted: api.importPasted,
      refreshProfile: api.refreshProfile,
      refreshProfileMetadata: api.refreshProfileMetadata,
      switchProfile: api.switchProfile,
      reapplyProfile: api.reapplyProfile,
      syncLocalFile: api.syncLocalFile,
      adoptLocalProfile: api.adoptLocalProfile,
      removeProfile: api.removeProfile,
    },
    getProfiles: () => this.profiles,
    getStatus: () => this.status,
    refreshProfiles: () => this.refreshProfiles(),
    refreshStatus: () => this.refreshStatus(),
    notify: (kind, text, opts) => this.notify(kind, text, opts),
    setLastReport: (report) => {
      this.lastReport = report;
    },
  });

  /**
   * Forget everything that belongs to a kernel session (traffic ring, totals,
   * proxy map, live connections). Idempotent and allocation-free when already
   * empty, so the 2.5 s poll does not churn reactive state while the kernel is
   * stopped.
   */
  private dropSessionData(): void {
    this.seq.traffic += 1;
    this.seq.proxies += 1;
    this.seq.connections += 1;
    this.seq.ruleMode += 1;
    if (this.traffic.length) this.traffic = [];
    if (this.totalUp !== 0) this.totalUp = 0;
    if (this.totalDown !== 0) this.totalDown = 0;
    if (Object.keys(this.proxies).length) this.proxies = {};
    if (this.connections.length) this.connections = [];
    if (!isProxyEngaged(this.status)) {
      this.egress = null;
      this.egressKeyShown = '';
      this.egressKeySeen = '';
      this.seq.egress += 1;
    }
    this.egressFailed = false;
  }

  private seedDelaysFromProxies(map: ProxyMap): void {
    let next: Record<string, number> | null = null;
    for (const [name, entry] of Object.entries(map)) {
      if (name in this.proxyDelays) continue;
      const history = entry.history;
      if (!history?.length) continue;
      const latest = history[history.length - 1]?.delay;
      if (typeof latest === 'number' && latest > 0) {
        if (!next) next = { ...this.proxyDelays };
        next[name] = latest;
      }
    }
    if (next) this.proxyDelays = next;
  }

  setProxyDelay(name: string, ms: number): void {
    if (!this.kernelIsRunning()) return;
    this.mergeProxyDelays({ [name]: ms });
  }

  mergeProxyDelays(map: Record<string, number>): void {
    if (!Object.keys(map).length) return;
    this.readSharedDelays();
    const now = Date.now();
    for (const name of Object.keys(map)) this.delayTimes[name] = now;
    this.proxyDelays = { ...this.proxyDelays, ...map };
    this.persistSharedDelays();
  }

  async testNodeDelays(names: string[], silent = false): Promise<Record<string, number> | null> {
    this.syncDelayContext();
    const epoch = this.delayEpoch;
    const current = () => epoch === this.delayEpoch && this.delayContext === this.delayKey();
    if (!names.length) {
      if (!silent) this.notify('info', '当前没有可测速的节点');
      return null;
    }
    if (!this.kernelIsRunning()) {
      const id = this.proxyPreviewId;
      const version = this.proxyPreview?.version;
      if (!id || !version) return null;
      try {
        const map = await api.previewDelays(id, version, names);
        if (!current()) return null;
        this.mergeProxyDelays(map);
        return map;
      } catch (error) {
        if (current() && !silent) this.notify('err', '测速失败：' + String(error));
        return null;
      }
    }
    let cursor = 0;
    const map: Record<string, number> = {};
    const worker = async () => {
      while (current() && cursor < names.length) {
        const name = names[cursor++];
        const delay = await api.proxyDelay(name, 'https://www.gstatic.com/generate_204', api.DELAY_TIMEOUT_MS)
          .catch(() => -1);
        if (!current()) return;
        map[name] = delay;
        this.setProxyDelay(name, delay);
      }
    };
    await Promise.all(Array.from({ length: Math.min(names.length, 8) }, worker));
    return current() ? map : null;
  }

  async testProxyGroup(
    group: string,
    opts?: { silent?: boolean; auto?: boolean },
  ): Promise<Record<string, number> | null> {
    this.syncDelayContext();
    if (this.testingProxyGroups[group]) return null;
    const epoch = this.delayEpoch;
    this.autoTestedGroups.add(group);
    this.testingProxyGroups = { ...this.testingProxyGroups, [group]: true };
    try {
      const running = this.kernelIsRunning();
      const map = running
        ? await api.groupDelay(group, 'https://www.gstatic.com/generate_204', api.DELAY_TIMEOUT_MS)
        : await this.testNodeDelays(groupProbeTargets(this.proxyCatalog, group), opts?.silent);
      if (!map || epoch !== this.delayEpoch) return null;
      if (running) this.mergeProxyDelays(map);
      if (!opts?.silent) this.notify('ok', '已测速 ' + group + '（' + Object.keys(map).length + ' 个节点）');
      return map;
    } catch (error) {
      if (epoch === this.delayEpoch && !opts?.silent) this.notify('err', '整组测速失败：' + String(error));
      return null;
    } finally {
      if (epoch === this.delayEpoch) {
        const next = { ...this.testingProxyGroups };
        delete next[group];
        this.testingProxyGroups = next;
      }
    }
  }

  ensureGroupDelaysForSort(group: string): void {
    if (
      (!this.kernelIsRunning() && !this.proxyPreview?.version) ||
      this.nodeSortMode !== 'delay' ||
      this.autoTestedGroups.has(group) ||
      this.testingProxyGroups[group]
    ) {
      return;
    }
    if (!this.kernelIsRunning()) {
      const names = groupProbeTargets(this.proxyCatalog, group);
      if (names.every((name) => this.proxyDelays[name] !== undefined)) return;
    }
    void this.testProxyGroup(group, { silent: true, auto: true });
  }

  notify(
    kind: Toast['kind'],
    text: string,
    opts?: { detail?: string; badges?: ToastBadge[]; durationMs?: number },
  ): void {
    this.toastSeq += 1;
    const durationMs = opts?.durationMs ?? (kind === 'err' ? 5500 : 3600);
    this.toast = {
      kind,
      text,
      detail: opts?.detail,
      badges: opts?.badges,
      durationMs,
      id: this.toastSeq,
    };
    this.toastRemainingMs = durationMs;
    this.toastStartedAt = Date.now();
    if (this.toastTimer) clearTimeout(this.toastTimer);
    this.toastTimer = setTimeout(() => {
      this.toast = null;
      this.toastTimer = null;
    }, durationMs);
  }

  pauseToast(): void {
    if (!this.toast || !this.toastTimer) return;
    clearTimeout(this.toastTimer);
    this.toastTimer = null;
    this.toastRemainingMs = Math.max(800, this.toastRemainingMs - (Date.now() - this.toastStartedAt));
  }

  resumeToast(): void {
    if (!this.toast || this.toastTimer) return;
    this.toastStartedAt = Date.now();
    this.toastTimer = setTimeout(() => {
      this.toast = null;
      this.toastTimer = null;
    }, this.toastRemainingMs);
  }

  dismissToast(): void {
    if (this.toastTimer) {
      clearTimeout(this.toastTimer);
      this.toastTimer = null;
    }
    this.toast = null;
  }

  /** Run an action with a busy label and toast-on-error. Returns null on failure. */
  async run<T>(label: string, fn: () => Promise<T>): Promise<T | null> {
    this.busyStack.push(label);
    this.busy = label;
    try {
      return await fn();
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      this.notify('err', `${label}失败：${msg}`);
      return null;
    } finally {
      // `busy` only clears when the *last* pending action finishes: a second
      // action completing early must not re-enable the controls while the first
      // one (e.g. a TUN switch waiting for UAC) is still running.
      const i = this.busyStack.lastIndexOf(label);
      if (i >= 0) this.busyStack.splice(i, 1);
      this.busy = this.busyStack.length ? this.busyStack[this.busyStack.length - 1] : null;
    }
  }

  /**
   * [`run`] for actions that change kernel / proxy state. Only one of them may
   * be in flight at a time: the backend serialises them, and starting a second
   * one while the first waits for an administrator prompt is exactly how the
   * UI ends up showing one mode while another kernel runs.
   *
   * A switch the backend started on its own (tray menu, launch-time restore)
   * counts as "one in flight" too — it is not visible in the frontend's own
   * state, only through `backendSwitching`.
   */
  async runExclusive<T>(label: string, fn: () => Promise<T>): Promise<T | null> {
    if (this.exclusiveBusy) {
      this.notify('info', `正在${this.exclusiveBusy}，请稍候`);
      return null;
    }
    if (this.backendSwitching) {
      this.notify('info', '后台正在切换代理模式（例如等待管理员授权），请稍候');
      return null;
    }
    this.exclusiveBusy = label;
    try {
      return await this.run(label, fn);
    } finally {
      this.exclusiveBusy = null;
    }
  }

  /** Like [`run`], for commands that return nothing: `true` on success. */
  async runVoid(label: string, fn: () => Promise<void>): Promise<boolean> {
    const res = await this.run<boolean>(label, async () => {
      await fn();
      return true;
    });
    return res === true;
  }

  /** Like [`runExclusive`], for commands that return nothing: `true` on success. */
  async runExclusiveVoid(label: string, fn: () => Promise<void>): Promise<boolean> {
    const res = await this.runExclusive<boolean>(label, async () => {
      await fn();
      return true;
    });
    return res === true;
  }

  async refreshStatus(): Promise<void> {
    const seq = ++this.seq.status;
    let next: CoreStatus;
    try {
      next = await api.coreStatus();
    } catch (e) {
      // Status polling must never spam toasts; surface once via health banner.
      if (seq === this.seq.status) {
        this.healthAlert = applyStatusPoll(
          this.healthAlert,
          `无法读取内核状态：${e instanceof Error ? e.message : String(e)}`,
        );
        this.health = this.healthAlert.visible;
      }
      return;
    }
    if (seq !== this.seq.status) return; // superseded by a newer poll
    {
      const prevVisible = this.healthAlert.visible;
      this.healthAlert = applyStatusPoll(this.healthAlert, null);
      if (this.healthAlert.visible !== prevVisible) this.health = this.healthAlert.visible;
    }

    const wasRunning = this.kernelIsRunning();
    const prevLastGood = this.status?.last_good ?? null;
    const prevMode = this.status?.mode ?? null;
    this.status = next;
    const running = this.kernelIsRunning();
    // A new kernel process: the kernel just came up, a profile was (re-)applied
    // (`start_or_reload_main` restarts it), or a TUN switch replaced it with
    // the helper-owned kernel. Same node names, but every cached per-session
    // value (delays, egress IP) belongs to the previous process.
    const restarted =
      !wasRunning ||
      next.last_good !== prevLastGood ||
      (prevMode === 'tun' || prevMode === 'both') !== (next.mode === 'tun' || next.mode === 'both');
    this.syncDelayContext(wasRunning !== running || (running && restarted));
    if (running && restarted) {
      this.sessionId += 1;
      // A new kernel process (not merely mode re-engage) may have new problems.
      this.resetHealthContext(false);
    }
    if (!(running && wasRunning)) {
      // Either the kernel just stopped or a new session started: the rings and
      // the proxy map belong to the old session. Bumping the sequences makes
      // any in-flight sample of that session get dropped on arrival.
      this.dropSessionData();
    }

    // Satellite data for this snapshot (each guarded by its own sequence).
    await Promise.all([
      running ? this.refreshTraffic() : Promise.resolve(),
      this.refreshMetrics(),
      // The proxy map + actual kernel rule mode drive the dashboard's group
      // shortcuts, outbound pills and speed test. Reading `GET /configs` from
      // mihomo keeps tray-reopened windows and custom overrides in sync.
      running ? this.refreshProxies() : Promise.resolve(),
      running ? this.refreshRuleMode() : Promise.resolve(),
      this.refreshBackendSwitching(),
      wasRunning && !running ? this.refreshProfiles() : Promise.resolve(),
    ]);

    // Never awaited: the probe is a network round-trip that may take seconds,
    // and the status poll must not stall behind it. `refreshEgress` itself
    // decides whether a probe is needed (see its guards).
    void this.refreshEgress();
    if (!wasRunning && running) {
      this.scheduleOnlineUpdateRetry();
    }
  }

  async refreshRuleMode(): Promise<void> {
    const seq = ++this.seq.ruleMode;
    try {
      const mode = await api.getRuleMode();
      if (seq !== this.seq.ruleMode || !this.kernelIsRunning()) return;
      if (mode === 'rule' || mode === 'global' || mode === 'direct') {
        this.ruleMode = mode;
      }
    } catch {
      /* keep current mode when controller is temporarily unreachable */
    }
  }

  /**
   * Is the backend switching the proxy mode on its own (tray menu, launch-time
   * restore) or holding a pending transition? Such a switch may be waiting
   * behind an administrator prompt, so the UI must not start another kernel /
   * proxy operation until it is over.
   */
  async refreshBackendSwitching(): Promise<void> {
    const seq = ++this.seq.backendSwitching;
    try {
      const active = await api.modeSwitchActive();
      if (seq === this.seq.backendSwitching) this.backendSwitching = active;
    } catch {
      /* best effort: an older backend simply never reports a switch */
    }
  }

  async refreshProfiles(): Promise<void> {
    const sequence = ++this.profilesSequence;
    try {
      const profiles = await api.listProfiles();
      if (sequence !== this.profilesSequence) return;
      const prevActive = this.profiles.find((p) => p.meta.active)?.meta.id ?? null;
      const nextActive = profiles.find((p) => p.meta.active)?.meta.id ?? null;
      this.profiles = profiles;
      this.syncDelayContext();
      if (prevActive !== nextActive) {
        // Switching the active profile invalidates any acknowledged warning.
        this.resetHealthContext(true);
      }
      if (nextActive) {
        this.healthAlert = hydrateRuleWarningAck(
          this.healthAlert,
          this.readRuleWarningAcked(nextActive),
        );
      }
      await this.refreshProxyPreview(prevActive !== nextActive ? nextActive : this.proxyPreviewId);
    } catch {
      /* handled by caller when needed */
    }
  }

  async refreshProxyPreview(id = this.proxyPreviewId, force = false): Promise<void> {
    const available = this.profiles.filter((profile) => profile.versions.length > 0);
    const profile = (this.kernelIsRunning() ? available.find((profile) => profile.meta.active) : null)
      ?? available.find((profile) => profile.meta.id === id)
      ?? available.find((profile) => profile.meta.active) ?? available[0];
    if (!profile) {
      this.previewSequence += 1;
      this.previewKey = null;
      this.proxyPreviewId = null;
      this.proxyPreview = null;
      this.proxyPreviewError = null;
      this.syncDelayContext();
      return;
    }
    const key = JSON.stringify([profile.meta.id, profile.versions, profile.last_good,
      profile.queued_version, profile.local_source?.pending_version, profile.meta.updated_at]);
    if (!force && key === this.previewKey) return;
    const sequence = ++this.previewSequence;
    if (key !== this.previewKey) this.proxyPreview = null;
    this.proxyPreviewId = profile.meta.id;
    this.previewKey = key;
    this.syncDelayContext();
    this.proxyPreviewError = null;
    try {
      const preview = await api.previewProxies(profile.meta.id);
      if (sequence === this.previewSequence) {
        this.proxyPreview = preview;
        this.syncDelayContext();
      }
    } catch (error) {
      if (sequence !== this.previewSequence) return;
      this.previewKey = null;
      this.proxyPreview = null;
      this.proxyPreviewError = String(error);
      this.syncDelayContext();
    }
  }

  async refreshTraffic(): Promise<void> {
    if (!this.kernelIsRunning()) {
      this.dropSessionData();
      return;
    }
    const seq = ++this.seq.traffic;
    try {
      const pts = await api.trafficRecent(60);
      // Drop a stale sample: a newer request was issued, or the kernel stopped
      // while this one was in flight.
      if (seq !== this.seq.traffic || !this.kernelIsRunning()) return;
      this.traffic = pts;
      // Each sample is the controller's per-second rate (bytes/s). Summing the
      // ring (≈ last 60 s) gives a real "近 60 秒流量" figure — no accumulation
      // guesses, no fake numbers.
      this.totalUp = pts.reduce((a, p) => a + p.up, 0);
      this.totalDown = pts.reduce((a, p) => a + p.down, 0);
    } catch {
      /* kernel may have just stopped */
    }
  }

  async refreshMetrics(): Promise<void> {
    const seq = ++this.seq.metrics;
    try {
      const m = await api.runtimeMetrics();
      if (seq !== this.seq.metrics) return;
      this.metrics = m;
      const app = m.app_memory_bytes ?? 0;
      const kernel = this.kernelIsRunning() ? (m.kernel_memory_bytes ?? 0) : 0;
      const next = [...this.memoryHistory, { ts: Date.now(), app, kernel, total: app + kernel }];
      this.memoryHistory =
        next.length > MEMORY_HISTORY_LIMIT ? next.slice(next.length - MEMORY_HISTORY_LIMIT) : next;
    } catch {
      /* metrics are best-effort */
    }
  }

  async trimUiCaches(): Promise<void> {
    if (this.logs.length > 120) {
      this.logs = this.logs.slice(-120);
    }
    const cutoff = Date.now() - 15 * 60_000;
    let pruned = false;
    const nextDelays: Record<string, number> = {};
    const nextTimes: Record<string, number> = {};
    for (const [name, ms] of Object.entries(this.proxyDelays)) {
      const at = this.delayTimes[name] ?? 0;
      if (at > 0 && at < cutoff) {
        pruned = true;
        continue;
      }
      nextDelays[name] = ms;
      if (at > 0) nextTimes[name] = at;
    }
    if (pruned) {
      this.proxyDelays = nextDelays;
      this.delayTimes = nextTimes;
      this.persistSharedDelays();
    }
    await Promise.all([this.refreshMetrics(), this.refreshConnections()]);
  }

  private persistServicePrefs(): void {
    try {
      localStorage.setItem(SERVICES_PREFS_KEY, JSON.stringify(this.servicePrefs));
    } catch {
      /* storage unavailable */
    }
  }

  serviceExitKey(): string {
    const outbound = resolveOutbound(this.proxies, this.ruleMode);
    return [
      this.sessionId,
      this.status?.last_good ?? '',
      this.status?.mode ?? '',
      this.ruleMode,
      outbound.entry ?? '',
      outbound.node ?? '',
      outbound.unresolved ?? '',
    ].join('|');
  }

  serviceDelayFor(id: string): number | null {
    const outbound = resolveOutbound(this.proxies, this.ruleMode);
    if (!this.kernelIsRunning() || !outbound.probe) return null;
    const r = this.serviceResults[id];
    return r && r.key === this.serviceExitKey() ? r.ms : null;
  }

  invalidateServiceResults(): void {
    this.serviceSeq += 1;
    this.serviceAutoKey = '';
    this.serviceBatchTesting = false;
    if (Object.keys(this.serviceTestingIds).length) this.serviceTestingIds = {};
    if (Object.keys(this.serviceResults).length) this.serviceResults = {};
  }

  async probeService(id: string): Promise<number | null> {
    const outbound = resolveOutbound(this.proxies, this.ruleMode);
    const probe = outbound.probe;
    if (!this.kernelIsRunning() || !probe) return null;
    const svc = this.visibleServices.find((s) => s.id === id);
    if (!svc) return null;
    const key = this.serviceExitKey();
    const seq = this.serviceSeq;
    this.serviceTestingIds = { ...this.serviceTestingIds, [id]: true };
    try {
      let ms: number;
      try {
        ms = await api.proxyDelay(probe, svc.url, api.DELAY_TIMEOUT_MS);
      } catch {
        ms = -1;
      }
      if (seq !== this.serviceSeq || key !== this.serviceExitKey()) return null;
      this.serviceResults = {
        ...this.serviceResults,
        [id]: { key, ms, checkedAt: Date.now() },
      };
      return ms;
    } finally {
      if (this.serviceTestingIds[id]) {
        const next = { ...this.serviceTestingIds };
        delete next[id];
        this.serviceTestingIds = next;
      }
    }
  }

  async probeServices(ids?: string[], opts?: { auto?: boolean }): Promise<void> {
    const outbound = resolveOutbound(this.proxies, this.ruleMode);
    const probe = outbound.probe;
    if (!this.kernelIsRunning() || !probe) return;
    const targetIds = Array.from(
      new Set((ids ?? this.visibleServices.map((s) => s.id)).filter(Boolean)),
    );
    if (!targetIds.length) return;
    const key = this.serviceExitKey();
    if (opts?.auto && this.serviceAutoKey === key) return;
    const seq = ++this.serviceSeq;
    this.serviceAutoKey = key;
    this.serviceBatchTesting = true;
    const mark: Record<string, boolean> = { ...this.serviceTestingIds };
    for (const id of targetIds) mark[id] = true;
    this.serviceTestingIds = mark;

    const byId = new Map(this.visibleServices.map((s) => [s.id, s]));
    const queue = targetIds.filter((id) => byId.has(id));
    let cursor = 0;
    const workerCount = Math.min(4, queue.length);
    const worker = async () => {
      while (cursor < queue.length) {
        if (seq !== this.serviceSeq || key !== this.serviceExitKey()) return;
        const id = queue[cursor++];
        const svc = byId.get(id);
        if (!svc) continue;
        let ms: number;
        try {
          ms = await api.proxyDelay(probe, svc.url, api.DELAY_TIMEOUT_MS);
        } catch {
          ms = -1;
        }
        if (seq !== this.serviceSeq || key !== this.serviceExitKey()) return;
        this.serviceResults = {
          ...this.serviceResults,
          [id]: { key, ms, checkedAt: Date.now() },
        };
        const nextTesting = { ...this.serviceTestingIds };
        delete nextTesting[id];
        this.serviceTestingIds = nextTesting;
      }
    };
    try {
      await Promise.all(Array.from({ length: workerCount }, () => worker()));
    } finally {
      if (seq === this.serviceSeq) {
        this.serviceBatchTesting = false;
        const nextTesting = { ...this.serviceTestingIds };
        for (const id of targetIds) delete nextTesting[id];
        this.serviceTestingIds = nextTesting;
      }
    }
  }

  ensurePinnedServicesProbed(): void {
    const outbound = resolveOutbound(this.proxies, this.ruleMode);
    if (!this.kernelIsRunning() || !outbound.probe) {
      if (this.serviceAutoKey || Object.keys(this.serviceResults).length) {
        this.invalidateServiceResults();
      }
      return;
    }
    const key = this.serviceExitKey();
    if (key === this.serviceAutoKey) return;
    this.invalidateServiceResults();
    void this.probeServices(
      this.pinnedServices.map((s) => s.id),
      { auto: true },
    );
  }

  toggleServicePin(id: string): void {
    const cur = this.servicePrefs;
    if (cur.hidden.includes(id)) return;
    if (cur.pinned.includes(id)) {
      if (cur.pinned.length <= 1) {
        this.notify('info', '仪表盘卡片至少需要保留 1 个服务');
        return;
      }
      this.servicePrefs = sanitizeServicePrefs({
        ...cur,
        pinned: cur.pinned.filter((x) => x !== id),
      });
    } else if (cur.pinned.length >= MAX_PINNED_SERVICES) {
      this.notify('info', `仪表盘卡片最多置顶 ${MAX_PINNED_SERVICES} 个服务，请先取消一项`);
      return;
    } else {
      this.servicePrefs = sanitizeServicePrefs({
        ...cur,
        pinned: [...cur.pinned, id],
      });
    }
    this.persistServicePrefs();
  }

  toggleServiceHidden(id: string): void {
    const cur = this.servicePrefs;
    const isHidden = cur.hidden.includes(id);
    if (isHidden) {
      this.servicePrefs = sanitizeServicePrefs({
        ...cur,
        hidden: cur.hidden.filter((x) => x !== id),
      });
    } else {
      const visibleCount = this.visibleServices.length;
      if (visibleCount <= 1) {
        this.notify('info', '至少需要保留 1 个可见服务');
        return;
      }
      this.servicePrefs = sanitizeServicePrefs({
        ...cur,
        hidden: [...cur.hidden, id],
        pinned: cur.pinned.filter((x) => x !== id),
      });
    }
    this.persistServicePrefs();
  }

  addCustomService(label: string, rawUrl: string): boolean {
    const name = label.trim();
    if (!name) {
      this.notify('err', '请输入服务名称');
      return false;
    }
    const url = normalizeServiceUrl(rawUrl);
    if (!url) {
      this.notify('err', '请输入有效的 http/https 网址（如 https://example.com）');
      return false;
    }
    const id = `custom-${Date.now()}`;
    this.servicePrefs = sanitizeServicePrefs({
      ...this.servicePrefs,
      custom: [...this.servicePrefs.custom, { id, label: name.slice(0, 32), url, builtin: false }],
    });
    this.persistServicePrefs();
    this.notify('ok', `已添加服务：${name}`);
    return true;
  }

  removeCustomService(id: string): void {
    this.servicePrefs = sanitizeServicePrefs({
      ...this.servicePrefs,
      custom: this.servicePrefs.custom.filter((s) => s.id !== id),
      hidden: this.servicePrefs.hidden.filter((x) => x !== id),
      pinned: this.servicePrefs.pinned.filter((x) => x !== id),
    });
    const nextRes = { ...this.serviceResults };
    delete nextRes[id];
    this.serviceResults = nextRes;
    this.persistServicePrefs();
  }

  resetServicePrefs(): void {
    this.servicePrefs = defaultServicePrefs();
    this.persistServicePrefs();
    this.notify('ok', '已恢复默认服务列表');
  }

  /**
   * Apply a proxy map that a caller has just read back from the kernel
   * (verified node switch). Bumps the proxy sequence so an older in-flight
   * refresh cannot overwrite the newer answer.
   */
  async pickAndRouteProxy(
    group: string,
    name: string,
    switcher: ProxySwitchCoordinator = this.proxySwitch,
  ): Promise<{
    status: 'confirmed' | 'unconfirmed' | 'stale' | 'failed';
    matches: boolean;
    actual?: string;
    message: string | null;
    hasMap: boolean;
  }> {
    const result = await switcher.pick(group, name);
    if (result.status === 'stale') {
      return { status: 'stale', matches: false, message: null, hasMap: false };
    }
    if (result.status === 'failed') {
      return { status: 'failed', matches: false, message: '切换失败', hasMap: false };
    }
    if (result.map) this.applyProxies(result.map);

    let message: string | null = null;
    let matches = false;
    let actual: string | undefined;

    if (result.status === 'confirmed') {
      matches = result.matches;
      actual = result.actual;
      if (result.matches) {
        const latestMap = result.map ?? this.proxies;
        const cleanName = stripFlagEmoji(name);
        if (group === GLOBAL_GROUP) {
          message = `已选择 GLOBAL → ${cleanName}`;
        } else if (this.ruleMode === 'global') {
          const globalAll = latestMap[GLOBAL_GROUP]?.all ?? [];
          const routeTo = globalAll.includes(group)
            ? group
            : globalAll.includes(name)
              ? name
              : null;
          if (routeTo) {
            const routed = await switcher.pick(GLOBAL_GROUP, routeTo);
            if (routed.status !== 'stale' && routed.status !== 'failed' && routed.map) {
              this.applyProxies(routed.map);
            }
            message = `已切换到 ${cleanName}`;
          } else {
            message = `已切换「${group}」→ ${cleanName}`;
          }
        } else if (this.ruleMode === 'direct') {
          message = `已选择「${group}」→ ${cleanName}，当前为直连`;
        } else {
          const currentEntry = resolveOutbound(latestMap, 'rule').entry;
          if (
            currentEntry &&
            currentEntry !== group &&
            latestMap[currentEntry]?.type === 'Selector' &&
            (latestMap[currentEntry]?.all ?? []).includes(group)
          ) {
            const routed = await switcher.pick(currentEntry, group);
            if (routed.status !== 'stale' && routed.status !== 'failed' && routed.map) {
              this.applyProxies(routed.map);
            }
            message = `已切换到 ${cleanName}`;
          } else if (currentEntry && currentEntry !== group) {
            message = `已切换「${group}」→ ${cleanName}`;
          } else {
            message = `已切换到 ${cleanName}`;
          }
        }
      } else {
        message = `切换未生效：${group} 当前为「${result.actual}」`;
      }
    } else {
      message = '切换请求已提交，暂时无法确认结果';
    }

    void this.refreshEgress();
    if (!result.map) void this.refreshProxies();

    return {
      status: result.status,
      matches,
      actual,
      message,
      hasMap: !!result.map,
    };
  }

  applyProxies(map: ProxyMap): void {
    if (!this.kernelIsRunning()) return;
    this.seq.proxies += 1;
    this.proxies = map;
    if (Object.keys(this.proxyDelays).length === 0) {
      this.readSharedDelays();
    }
    this.seedDelaysFromProxies(map);
    this.syncEgressKey();
  }

  /** Refresh the proxy map (dashboard speed test + group shortcuts). */
  async refreshProxies(): Promise<void> {
    if (!this.kernelIsRunning()) {
      await this.refreshProfiles();
      return;
    }
    const seq = ++this.seq.proxies;
    try {
      const map = await api.listProxies();
      if (seq !== this.seq.proxies || !this.kernelIsRunning()) return;
      this.proxies = map;
      if (Object.keys(this.proxyDelays).length === 0) {
        this.readSharedDelays();
      }
      this.seedDelaysFromProxies(map);
      this.syncEgressKey();
    } catch {
      /* kernel may be transitioning */
    }
  }

  async refreshLogs(limit = 200): Promise<void> {
    const seq = ++this.seq.logs;
    try {
      const lines = await api.logsRecent(limit);
      if (seq !== this.seq.logs) return;
      this.logs = lines;
    } catch {
      /* ignore */
    }
  }

  async refreshConnections(): Promise<void> {
    if (!this.kernelIsRunning()) {
      this.connections = [];
      return;
    }
    const seq = ++this.seq.connections;
    try {
      const resp = await api.connections();
      if (seq !== this.seq.connections || !this.kernelIsRunning()) return;
      this.connections = resp.connections ?? [];
    } catch {
      if (seq === this.seq.connections) this.connections = [];
    }
  }

  /**
   * Probe the public egress IP.
   *
   * The answer is only valid for the exit it was measured through, so:
   * * the key covers everything that can change the exit — kernel session,
   *   proxy mode, outbound (rule / global / direct) mode and **every** group's
   *   current selection;
   * * when the key changes, the displayed answer is dropped at once and any
   *   probe still running for the previous exit is invalidated;
   * * a reply is committed only when it is still the newest request **and** the
   *   key is unchanged, so a late answer can never land on another exit;
   * * a failed probe shows nothing and is retried after [`EGRESS_RETRY_MS`].
   */
  private syncEgressKey(): string {
    const key = this.egressKey();
    if (key !== this.egressKeySeen) {
      // The exit changed: what is on screen was measured through the previous
      // one, and any answer still in flight for it is stale.
      this.egressKeySeen = key;
      this.egressKeyShown = '';
      this.egressFailed = false;
      if (this.egress) this.egress = null;
      this.seq.egress += 1;
    }
    return key;
  }

  async refreshEgress(force = false): Promise<void> {
    const key = this.syncEgressKey();
    if (!canProbeProxyEgress(this.status, this.ruleMode)) {
      if (this.egress) this.egress = null;
      this.egressKeyShown = '';
      this.egressFailed = false;
      return;
    }
    if (!force && this.egressKeyShown === key) return; // the shown answer is current
    if (!force && this.readSharedEgress()) return; // already probed by the other window
    // A probe for *this* exit already runs; one for a previous exit does not
    // block the current one (it can only be discarded).
    if (this.egressInFlight > 0 && this.egressKeyProbed === key) return;
    const since = Date.now() - this.egressProbedAt;
    if (!force && key === this.egressKeyProbed && since < EGRESS_RETRY_MS) return;

    if (force) {
      this.egressKeyShown = '';
      this.egressFailed = false;
    }
    const showSkeleton = force || !this.egressFailed;
    const seq = ++this.seq.egress;
    this.egressInFlight += 1;
    if (showSkeleton) {
      this.egressVisualInFlight += 1;
      this.egressProbing = true;
    }
    this.egressKeyProbed = key;
    try {
      const info = await api.egressIpInfo();
      // Superseded while in flight (exit changed again): never commit.
      if (seq !== this.seq.egress || key !== this.egressKey()) return;
      if (info) {
        this.egress = info;
        this.egressKeyShown = key;
        this.egressFailed = false;
        this.persistSharedEgress(key, info);
      } else {
        this.egressFailed = true;
      }
    } catch {
      if (seq === this.seq.egress && key === this.egressKey()) {
        this.egressFailed = true;
      }
      /* best-effort: nothing is shown, the next poll retries silently */
    } finally {
      this.egressInFlight -= 1;
      if (showSkeleton) {
        this.egressVisualInFlight = Math.max(0, this.egressVisualInFlight - 1);
      }
      this.egressProbing = this.egressVisualInFlight > 0;
      // Only the newest probe sets the retry clock (a stale one finishing late
      // must not postpone the probe for the current exit).
      if (seq === this.seq.egress) this.egressProbedAt = Date.now();
    }
  }

  /** Everything that can change the exit the probe goes through. */
  private egressKey(): string {
    const target = resolveOutbound(this.proxies, this.ruleMode);
    return [
      this.sessionId,
      // A restart (new config version) can change the exit even when the node
      // name stays the same.
      this.status?.last_good ?? '',
      // `verifying` → `running` is not a new exit: collapse both to `up`.
      this.kernelIsRunning() ? 'up' : 'down',
      this.status?.mode ?? '',
      this.ruleMode,
      // The group the mode routes through and the node it finally selects
      // (same resolver as the dashboard's status card and probes).
      target.entry ?? '',
      target.node ?? '',
      target.unresolved ?? '',
    ].join('|');
  }

  private activeProfileId(): string | null {
    return this.profiles.find((p) => p.meta.active)?.meta.id ?? null;
  }

  private ruleWarningAckStorageKey(profileId: string): string {
    return `aether-clash:rule-warn-acked:${profileId}`;
  }

  private readRuleWarningAcked(profileId: string): boolean {
    try {
      return localStorage.getItem(this.ruleWarningAckStorageKey(profileId)) === '1';
    } catch {
      return false;
    }
  }

  private writeRuleWarningAcked(profileId: string, acked: boolean): void {
    try {
      const key = this.ruleWarningAckStorageKey(profileId);
      if (acked) localStorage.setItem(key, '1');
      else localStorage.removeItem(key);
    } catch {
      /* ignore environments without localStorage */
    }
  }

  async checkHealth(): Promise<void> {
    const { state, req } = beginHealthCheck(this.healthAlert);
    this.healthAlert = state;
    try {
      const msg = await api.kernelHealthCheck();
      // Read-only probe: the Rust background monitor performs recovery.
      const res = applyHealthCheckResult(this.healthAlert, req, msg);
      if (msg === null) {
        const activeId = this.activeProfileId();
        if (activeId) this.writeRuleWarningAcked(activeId, false);
      }
      if (res.state === this.healthAlert) return; // stale / superseded response
      this.healthAlert = res.state;
      this.health = res.state.visible;
      // Only re-read status & profiles ONCE when a new alert message appears.
      // Repeated warnings and already-acknowledged warnings never re-trigger it.
      if (res.refresh) {
        await Promise.all([this.refreshStatus(), this.refreshProfiles()]);
      }
    } catch {
      /* ignore */
    }
  }

  /** User clicked 「知道了」 on the health banner: remember it until recovery, a new alert, or a switch. */
  dismissHealth(): void {
    if (
      this.healthAlert.source === 'check' &&
      this.healthAlert.visible !== null &&
      healthWarningKey(this.healthAlert.visible) === RULE_PROVIDER_WARNING_KEY
    ) {
      const activeId = this.activeProfileId();
      if (activeId) this.writeRuleWarningAcked(activeId, true);
    }
    this.healthAlert = dismissHealthAlert(this.healthAlert);
    this.health = this.healthAlert.visible;
  }

  /**
   * Forget acknowledged warnings when the kernel or active profile context
   * changes. Optionally drops the currently shown check banner (cleared on
   * profile switch; kept on kernel session start so a fresh start isn't hidden).
   */
  private resetHealthContext(clearBanner: boolean): void {
    this.healthAlert = resetHealthAlertContext(this.healthAlert, {
      clearAcked: true,
      clearVisible: clearBanner,
    });
    if (!clearBanner) {
      const activeId = this.activeProfileId();
      if (activeId) {
        this.healthAlert = hydrateRuleWarningAck(
          this.healthAlert,
          this.readRuleWarningAcked(activeId),
        );
      }
    }
    this.health = this.healthAlert.visible;
  }

  async bootstrap(): Promise<void> {
    this.busy = '加载中';
    try {
      const [info, lockRaw] = await Promise.all([api.appInfo(), api.coreLock()]);
      this.info = info;
      try {
        const lock = JSON.parse(lockRaw) as { version?: string };
        if (lock.version && this.info) {
          this.info = { ...this.info, kernel_version: lock.version };
        }
      } catch {
        /* lock parse is best-effort */
      }
      await Promise.all([
        this.refreshStatus(),
        this.refreshProfiles(),
        this.refreshPrefs(),
        this.loadKernelVersionInfo(),
      ]);
      this.loadDashLayout();
      // First egress probe runs in the background: it must never delay the
      // first frame (it is a network round-trip through the tunnel).
      void this.refreshEgress();
    } catch (e) {
      this.notify('err', `初始化失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      this.busy = null;
    }
    // The poll loop is deliberately **not** started here: the caller owns that
    // decision. A window that was hidden while this was still in flight must
    // not come back to life on its own when it finishes (see the floating
    // ball, which starts polling only while it is visible).
  }

  /**
   * Start the shared poll loop (idempotent). Separate from `bootstrap` so the
   * caller decides when collection begins — and so a window that was hidden
   * mid-bootstrap does not resume by itself.
   */
  startPolling(): void {
    if (this.started) return;
    this.started = true;
    this.pollTicks = 0;
    this.pollTimer = setInterval(() => {
      void this.pollTick();
    }, POLL_INTERVAL_MS);
  }

  /**
   * One poll tick: kernel status plus the traffic ring, runtime metrics and the
   * proxy map that belong to that snapshot — one round of IPC instead of three
   * independent timers. The health probe runs every other tick (≈ 5 s) and the
   * traffic statistics every fourth (≈ 10 s). Ticks never overlap, and every
   * response is dropped if a newer one already won.
   */
  private async pollTick(): Promise<void> {
    if (this.pollBusy) return;
    this.pollBusy = true;
    try {
      await this.refreshStatus();
      this.pollTicks += 1;
      // The probe is read-only: when it reports nothing, the status we already
      // fetched this tick stands; a newly-appearing alert triggers one re-read.
      if (this.pollTicks % HEALTH_EVERY_TICKS === 0) await this.checkHealth();
      if (this.pollTicks % STATS_EVERY_TICKS === 0) {
        // The tray can flip the floating ball / close behaviour behind the
        // window's back: re-read the preferences so the switches stay honest.
        await Promise.all([this.refreshStats(), this.refreshPrefs()]);
      }
      if (this.pollSurface === 'main' && this.tab === 'dashboard') {
        // The dashboard's live-connection table and its "最近请求" tab. Other
        // views poll what they show themselves (the 请求 page has its own
        // timers), so the shared loop must not overwrite their buffers.
        await Promise.all([this.refreshConnections(), this.refreshLogs(120)]);
      } else if (this.pollSurface === 'floating-expanded') {
        await this.refreshConnections();
      }
    } catch {
      /* refreshStatus/checkHealth handle their own failures */
    } finally {
      this.pollBusy = false;
    }
  }

  stopPolling(): void {
    if (this.pollTimer) clearInterval(this.pollTimer);
    this.pollTimer = null;
    this.pollBusy = false;
    this.started = false;
    // Invalidate everything still in flight: the store is going away.
    this.seq.status += 1;
    this.seq.traffic += 1;
    this.seq.metrics += 1;
    this.seq.proxies += 1;
    this.seq.connections += 1;
    this.seq.logs += 1;
    this.seq.egress += 1;
    this.seq.ruleMode += 1;
    this.seq.backendSwitching += 1;
    this.seq.prefs += 1;
    this.profilesSequence += 1;
    this.previewSequence += 1;
    this.resetHealthContext(false);
  }

  async refreshPrefs(): Promise<void> {
    const seq = ++this.seq.prefs;
    try {
      const prefs = await api.appPrefsGet();
      if (seq === this.seq.prefs) this.prefs = prefs;
    } catch {
      /* prefs are best-effort at boot */
    }
  }

  /** Patch launch preferences and mirror the server's answer. */
  async setPrefs(patch: {
    autoStartKernel?: boolean;
    restoreLastMode?: boolean;
    closeAction?: api.CloseAction;
    floatingEnabled?: boolean;
    floatingStyle?: api.FloatingStyle;
    floatingPos?: [number, number];
    autoCheckUpdates?: boolean;
    skippedUpdateVersion?: string;
    autoCheckKernelUpdates?: boolean;
    skippedKernelUpdateVersion?: string;
  }): Promise<boolean> {
    const seq = ++this.seq.prefs;
    const next = await this.run('保存设置', () => api.appPrefsSet(patch));
    if (next && seq === this.seq.prefs) {
      this.prefs = next;
      return true;
    }
    return next !== null;
  }

  /** Switch the collapsed floating widget style and resize any live window. */
  async setFloatingStyle(style: api.FloatingStyle): Promise<boolean> {
    const seq = ++this.seq.prefs;
    const next = await this.run('切换悬浮球样式', () => api.floatingSetStyle(style));
    if (next && seq === this.seq.prefs) {
      this.prefs = next;
      return true;
    }
    return next !== null;
  }

  hasAppUpdate(): boolean {
    const st = this.appUpdate?.status;
    return st === 'available' || st === 'downloading' || st === 'ready' || st === 'applying';
  }

  isAppUpdateSkipped(version: string | null | undefined = this.appUpdate?.latestVersion): boolean {
    const skipped = this.prefs?.skipped_update_version?.trim().replace(/^v/i, '');
    const target = version?.trim().replace(/^v/i, '');
    return !!skipped && !!target && skipped.toLowerCase() === target.toLowerCase();
  }

  async loadAppUpdateStatus(): Promise<void> {
    if (this.appUpdateCheckPromise) return;
    const seq = ++this.appUpdateSeq;
    try {
      const snap = await api.appUpdateStatus();
      if (seq !== this.appUpdateSeq) return;
      this.appUpdate = snap;
      if (shouldPollAppUpdateStatus(this.appUpdate.status)) {
        this.pollAppUpdateStatus();
      }
    } catch {
      /* best effort */
    }
  }

  private applyAppUpdateNotifications(
    snap: api.AppUpdateSnapshot,
    opts: { silent: boolean; allowStartupPrompt: boolean },
  ): void {
    if (opts.allowStartupPrompt && this.updateStartupPromptPending) {
      if (snap.status !== 'error' && snap.status !== 'checking') {
        this.updateStartupPromptPending = false;
        if ((snap.status === 'available' || snap.status === 'ready') && !this.isAppUpdateSkipped(snap.latestVersion)) {
          if (!this.kernelUpdateModalOpen && !this.confirmDialog) {
            this.updateModalOpen = true;
          } else {
            this.notify('info', `发现应用新版本 v${snap.latestVersion}`, {
              detail: '点击顶部版本提醒即可查看与更新',
            });
          }
        }
      }
    }
    if (!opts.silent) {
      if (snap.status === 'available') {
        this.notify('info', `发现新版本 v${snap.latestVersion}`, {
          detail: snap.highlights?.purpose || '点击顶部版本提醒即可更新',
        });
      } else if (snap.status === 'ready') {
        this.notify('ok', `新版本 v${snap.latestVersion} 已下载就绪`);
      } else if (snap.status === 'up_to_date') {
        this.notify('ok', snap.message || `已是最新版本（v${snap.currentVersion}）`);
      } else if (snap.status === 'error') {
        this.notify('err', snap.error || '检查更新失败');
      }
    }
  }

  async checkAppUpdates(opts?: { silent?: boolean; allowStartupPrompt?: boolean }): Promise<api.AppUpdateSnapshot | null> {
    const silent = opts?.silent ?? false;
    const allowStartupPrompt = opts?.allowStartupPrompt ?? false;
    if (this.appUpdateCheckPromise) {
      if (!silent && this.appUpdate && this.appUpdate.status !== 'downloading' && this.appUpdate.status !== 'applying') {
        this.appUpdate = { ...this.appUpdate, status: 'checking', message: '正在检查 GitHub 最新版本…' };
      }
      const snap = await this.appUpdateCheckPromise;
      if (snap) {
        this.applyAppUpdateNotifications(snap, { silent, allowStartupPrompt });
      } else if (!silent) {
        if (this.appUpdate?.status === 'checking') {
          await this.loadAppUpdateStatus();
        }
        if (this.appUpdate?.status === 'error') {
          this.notify('err', this.appUpdate.error || '检查更新失败');
        }
      }
      return snap;
    }

    const prev = this.appUpdate;
    const seq = ++this.appUpdateSeq;
    if (!silent && prev && prev.status !== 'downloading' && prev.status !== 'applying') {
      this.appUpdate = { ...prev, status: 'checking', message: '正在检查 GitHub 最新版本…' };
    }
    const run = (async (): Promise<api.AppUpdateSnapshot | null> => {
      try {
        const snap = await api.appUpdateCheck();
        if (seq !== this.appUpdateSeq) return null; // superseded by download/apply
        this.appUpdate = snap;
        if (shouldPollAppUpdateStatus(snap.status)) {
          this.pollAppUpdateStatus();
        }
        return snap;
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        if (seq === this.appUpdateSeq) {
          this.appUpdate = failedCheckSnapshot(prev, msg, silent);
          if (!silent) {
            this.notify('err', `检查更新失败：${msg}`);
          }
        }
        return null;
      }
    })().finally(() => {
      if (this.appUpdateCheckPromise === run) this.appUpdateCheckPromise = null;
    });
    this.appUpdateCheckPromise = run;
    const snap = await run;
    if (snap) {
      this.applyAppUpdateNotifications(snap, { silent, allowStartupPrompt });
    }
    return snap;
  }

  /** Open the app-update dialog manually (marks startup prompt handled). */
  openAppUpdateModal(): void {
    this.updateStartupPromptPending = false;
    this.updateModalOpen = true;
  }

  /** Close the app-update dialog without letting the startup check re-open it. */
  closeAppUpdateModal(): void {
    this.updateStartupPromptPending = false;
    this.updateModalOpen = false;
  }

  openKernelUpdateModal(): void {
    this.kernelStartupPromptPending = false;
    this.kernelUpdateModalOpen = true;
  }

  closeKernelUpdateModal(): void {
    this.kernelStartupPromptPending = false;
    this.kernelUpdateModalOpen = false;
  }

  async startAppUpdateDownload(): Promise<void> {
    if (this.appDownloadStarting || this.appApplyStarting) return;
    const st = this.appUpdate?.status;
    if (st === 'downloading' || st === 'applying') return;
    this.appDownloadStarting = true;
    const seq = ++this.appUpdateSeq;
    const prev = this.appUpdate;
    if (prev) {
      // Reflect immediately in the UI so repeated clicks can't queue another download.
      this.appUpdate = { ...prev, status: 'downloading', error: '' };
    }
    try {
      const snap = await api.appUpdateDownload();
      if (seq !== this.appUpdateSeq) return;
      this.appUpdate = snap;
      if (snap.status === 'downloading') {
        this.pollAppUpdateStatus();
      } else if (snap.status === 'error') {
        this.notify('err', snap.error || '下载更新失败');
      }
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      if (seq === this.appUpdateSeq && prev) {
        this.appUpdate = { ...prev, status: 'error', error: msg };
      }
      this.notify('err', `下载更新失败：${msg}`);
    } finally {
      this.appDownloadStarting = false;
    }
  }

  private pollAppUpdateStatus(): void {
    if (this.updatePollTimer) clearTimeout(this.updatePollTimer);
    const token = ++this.appUpdatePollToken;
    this.updatePollTimer = setTimeout(async () => {
      this.updatePollTimer = null;
      try {
        const snap = await api.appUpdateStatus();
        if (token !== this.appUpdatePollToken) return;
        const wasDownloading = this.appUpdate?.status === 'downloading';
        this.appUpdate = snap;
        if (shouldPollAppUpdateStatus(snap.status)) {
          this.pollAppUpdateStatus();
        } else if (snap.status === 'ready' && wasDownloading) {
          this.notify('ok', `v${snap.latestVersion} 下载校验完成`, {
            detail: '点击顶部「更新就绪」按钮或弹窗中的「立即安装并重启」完成升级',
          });
        } else if (snap.status === 'error') {
          this.notify('err', snap.error || '下载更新失败');
        }
      } catch {
        if (token === this.appUpdatePollToken && shouldPollAppUpdateStatus(this.appUpdate?.status)) {
          this.pollAppUpdateStatus();
        }
      }
    }, 400);
  }

  async applyAppUpdate(): Promise<void> {
    if (this.appApplyStarting || this.appUpdate?.status === 'applying') return;
    this.appApplyStarting = true;
    const seq = ++this.appUpdateSeq;
    const prev = this.appUpdate;
    if (prev) {
      this.appUpdate = { ...prev, status: 'applying' };
    }
    try {
      const snap = await api.appUpdateApply();
      if (seq !== this.appUpdateSeq) return;
      // Normally the app exits before this returns; only replace status if the
      // backend reports an explicit non-applying state (e.g. install error).
      if (snap.status !== 'applying') this.appUpdate = snap;
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      if (seq === this.appUpdateSeq) {
        this.appUpdate = prev ? { ...prev, status: 'ready' } : null;
      }
      this.notify('err', `安装更新失败：${msg}`);
    } finally {
      this.appApplyStarting = false;
    }
  }

  async skipAppUpdateVersion(version: string): Promise<void> {
    if (!version) return;
    const ok = await this.setPrefs({ skippedUpdateVersion: version });
    if (ok) {
      this.updateStartupPromptPending = false;
      this.updateModalOpen = false;
      this.notify('info', `已跳过 v${version.replace(/^v/i, '')} 的版本提醒`, {
        detail: '仍可在设置页点击「检查更新」手动获取此版本',
      });
    }
  }

  /**
   * Stop ONLY the periodic auto-check loop for app updates.
   * Must not cancel an in-flight update download progress poller.
   */
  stopAutoUpdateLoop(): void {
    if (this.autoUpdateTimer) {
      clearTimeout(this.autoUpdateTimer);
      this.autoUpdateTimer = null;
    }
    this.syncOnlineUpdateRetryTimer();
  }

  stopAutoKernelUpdateLoop(): void {
    if (this.autoKernelUpdateTimer) {
      clearTimeout(this.autoKernelUpdateTimer);
      this.autoKernelUpdateTimer = null;
    }
    this.syncOnlineUpdateRetryTimer();
  }

  private syncOnlineUpdateRetryTimer(): void {
    const anyEnabled =
      (this.prefs?.auto_check_updates ?? true) || (this.prefs?.auto_check_kernel_updates ?? true);
    if (!anyEnabled && this.onlineUpdateRetryTimer) {
      clearTimeout(this.onlineUpdateRetryTimer);
      this.onlineUpdateRetryTimer = null;
    }
  }

  /** Full teardown on window destroy: stops loops, retry timers and download poller. */
  stopAllUpdateTimers(): void {
    this.stopAutoUpdateLoop();
    this.stopAutoKernelUpdateLoop();
    this.appUpdatePollToken += 1;
    if (this.updatePollTimer) {
      clearTimeout(this.updatePollTimer);
      this.updatePollTimer = null;
    }
    if (this.onlineUpdateRetryTimer) {
      clearTimeout(this.onlineUpdateRetryTimer);
      this.onlineUpdateRetryTimer = null;
    }
  }

  startAutoUpdateLoop(): void {
    this.stopAutoUpdateLoop();
    void this.loadAppUpdateStatus();
    if (this.prefs && !this.prefs.auto_check_updates) return;
    const tick = async () => {
      this.autoUpdateTimer = null;
      if (this.prefs && !this.prefs.auto_check_updates) return;
      const st = this.appUpdate?.status;
      if (!this.appUpdateCheckPromise && st !== 'downloading' && st !== 'applying' && st !== 'checking') {
        await this.checkAppUpdates({
          silent: true,
          allowStartupPrompt: this.updateStartupPromptPending,
        });
      }
      this.autoUpdateTimer = setTimeout(() => void tick(), 3_600_000);
    };
    this.autoUpdateTimer = setTimeout(() => void tick(), 2500);
  }

  hasKernelUpdate(): boolean {
    return !!this.kernelUpdate?.has_update && !!this.kernelUpdate.asset_url;
  }

  isKernelUpdateSkipped(version: string | null | undefined = this.kernelUpdate?.latest_version): boolean {
    const skipped = this.prefs?.skipped_kernel_update_version?.trim().replace(/^v/i, '');
    const target = version?.trim().replace(/^v/i, '');
    return !!skipped && !!target && skipped.toLowerCase() === target.toLowerCase();
  }

  async loadKernelVersionInfo(): Promise<void> {
    try {
      const info = await api.kernelVersionInfo();
      this.kernelInfo = info;
      if (info.current_version && this.info) {
        this.info = { ...this.info, kernel_version: info.current_version };
      }
    } catch {
      /* best effort */
    }
  }

  private applyKernelUpdateNotifications(
    info: api.KernelUpdateInfo,
    opts: { silent: boolean; allowStartupPrompt: boolean },
  ): void {
    if (opts.allowStartupPrompt && this.kernelStartupPromptPending) {
      this.kernelStartupPromptPending = false;
      if (info.has_update && !!info.asset_url && !this.isKernelUpdateSkipped(info.latest_version)) {
        if (!this.updateModalOpen && !this.confirmDialog) {
          this.kernelUpdateModalOpen = true;
        } else {
          this.notify('info', `发现内核新版本 ${info.latest_version}`, {
            detail: '点击顶部「内核更新」即可查看与更新',
          });
        }
      }
    }
    if (!opts.silent) {
      if (!info.has_update) {
        this.notify('ok', `内核已是最新版本（${info.latest_version}）`);
      } else if (!info.asset_url) {
        this.notify('info', `发现内核新版本 ${info.latest_version}（暂无当前平台安装包）`);
      } else {
        this.notify('info', `发现内核新版本 ${info.latest_version}`);
      }
    }
  }

  async checkKernelUpdates(opts?: {
    silent?: boolean;
    allowStartupPrompt?: boolean;
  }): Promise<api.KernelUpdateInfo | null> {
    const silent = opts?.silent ?? false;
    const allowStartupPrompt = opts?.allowStartupPrompt ?? false;
    if (this.kernelUpdating) return this.kernelUpdate;
    if (this.kernelCheckPromise) {
      if (!silent) this.kernelUpdateError = null;
      const info = await this.kernelCheckPromise;
      if (info) {
        this.applyKernelUpdateNotifications(info, { silent, allowStartupPrompt });
      }
      return info;
    }
    this.kernelChecking = true;
    if (!silent) this.kernelUpdateError = null;
    const run = (async (): Promise<api.KernelUpdateInfo | null> => {
      try {
        const info = await api.kernelCheckUpdate();
        this.kernelUpdate = info;
        this.kernelUpdateError = null;
        await this.loadKernelVersionInfo();
        return info;
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        if (!silent) {
          this.kernelUpdateError = msg;
          this.notify('err', `检查内核更新失败：${msg}`);
        }
        return null;
      } finally {
        this.kernelChecking = false;
      }
    })().finally(() => {
      if (this.kernelCheckPromise === run) this.kernelCheckPromise = null;
    });
    this.kernelCheckPromise = run;
    const info = await run;
    if (info) {
      this.applyKernelUpdateNotifications(info, { silent, allowStartupPrompt });
    }
    return info;
  }

  async applyKernelUpdate(): Promise<boolean> {
    if (this.kernelUpdating || this.kernelChecking) return false;
    if (this.exclusiveBusy) {
      this.notify('info', `正在${this.exclusiveBusy}，请稍候`);
      return false;
    }
    if (this.backendSwitching) {
      this.notify('info', '后台正在切换代理模式，请稍候');
      return false;
    }
    const label = '更新内核';
    this.exclusiveBusy = label;
    this.busyStack.push(label);
    this.busy = label;
    this.kernelUpdating = true;
    this.kernelUpdateError = null;
    try {
      const info = await api.kernelUpdate();
      this.kernelUpdate = info;
      if (this.isKernelUpdateSkipped(info.latest_version)) {
        void this.setPrefs({ skippedKernelUpdateVersion: '' });
      }
      await this.loadKernelVersionInfo();
      await this.refreshStatus();
      this.kernelUpdateModalOpen = false;
      this.notify('ok', `内核已更新到 ${info.latest_version}`);
      return true;
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      this.kernelUpdateError = msg;
      await this.loadKernelVersionInfo();
      await this.refreshStatus();
      this.notify('err', `更新内核失败：${msg}`);
      return false;
    } finally {
      this.kernelUpdating = false;
      this.exclusiveBusy = null;
      const i = this.busyStack.lastIndexOf(label);
      if (i >= 0) this.busyStack.splice(i, 1);
      this.busy = this.busyStack.length ? this.busyStack[this.busyStack.length - 1] : null;
    }
  }

  async skipKernelUpdateVersion(version: string): Promise<void> {
    if (!version) return;
    const ok = await this.setPrefs({ skippedKernelUpdateVersion: version });
    if (ok) {
      this.kernelStartupPromptPending = false;
      this.kernelUpdateModalOpen = false;
      this.notify('info', `已跳过内核 ${version} 的更新提醒`);
    }
  }

  startAutoKernelUpdateLoop(): void {
    this.stopAutoKernelUpdateLoop();
    if (this.prefs && !this.prefs.auto_check_kernel_updates) return;
    const tick = async () => {
      this.autoKernelUpdateTimer = null;
      if (this.prefs && !this.prefs.auto_check_kernel_updates) return;
      if (!this.kernelUpdating && !this.kernelChecking) {
        await this.checkKernelUpdates({
          silent: true,
          allowStartupPrompt: this.kernelStartupPromptPending,
        });
      }
      this.autoKernelUpdateTimer = setTimeout(() => void tick(), 3_600_000);
    };
    this.autoKernelUpdateTimer = setTimeout(() => void tick(), 3500);
  }

  private scheduleOnlineUpdateRetry(): void {
    if (this.pollSurface !== 'main') return;
    if (this.onlineUpdateRetryTimer) clearTimeout(this.onlineUpdateRetryTimer);
    this.onlineUpdateRetryTimer = setTimeout(() => {
      this.onlineUpdateRetryTimer = null;
      if (
        (this.prefs?.auto_check_updates ?? true) &&
        this.updateStartupPromptPending &&
        !this.appUpdateCheckPromise &&
        (!this.appUpdate || this.appUpdate.status === 'idle' || this.appUpdate.status === 'error')
      ) {
        void this.checkAppUpdates({ silent: true, allowStartupPrompt: true });
      }
      if (
        (this.prefs?.auto_check_kernel_updates ?? true) &&
        this.kernelStartupPromptPending &&
        !this.kernelUpdate
      ) {
        void this.checkKernelUpdates({ silent: true, allowStartupPrompt: true });
      }
    }, 1800);
  }

  async refreshStats(): Promise<void> {
    try {
      this.stats = await api.trafficStats();
    } catch {
      /* statistics are best-effort */
    }
  }

  async resetStats(): Promise<void> {
    const ok = await this.runVoid('重置流量统计', () => api.resetTrafficStats());
    if (ok) {
      this.notify('ok', '流量统计已重置');
      await this.refreshStats();
    }
  }

  async setMode(mode: 'direct' | 'system_proxy' | 'tun', enabled = true): Promise<boolean> {
    const res = await this.runExclusive('切换接入方式', async () => {
      const r = await api.setMode(mode, enabled);
      await this.refreshStatus();
      return r;
    });
    if (!res) return false;
    if (res.ok) {
      if (!this.kernelIsRunning()) {
        this.notify('info', res.mode === 'direct' ? '已关闭代理接入' : `已保存 ${modeLabel(res.mode)}，启动内核后生效`);
      } else if (res.mode === 'direct') {
        this.notify('info', '已关闭代理接入，内核保持运行');
      } else {
        this.notify('ok', `当前接入方式为 ${modeLabel(res.mode)}`);
      }
    } else {
      this.notify('err', res.message ?? `切换到 ${modeLabel(mode)} 失败`);
    }
    return res.ok;
  }

  async setRuleMode(mode: RuleMode): Promise<boolean> {
    const ok = await this.runExclusiveVoid('切换规则模式', async () => {
      await api.patchMode(mode);
      await this.refreshProxies();
    });
    if (ok) {
      this.seq.ruleMode += 1;
      this.ruleMode = mode;
      this.syncEgressKey();
      this.notify('ok', `规则模式：${ruleModeLabel(mode)}`);
      void this.refreshEgress();
    } else {
      // Whatever is running may already have changed the mode: re-read it.
      await this.refreshRuleMode();
    }
    return ok;
  }

  async kernelStart(): Promise<void> {
    const target = pickKernelStartProfile(this.profiles);
    if (!target) {
      if (this.profiles.length === 0) {
        this.notify('info', '请先导入订阅后再启动内核', {
          detail: '在「配置」页从订阅链接导入，或点击「扫描」检测本机其他 VPN 配置。',
        });
      } else {
        this.notify('err', '没有可用配置可启动内核', {
          detail: '当前配置均未通过校验或尚未同步内容，请在「配置」页刷新订阅或重新导入。',
        });
      }
      if (this.pollSurface === 'main') this.go('profiles');
      return;
    }
    const report = await this.runExclusive('启动内核', async () => {
      const r = await api.kernelStart(target.meta.id);
      await Promise.all([this.refreshProfiles(), this.refreshStatus()]);
      return r;
    });
    if (!report) return;
    this.lastReport = report;
    if (report.outcome.ok) {
      if (this.proxyEngaged()) {
        this.notify('ok', `内核已启动，代理运行中（${report.version ?? '—'}）`);
      } else {
        this.notify('info', '内核已启动（当前直连，未走代理）', {
          detail: '请开启「系统代理」或「虚拟网卡」开关，开启后应用流量才会经过代理。',
          durationMs: 6000,
        });
      }
    } else {
      this.notify('err', `启动失败：${report.error ?? report.outcome.error ?? '未知错误'}`, {
        durationMs: 6500,
      });
    }
  }

  async kernelStop(): Promise<void> {
    const ok = await this.runExclusiveVoid('停止内核', async () => {
      await api.kernelStop();
      await this.refreshStatus();
    });
    if (ok) this.notify('ok', '内核已停止，系统代理已按所有权还原');
  }
}

export function modeLabel(mode: string): string {
  if (mode === 'both') return '系统代理 + TUN';
  return mode === 'direct' ? '直连' : mode === 'system_proxy' ? '系统代理' : mode === 'tun' ? 'TUN' : mode;
}

export function ruleModeLabel(mode: string): string {
  return mode === 'rule' ? '规则' : mode === 'global' ? '全局' : mode === 'direct' ? '直连' : mode;
}

export const kernelStateLabel: Record<string, string> = {
  stopped: '已停止',
  starting: '启动中',
  verifying: '验证中',
  running: '运行中',
  reloading: '重载中',
  rolling_back: '回滚中',
  failed: '失败',
};

export const store = new AppStore();
