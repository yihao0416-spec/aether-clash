<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { fade, scale } from 'svelte/transition';
  import { cubicOut } from 'svelte/easing';
  import {
    store,
    ruleModeLabel,
    DASH_CARDS,
    type DashCardId,
  } from '../lib/store.svelte';
import {
  canProbeProxyEgress,
  isKernelTransitioning,
  isProxyEngaged,
  kernelStatusText,
  pickDisplayProfile,
  proxySwitchActive,
} from '../lib/profile-lifecycle';
import { exitNodeName } from '../lib/outbound-chain';
  import {
    formatBytes,
    splitBytes,
    formatRate,
    formatClock,
    formatAgo,
    formatDuration,
    daysUntil,
    delayClass,
    initialOf,
    quotaBarWidth,
    formatQuotaPercent,
    smoothTraffic,
  } from '../lib/format';
  import { orderedProxyGroups, resolveOutbound } from '../lib/outbound';
  import Icon from '../lib/Icon.svelte';
  import Flag from '../lib/Flag.svelte';
  import Select from '../lib/Select.svelte';
  import { detectCountryCode, stripFlagEmoji } from '../lib/flags';
  import ProxyDrawer from '../lib/ProxyDrawer.svelte';
  import ProfileDrawer from '../lib/ProfileDrawer.svelte';
  import * as api from '../lib/ipc';
import { DELAY_TIMEOUT_MS } from '../lib/ipc';
  import type { RuleMode, ConnectionEntry } from '../lib/ipc';

  const RULE_MODES: RuleMode[] = ['rule', 'global', 'direct'];

  /** Connectivity matrix: four sites probed through the selected node. */
  const SERVICES = [
    { id: 'google', label: 'Google', url: 'https://www.google.com/generate_204' },
    { id: 'github', label: 'GitHub', url: 'https://github.com' },
    { id: 'youtube', label: 'YouTube', url: 'https://www.youtube.com' },
    { id: 'openai', label: 'OpenAI', url: 'https://chat.openai.com' },
  ] as const;
  type ServiceId = (typeof SERVICES)[number]['id'];

  let starting = $state(false);
  /**
   * `{ key, ms }` per service. `key` is the exit the delay was measured
   * through (kernel session + node), so a reply that arrives after the
   * selection changed can never be shown under the new one.
   */
  let serviceResults = $state<Partial<Record<ServiceId, { key: string; ms: number }>>>({});
  let serviceTesting = $state(false);
  /** Invalidates older runs: only the newest run may commit results. */
  let serviceSeq = 0;
  /** Exit key of the run in flight / of the last finished run (not rendered). */
  const serviceRun: { key: string; last: string } = { key: '', last: '' };
  let connTab = $state<'live' | 'recent'>('live');
  let copied = $state(false);
  let refreshingConfig = $state(false);
  let hoverWeekDay = $state<number | null>(null);
  let dashRankDim = $state<'nodes' | 'domains'>('nodes');

  function speedGauge(ms: number | null): { pct: number; color: string; label: string } {
    if (ms === null) {
      return {
        pct: 0,
        color: 'var(--faint)',
        label: kernelRunning ? '点击测速' : '内核未运行',
      };
    }
    if (ms < 0) return { pct: 100, color: 'var(--bad)', label: '连接超时' };
    if (ms < 100) return { pct: Math.max(24, Math.min(96, 100 - ms * 0.25)), color: 'var(--ok)', label: '极速' };
    if (ms < 200) return { pct: Math.max(24, 100 - ms * 0.22), color: 'var(--ok)', label: '良好' };
    if (ms < 400) return { pct: Math.max(24, 100 - ms * 0.16), color: 'var(--warn)', label: '一般' };
    return { pct: 24, color: 'var(--bad)', label: '较慢' };
  }

  function platformLabel(p: string | undefined): string {
    if (!p) return '—';
    const low = p.toLowerCase();
    if (low === 'windows') return 'Windows';
    if (low === 'macos' || low === 'darwin') return 'macOS';
    if (low === 'linux') return 'Linux';
    return p;
  }

  let status = $derived(store.status);
  let activeProfile = $derived(pickDisplayProfile(store.profiles));
  let latest = $derived(store.traffic.length ? store.traffic[store.traffic.length - 1] : null);
  let kernelRunning = $derived(store.kernelIsRunning());
  let proxyEngaged = $derived(isProxyEngaged(status));
  let kernelBusy = $derived(isKernelTransitioning(status));
  let sysProxyOn = $derived(proxySwitchActive(status, 'system_proxy'));
  let tunOn = $derived(proxySwitchActive(status, 'tun'));

  let stateLabel = $derived(kernelStatusText(status));
  let stateCls = $derived(
    proxyEngaged
      ? 'ok'
      : status?.kernel_state === 'failed'
        ? 'bad'
        : kernelRunning || kernelBusy
          ? 'warn'
          : 'idle',
  );

  /** Visible tiles, in the user's order. */
  let visible = $derived(store.dashOrder.filter((id) => !store.dashHidden.includes(id)));
  /** Every card that is not on the board (offered by the card library). */
  let libraryCards = $derived(
    DASH_CARDS.filter((c) => store.dashHidden.includes(c.id)),
  );
  /** Name shown on the label that follows the pointer during a drag. */
  let ghostLabel = $derived(store.dashDragging ? labelOf(store.dashDragging) : '');

  // ---- Hero command card -----------------------------------------------
  let egress = $derived(canProbeProxyEgress(status, store.ruleMode) ? store.egress : null);
  let groups = $derived(orderedProxyGroups(store.proxyCatalog));
  /**
   * The outbound traffic actually leaves through, resolved from the proxy map
   * for the current outbound mode — never "the first group in the map": the
   * backend returns groups sorted by name, so `⚡ 自动选择` comes before the
   * `🚀 节点选择` group the built-in rules route through.
   */
  let outbound = $derived(resolveOutbound(store.proxies, store.ruleMode));
  let dashGroups = $derived.by(() => {
    const active = outbound.entry;
    if (!active || !kernelRunning) return groups;
    const idx = groups.findIndex((g) => g.name === active);
    if (idx <= 0) return groups;
    return [groups[idx], ...groups.slice(0, idx), ...groups.slice(idx + 1)];
  });
  let autoGroupName = $derived.by(() => {
    if (!kernelRunning) return null;
    for (const g of outbound.chain) {
      const t = store.proxies[g]?.type;
      if (t === 'URLTest' || t === 'Fallback' || t === 'LoadBalance') {
        return g;
      }
    }
    return null;
  });
  let currentNode = $derived(outbound.node);
  /** What a latency probe can be sent to (`null` when nothing is resolved). */
  let probeTarget = $derived(outbound.probe);

  /** Big headline: public egress IP when proxied, else explain what is happening. */
  let heroValue = $derived(
    egress?.ip ??
      (!kernelRunning
        ? '未连接'
        : status?.mode === 'direct'
          ? '未开启代理'
          : store.ruleMode === 'direct'
            ? '直连模式'
            : (currentNode ?? `端口 ${store.metrics?.mixed_port ?? '—'}`)),
  );
  // Always names the resolved outbound next to the exit country, so the card
  // visibly follows the node / mode the user picked on the 代理 page.
  let heroSub = $derived(
    egress
      ? `${egress.country_code ?? '—'} · ${currentNode ? stripFlagEmoji(currentNode) : '出口 IP'}`
      : !kernelRunning
        ? '内核未运行'
        : status?.mode === 'direct'
          ? '开启下方「系统代理」或「虚拟网卡」后走代理'
          : store.ruleMode === 'direct'
            ? '出站为直连模式，流量不经过代理'
            : currentNode
              ? stripFlagEmoji(currentNode)
              : '代理已开启',
  );
  let heroOrg = $derived(
    egress
      ? (egress.org ?? (currentNode ? stripFlagEmoji(currentNode) : '—'))
      : proxyEngaged && store.ruleMode !== 'direct' && currentNode
        ? stripFlagEmoji(currentNode)
        : '—',
  );
  const IP_TYPE_LABEL: Record<string, string> = {
    residential: '住宅',
    datacenter: '机房',
    mobile: '移动',
  };
  const QUALITY_META: Record<string, { label: string; cls: string }> = {
    excellent: { label: '优', cls: 'q-excellent' },
    good: { label: '良', cls: 'q-good' },
    fair: { label: '中', cls: 'q-fair' },
    poor: { label: '差', cls: 'q-poor' },
  };
  let heroIpCopied = $state(false);
  let heroTypeLabel = $derived(egress?.ip_type ? (IP_TYPE_LABEL[egress.ip_type] ?? null) : null);
  let heroQuality = $derived.by(() => {
    if (!egress) return null;
    const key = egress.quality ?? (egress.ip_type === 'residential' || egress.ip_type === 'mobile' ? 'excellent' : 'good');
    return QUALITY_META[key] ?? QUALITY_META.good;
  });
  let heroQualityTitle = $derived.by(() => {
    if (!egress) return '';
    const parts: string[] = [];
    if (heroTypeLabel) parts.push(`类型：${heroTypeLabel}`);
    const nodeDelay = currentNode ? store.proxyDelays[currentNode] : undefined;
    const ms = nodeDelay && nodeDelay > 0 ? nodeDelay : egress.latency_ms;
    if (ms != null) parts.push(`探测延迟：${ms} ms`);
    if (egress.is_proxy) parts.push('被探测库标记为代理出口');
    return parts.join(' · ') || '基于探测结果评估';
  });
  let heroRegionNode = $derived.by(() => {
    if (!egress) return heroSub;
    const cleanNode = currentNode ? stripFlagEmoji(currentNode) : '';
    if (!cleanNode) return egressFlagCode ?? '出口 IP';
    if (egressFlagCode && nodeFlagCode && egressFlagCode !== nodeFlagCode) {
      return `${cleanNode} · IP ${egressFlagCode}`;
    }
    return `${nodeFlagCode ?? egressFlagCode ?? '—'} · ${cleanNode}`;
  });
  async function copyHeroIp(): Promise<void> {
    const val = egress?.ip;
    if (!val) return;
    try {
      await navigator.clipboard.writeText(val);
      heroIpCopied = true;
      store.notify('ok', `已复制出口 IP：${val}`);
      setTimeout(() => (heroIpCopied = false), 1500);
    } catch {
      store.notify('err', '复制失败，请手动选择文本复制');
    }
  }

  /** Precomputed unit polar samples (zero trig inside rAF). */
  const WAVE_SAMPLES = 120;
  const WAVE_COS_T = new Float64Array(WAVE_SAMPLES);
  const WAVE_SIN_T = new Float64Array(WAVE_SAMPLES);
  const WAVE_COS_10 = new Float64Array(WAVE_SAMPLES);
  const WAVE_COS_7 = new Float64Array(WAVE_SAMPLES);
  for (let i = 0; i < WAVE_SAMPLES; i += 1) {
    const theta = (i / WAVE_SAMPLES) * Math.PI * 2;
    WAVE_COS_T[i] = Math.cos(theta);
    WAVE_SIN_T[i] = Math.sin(theta);
    WAVE_COS_10[i] = Math.cos(theta * 10);
    WAVE_COS_7[i] = Math.cos(theta * 7);
  }

  function clamp01(v: number): number {
    return v <= 0 ? 0 : v >= 1 ? 1 : v;
  }

  function smoothstep(edge0: number, edge1: number, x: number): number {
    const t = clamp01((x - edge0) / (edge1 - edge0));
    return t * t * (3 - 2 * t);
  }

  function easeOutCubic(x: number): number {
    const t = clamp01(x);
    return 1 - Math.pow(1 - t, 3);
  }

  function easeInOutCubic(x: number): number {
    const t = clamp01(x);
    return t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2;
  }

  /** Subtle ~2% organic settle without clipping SVG bounds. */
  function easeOutSoftBack(x: number): number {
    const t = clamp01(x);
    const c1 = 0.85;
    const c3 = c1 + 1;
    return 1 + c3 * Math.pow(t - 1, 3) + c1 * Math.pow(t - 1, 2);
  }

  function buildPolarWavePath(
    cx: number,
    cy: number,
    radius: number,
    amp: number,
    cosN: Float64Array,
  ): string {
    let d = '';
    for (let i = 0; i < WAVE_SAMPLES; i += 1) {
      const r = radius + amp * cosN[i];
      const x = cx + r * WAVE_COS_T[i];
      const y = cy + r * WAVE_SIN_T[i];
      d += `${i === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)} `;
    }
    return `${d}Z`;
  }

  function isReducedMotion(): boolean {
    if (typeof window === 'undefined') return true;
    if (document.documentElement.dataset.motion === 'reduced') return true;
    return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  }

  let orbMorph = $state(0);
  let orbInitialized = false;
  let orbRaf: number | null = null;

  function animateOrbMorph(target: number): void {
    if (orbRaf !== null) {
      cancelAnimationFrame(orbRaf);
      orbRaf = null;
    }
    if (isReducedMotion() || Math.abs(target - orbMorph) < 0.001) {
      orbMorph = target;
      return;
    }
    const from = orbMorph;
    const expanding = target > from;
    const duration = Math.max(140, (expanding ? 520 : 420) * Math.abs(target - from));
    const t0 = performance.now();
    const tick = (now: number) => {
      const p = clamp01((now - t0) / duration);
      const eased = expanding ? easeOutCubic(p) : easeInOutCubic(p);
      orbMorph = from + (target - from) * eased;
      if (p < 1) {
        orbRaf = requestAnimationFrame(tick);
      } else {
        orbMorph = target;
        orbRaf = null;
      }
    };
    orbRaf = requestAnimationFrame(tick);
  }

  onDestroy(() => {
    if (orbRaf !== null) {
      cancelAnimationFrame(orbRaf);
      orbRaf = null;
    }
  });

  /** Country/region code for the circular SVG flag (holds last flag while probing). */
  let heroProbing = $derived(store.egressProbing && !egress);
  let lastEgressFlag = $state<string | null>(null);
  $effect(() => {
    const code = detectCountryCode(egress?.country_code);
    if (code) lastEgressFlag = code;
  });
  let nodeFlagCode = $derived(
    proxyEngaged && store.ruleMode !== 'direct' ? detectCountryCode(currentNode) : null,
  );
  let egressFlagCode = $derived(detectCountryCode(egress?.country_code));
  let heroFlagCode = $derived(
    nodeFlagCode ?? egressFlagCode ?? (heroProbing && lastEgressFlag ? lastEgressFlag : null),
  );

  // Continuous morph sync with kernel state (instant on initial mount).
  $effect(() => {
    const target = proxyEngaged ? 1 : kernelRunning ? 0.5 : 0;
    untrack(() => {
      if (!orbInitialized) {
        orbInitialized = true;
        orbMorph = target;
        return;
      }
      animateOrbMorph(target);
    });
  });

  let ambR = $derived(44 + (186 - 44) * orbMorph);
  let ambA = $derived(15 * smoothstep(0.06, 0.92, orbMorph));
  let ambientWavePath = $derived(buildPolarWavePath(210, 210, ambR, ambA, WAVE_COS_7));
  let ambR2 = $derived(43 + (124 - 43) * smoothstep(0.08, 1, orbMorph));
  let ambA2 = $derived(9 * smoothstep(0.12, 0.96, orbMorph));
  let ambientInnerPath = $derived(buildPolarWavePath(210, 210, ambR2, ambA2, WAVE_COS_7));
  let ambStrokeOpacity = $derived(Math.max(0, 1 - orbMorph * 3.2));

  let orbOuterR = $derived(
    35.5 +
      (42.8 - 35.5) *
        (orbMorph > 0 && orbMorph < 1 ? Math.min(1.03, easeOutSoftBack(orbMorph)) : orbMorph),
  );
  let orbOuterA = $derived(4.4 * smoothstep(0.04, 0.9, orbMorph));
  let orbWavePath = $derived(buildPolarWavePath(50, 50, orbOuterR, orbOuterA, WAVE_COS_10));
  let orbCoreR = $derived(26.8 * easeOutCubic(clamp01((orbMorph - 0.05) / 0.9)));
  let orbCoreActive = $derived(orbMorph >= 0.4);
  let orbSpinning = $derived(kernelRunning || orbMorph > 0.015);

  // ---- Traffic card -----------------------------------------------------
  function clamp(v: number, lo: number, hi: number): number {
    return Math.min(hi, Math.max(lo, v));
  }

  /**
   * Catmull-Rom → cubic Bézier (tension 1/6) with control points clamped to
   * each segment's y-range: smooth curves, but never a dip below zero or an
   * overshoot above a neighbour that would draw a phantom spike.
   */
  function smoothPath(pts: { x: number; y: number }[]): string {
    if (pts.length < 2) return '';
    let d = `M${pts[0].x.toFixed(2)},${pts[0].y.toFixed(2)}`;
    for (let i = 0; i < pts.length - 1; i += 1) {
      const p0 = pts[i - 1] ?? pts[i];
      const p1 = pts[i];
      const p2 = pts[i + 1];
      const p3 = pts[i + 2] ?? p2;
      const lo = Math.min(p1.y, p2.y);
      const hi = Math.max(p1.y, p2.y);
      const c1x = p1.x + (p2.x - p0.x) / 6;
      const c1y = clamp(p1.y + (p2.y - p0.y) / 6, lo, hi);
      const c2x = p2.x - (p3.x - p1.x) / 6;
      const c2y = clamp(p2.y - (p3.y - p1.y) / 6, lo, hi);
      d += ` C${c1x.toFixed(2)},${c1y.toFixed(2)} ${c2x.toFixed(2)},${c2y.toFixed(2)} ${p2.x.toFixed(2)},${p2.y.toFixed(2)}`;
    }
    return d;
  }

  /**
   * Shared y-scale for both tracks: a 1024 B/s floor keeps idle traffic a flat
   * line, and 30% headroom stops a single low-rate sample from touching the
   * top of the card.
   */
  let chartPeak = $derived(store.traffic.reduce((m, p) => Math.max(m, p.up, p.down), 0));
  let chartMax = $derived(Math.max(1024, chartPeak * 1.3));

  let hoverUp = $state<number | null>(null);
  let hoverDown = $state<number | null>(null);
  let hoverDual = $state<number | null>(null);

  function scrubIndex(e: PointerEvent, count: number): number | null {
    if (count < 2) return null;
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    if (rect.width <= 0) return null;
    const ratio = clamp((e.clientX - rect.left) / rect.width, 0, 1);
    return Math.round(ratio * (count - 1));
  }

  function series(pick: (p: { up: number; down: number }) => number) {
    const pts = store.traffic;
    const w = 100;
    const h = 40;
    if (pts.length < 2) return { line: '', area: '', coords: [] as { x: number; y: number; raw: number }[] };
    // Smooth the samples themselves (5-point binomial): one 12 KB/s sample
    // between idle ticks becomes a soft mound instead of a needle.
    const rawValues = pts.map(pick);
    const values = smoothTraffic(rawValues);
    const coords = values.map((v, i) => ({
      x: 1 + (i / (values.length - 1)) * 98,
      y: 35 - Math.min(1, v / chartMax) * 29,
      raw: rawValues[i],
    }));
    const line = smoothPath(coords);
    return { line, area: `${line} L${coords[coords.length - 1].x.toFixed(2)},${h} L${coords[0].x.toFixed(2)},${h} Z`, coords };
  }

  let upSeries = $derived(series((p) => p.up));
  let downSeries = $derived(series((p) => p.down));
  let upTip = $derived(upSeries.coords.length ? upSeries.coords[upSeries.coords.length - 1] : null);
  let downTip = $derived(downSeries.coords.length ? downSeries.coords[downSeries.coords.length - 1] : null);
  let peakUp = $derived(store.traffic.length ? Math.max(...store.traffic.map((p) => p.up)) : 0);
  let peakDown = $derived(store.traffic.length ? Math.max(...store.traffic.map((p) => p.down)) : 0);
  let upNow = $derived(splitBytes(latest?.up ?? 0));
  let downNow = $derived(splitBytes(latest?.down ?? 0));

  // ---- Profile quota ----------------------------------------------------
  let userinfo = $derived(activeProfile?.meta.userinfo ?? null);
  let used = $derived(userinfo ? (userinfo.upload ?? 0) + (userinfo.download ?? 0) : 0);
  let total = $derived(userinfo?.total ?? 0);
  let expireDays = $derived(daysUntil(userinfo?.expire));

  // Quota maths is shared with the 配置 page and drawer: 1.13 GB / 1 TB reads
  // `0.1%` and draws a visible sliver (≥ 2%) everywhere instead of 0 px.
  let usedText = $derived(formatQuotaPercent(used, total));

  /** Where the used part of the quota bar ends (0–100), 0 when unused/unknown. */
  let waveEnd = $derived(quotaBarWidth(used, total));
  const WAVE_AMP = 2.05;
  const WAVE_LENGTH = 7.4;

  /** Y position on the sine wave for a given X, so the endpoint dot sits on the curve. */
  let waveEndY = $derived(
    waveEnd ? 4 - Math.sin((waveEnd / WAVE_LENGTH) * Math.PI * 2) * WAVE_AMP : 4,
  );

  /** Sine wave for the used part of the quota bar (viewBox 100×8). */
  let wavePath = $derived.by(() => {
    if (!waveEnd) return '';
    // Always show a visible sliver: a hairline at 0.05% would read as "empty".
    const end = waveEnd;
    let d = '';
    for (let x = 0; x <= end + 0.01; x += 0.5) {
      const y = 4 - Math.sin((x / WAVE_LENGTH) * Math.PI * 2) * WAVE_AMP;
      d += `${x === 0 ? 'M' : 'L'}${x.toFixed(2)},${y.toFixed(2)} `;
    }
    return d.trim();
  });

  // ---- Memory / network -------------------------------------------------
  let appMem = $derived(store.metrics?.app_memory_bytes ?? 0);
  let kernelMem = $derived(kernelRunning ? (store.metrics?.kernel_memory_bytes ?? 0) : 0);
  let memTotal = $derived(appMem + kernelMem);
  let appPct = $derived(memTotal > 0 ? (appMem / memTotal) * 100 : 0);
  let kernelPct = $derived(memTotal > 0 ? (kernelMem / memTotal) * 100 : 0);

  // ---- Services ---------------------------------------------------------
  /**
   * What a delay belongs to: the kernel instance (session + config version +
   * which kernel serves traffic), the outbound mode and the **resolved**
   * outbound (entry group → final node). A restart re-selects the same node
   * name, and a manual pick inside a nested group changes the leaf only, so
   * all of it is part of the key.
   */
  function serviceKey(): string {
    return [
      store.sessionId,
      store.status?.last_good ?? '',
      status?.mode ?? '',
      store.ruleMode,
      outbound.entry ?? '',
      outbound.node ?? '',
      outbound.unresolved ?? '',
    ].join('|');
  }
  function serviceMs(id: ServiceId): number | null {
    const r = serviceResults[id];
    return r && probeTarget && r.key === serviceKey() ? r.ms : null;
  }
  function serviceText(id: ServiceId): string {
    const ms = serviceMs(id);
    if (ms === null) return '—';
    return ms < 0 ? '超时' : `${ms} ms`;
  }
  function serviceCls(id: ServiceId): string {
    const ms = serviceMs(id);
    if (ms === null) return 'delay-none';
    return ms < 0 ? 'delay-bad' : delayClass(ms);
  }

  /** Drop every result and invalidate the run in flight (the exit changed). */
  function invalidateServices(): void {
    serviceSeq += 1;
    serviceRun.key = '';
    serviceRun.last = '';
    serviceTesting = false;
    serviceResults = {};
  }

  /**
   * Probe all four sites through the outbound that is resolved **right now**
   * (`resolveOutbound`: the group the rules / global mode route through,
   * followed down to its selection — `DIRECT` in direct mode).
   *
   * A run for a previous exit never blocks a new one: bumping `serviceSeq`
   * invalidates it, so switching node or outbound mode mid-probe still yields a
   * complete, current set of delays.
   */
  async function runServiceTest(): Promise<void> {
    const node = probeTarget;
    if (!node || !kernelRunning) return;
    const key = serviceKey();
    if (serviceTesting && serviceRun.key === key) return; // already running for this exit
    const seq = ++serviceSeq;
    serviceRun.key = key;
    serviceTesting = true;
    serviceResults = {};
    try {
      await Promise.all(
        SERVICES.map(async (svc) => {
          let ms: number;
          try {
            ms = await api.proxyDelay(node, svc.url, DELAY_TIMEOUT_MS);
          } catch {
            ms = -1;
          }
          // Superseded by a newer run, or the exit changed while in flight.
          if (seq !== serviceSeq || key !== serviceKey()) return;
          serviceResults = { ...serviceResults, [svc.id]: { key, ms } };
        }),
      );
      if (seq !== serviceSeq || key !== serviceKey()) return;
      serviceRun.last = key;
    } finally {
      if (seq === serviceSeq) {
        serviceTesting = false;
        serviceRun.key = '';
      }
    }
  }

  // One automatic probe per exit (see `serviceKey`). A change of exit clears
  // the old delays immediately and starts a complete new run. `serviceRun` is
  // plain (non-reactive) state, and the probe itself runs inside `untrack`, so
  // the effect can never loop on its own writes.
  $effect(() => {
    const running = kernelRunning;
    const node = probeTarget;
    const key = serviceKey();
    if (!running || !node) {
      untrack(invalidateServices);
      return;
    }
    if (key === serviceRun.last || key === serviceRun.key) return;
    untrack(() => {
      invalidateServices();
      void runServiceTest();
    });
  });

  // ---- Live connections -------------------------------------------------
  let conns = $derived(store.connections);
  let tcpCount = $derived(conns.filter((c) => (c.metadata?.network ?? '').toLowerCase() === 'tcp').length);
  let udpCount = $derived(conns.length - tcpCount);
  let rows = $derived(conns.slice(0, 200));

  function procName(c: ConnectionEntry): string {
    const p = c.metadata?.processPath;
    if (!p) return '';
    const base = p.split(/[\\/]/).pop() ?? p;
    return base;
  }
  function sourceText(c: ConnectionEntry): string {
    const proc = procName(c);
    if (proc) return proc;
    const ip = c.metadata?.sourceIP;
    return ip ? `${ip}${c.metadata?.sourcePort ? `:${c.metadata.sourcePort}` : ''}` : '—';
  }
  function targetText(c: ConnectionEntry): string {
    const host = c.metadata?.host || c.metadata?.destinationIP || '—';
    const port = c.metadata?.destinationPort;
    return port ? `${host}:${port}` : host;
  }
  function protoText(c: ConnectionEntry): string {
    return (c.metadata?.network || c.metadata?.type || '—').toUpperCase();
  }
  function ruleText(c: ConnectionEntry): string {
    if (!c.rule) return '—';
    return c.rulePayload ? `${c.rule} · ${c.rulePayload}` : c.rule;
  }
  function exitText(c: ConnectionEntry): string {
    return exitNodeName(c.chains) ?? '—';
  }
  function connAge(c: ConnectionEntry): string {
    if (!c.start) return '—';
    const ms = Date.parse(c.start);
    if (Number.isNaN(ms)) return '—';
    return formatDuration((Date.now() - ms) / 1000);
  }

  // ---- Actions ----------------------------------------------------------
  function labelOf(id: DashCardId): string {
    return DASH_CARDS.find((c) => c.id === id)?.label ?? id;
  }

  /** Flip one of the two "top level" proxy switches (system proxy / TUN). */
  async function toggleProxySwitch(kind: 'system_proxy' | 'tun', el: HTMLInputElement): Promise<void> {
    // The store serialises kernel / proxy state changes (`runExclusive`): a
    // second click while the first waits for an administrator prompt is refused
    // there, so this only has to guard its own start-then-switch sequence.
    if (starting || store.busy || store.backendSwitching) {
      el.checked = store.status?.mode === kind;
      return;
    }
    const active = store.status?.mode === kind;
    try {
      if (active) {
        await store.setMode('direct');
        return;
      }
      if (!store.kernelIsRunning()) {
        starting = true;
        await store.kernelStart();
        starting = false;
      }
      if (store.kernelIsRunning()) {
        await store.setMode(kind);
      } else {
        if (store.status?.kernel_state !== 'stopped' && store.status?.kernel_state !== 'failed') {
          store.notify('err', '内核尚未就绪，请稍候重试');
        }
      }
    } finally {
      // The checkbox is a controlled input: mirror the authoritative mode so a
      // failed switch never leaves the UI showing "on".
      el.checked = proxySwitchActive(store.status, kind);
    }
  }

  async function toggleKernel(): Promise<void> {
    if (store.busy || store.backendSwitching || starting || kernelBusy) return;
    if (kernelRunning) await store.kernelStop();
    else await store.kernelStart();
  }

  async function copyLanIp(): Promise<void> {
    const ip = store.metrics?.local_ip;
    if (!ip) return;
    try {
      await navigator.clipboard.writeText(ip);
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      store.notify('err', '复制失败，请手动选择文本复制');
    }
  }

  async function refreshProfile(): Promise<void> {
    const id = activeProfile?.meta.id;
    if (!id) {
      store.go('profiles');
      return;
    }
    refreshingConfig = true;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      await Promise.all([store.profileActions.refreshProfileContent(id), minSpin]);
    } finally {
      refreshingConfig = false;
    }
  }
  // ---- Edit mode: pointer-based reorder + resize -------------------------
  // Deliberately **not** HTML5 drag-and-drop: with Tauri's file-drop handler
  // enabled (the default on Windows) WebView2 swallows the `dragstart` /
  // `dragover` events, and a `draggable` card also turns its own buttons,
  // selects and scroll areas into drag sources. Pointer events work in every
  // webview and leave the controls inside a card clickable.

  /** Pointer travel (px) before a press becomes a drag. */
  const DRAG_THRESHOLD_PX = 6;
  /** Vertical travel (px) before dragging the corner grip sets an explicit pixel height. */
  const HEIGHT_DRAG_THRESHOLD_PX = 10;
  /** Approximate vertical space used by edit-mode controls + bottom grip padding. */
  const EDIT_CHROME_H = 78;
  /** Width choices offered by the size select (the corner handle can pick any). */
  const SPAN_OPTIONS: { span: number; label: string }[] = [
    { span: 3, label: '小 · 1/4 宽' },
    { span: 4, label: '1/3 宽' },
    { span: 5, label: '5 列' },
    { span: 6, label: '中 · 1/2 宽' },
    { span: 7, label: '7 列' },
    { span: 8, label: '2/3 宽' },
    { span: 9, label: '3/4 宽' },
    { span: 10, label: '10 列' },
    { span: 11, label: '11 列' },
    { span: 12, label: '通栏' },
  ];
  const HEIGHT_PRESETS = [
    { value: 'auto', label: '自动高度' },
    { value: '160', label: '紧凑 · 160px' },
    { value: '220', label: '标准 · 220px' },
    { value: '280', label: '偏高 · 280px' },
    { value: '360', label: '大号 · 360px' },
    { value: '440', label: '超大 · 440px' },
    { value: 'tall', label: '跨两行' },
  ] as const;

  function minCardHeight(id: DashCardId): number {
    if (id === 'sysproxy' || id === 'tun' || id === 'outbound') return 58;
    if (id === 'connections') return 200;
    return 132;
  }

  function heightSelectValue(id: DashCardId): string {
    const h = store.getDashCardHeight(id);
    if (h !== null) {
      return HEIGHT_PRESETS.some((p) => p.value === String(h)) ? String(h) : `px:${h}`;
    }
    return store.isDashCardTall(id) ? 'tall' : 'auto';
  }

  function heightOptionsFor(id: DashCardId): { value: string; label: string }[] {
    const h = store.getDashCardHeight(id);
    const list: { value: string; label: string }[] = HEIGHT_PRESETS.map((p) => ({
      value: p.value,
      label: p.label,
    }));
    if (h !== null && !HEIGHT_PRESETS.some((p) => p.value === String(h))) {
      list.push({ value: `px:${h}`, label: `自定义 · ${h}px` });
    }
    return list;
  }

  function onHeightSelect(id: DashCardId, next: string): void {
    const span = store.getDashCardSpan(id);
    if (next === 'auto') {
      store.setDashCardSize(id, span, false, null);
    } else if (next === 'tall') {
      store.setDashCardSize(id, span, true, null);
    } else {
      const px = Number.parseInt(next.replace(/^px:/, ''), 10);
      if (Number.isFinite(px)) store.setDashCardSize(id, span, false, px);
    }
  }

  interface MoveDrag {
    kind: 'move';
    id: DashCardId;
    pointerId: number;
    startX: number;
    startY: number;
    /** `true` once the pointer passed the threshold (a real drag, not a click). */
    active: boolean;
  }

  interface ResizeDrag {
    kind: 'resize';
    id: DashCardId;
    pointerId: number;
    startX: number;
    startY: number;
    span: number;
    tall: boolean;
    startHeight: number;
    heightActive: boolean;
    /** Width of one grid column at the moment the drag started. */
    columnWidth: number;
  }

  let gridEl = $state<HTMLElement | undefined>(undefined);
  /** Floating label that follows the pointer while a card is being dragged. */
  let ghost = $state<{ x: number; y: number } | null>(null);
  let resizing = $state<DashCardId | null>(null);
  let drag: MoveDrag | ResizeDrag | null = null;

  /** Width (px) of one column of the 12-column Bento grid. */
  function columnWidth(): number {
    if (!gridEl) return 0;
    const rect = gridEl.getBoundingClientRect();
    const gap = parseFloat(getComputedStyle(gridEl).columnGap || '0') || 0;
    return Math.max(1, (rect.width - gap * 11) / 12);
  }

  /**
   * Controls inside a card must keep working: they never start a drag.
   *
   * The match is deliberately limited to descendants of **this** card. `.scroll`
   * also sits on the page container (`<main class="content scroll">`), which is
   * an ancestor of every card — an unscoped `closest('.scroll')` therefore
   * matched on every press and dragging could never start at all.
   */
  function blocksDrag(target: EventTarget | null, card: HTMLElement): boolean {
    if (!(target instanceof Element)) return false;
    const control = target.closest('button, input, select, textarea, a, label, .scroll');
    return !!control && card.contains(control);
  }

  /** The card under a viewport point (`null` outside the grid / over itself). */
  function cardAt(x: number, y: number): DashCardId | null {
    const tile = document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-card-id]');
    const id = tile?.dataset.cardId;
    return id && DASH_CARDS.some((c) => c.id === id) ? (id as DashCardId) : null;
  }

  function startDrag(e: PointerEvent, id: DashCardId, el: HTMLElement): void {
    if (!store.dashEditing || drag || e.button !== 0 || blocksDrag(e.target, el)) return;
    drag = {
      kind: 'move',
      id,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      active: false,
    };
    try {
      el.setPointerCapture(e.pointerId);
    } catch {
      /* a synthetic pointer cannot be captured: the drag still works */
    }
  }

  function startResize(e: PointerEvent, id: DashCardId, handleEl: HTMLElement): void {
    if (!store.dashEditing || drag || e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const cardEl = handleEl.closest<HTMLElement>('[data-card-id]');
    const savedHeight = store.getDashCardHeight(id);
    const measuredHeight = cardEl
      ? Math.max(minCardHeight(id), Math.round(cardEl.getBoundingClientRect().height - EDIT_CHROME_H))
      : minCardHeight(id);
    drag = {
      kind: 'resize',
      id,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      span: store.getDashCardSpan(id),
      tall: store.isDashCardTall(id),
      startHeight: savedHeight ?? measuredHeight,
      heightActive: savedHeight !== null,
      columnWidth: Math.max(1, columnWidth()),
    };
    resizing = id;
    try {
      handleEl.setPointerCapture(e.pointerId);
    } catch {
      /* see startDrag */
    }
  }

  function moveDrag(e: PointerEvent): void {
    if (!drag || e.pointerId !== drag.pointerId) return;
    if (drag.kind === 'move') {
      if (!drag.active) {
        if (Math.hypot(e.clientX - drag.startX, e.clientY - drag.startY) < DRAG_THRESHOLD_PX) {
          return;
        }
        drag.active = true;
        store.dashDragging = drag.id;
      }
      ghost = { x: e.clientX, y: e.clientY };
      store.dashDragOver = cardAt(e.clientX, e.clientY);
      return;
    }
    // Corner arc grip: horizontal drag changes column span; vertical drag sets
    // an exact pixel height (snapped to 8px increments).
    const nextSpan = Math.max(
      3,
      Math.min(12, drag.span + Math.round((e.clientX - drag.startX) / drag.columnWidth)),
    );
    const dy = e.clientY - drag.startY;
    if (!drag.heightActive && Math.abs(dy) >= HEIGHT_DRAG_THRESHOLD_PX) {
      drag.heightActive = true;
    }
    if (drag.heightActive) {
      const nextHeight = Math.max(
        minCardHeight(drag.id),
        Math.min(640, Math.round((drag.startHeight + dy) / 8) * 8),
      );
      if (nextSpan !== store.getDashCardSpan(drag.id) || nextHeight !== store.getDashCardHeight(drag.id)) {
        store.setDashCardSize(drag.id, nextSpan, false, nextHeight);
      }
    } else if (nextSpan !== store.getDashCardSpan(drag.id)) {
      store.setDashCardSize(drag.id, nextSpan, drag.tall, null);
    }
  }

  function endDrag(e: PointerEvent): void {
    if (!drag || e.pointerId !== drag.pointerId) return;
    const current = drag;
    drag = null;
    ghost = null;
    resizing = null;
    if (current.kind === 'move' && current.active) {
      const over = store.dashDragOver;
      if (over && over !== current.id) store.moveDashCardTo(current.id, over);
    }
    store.dashDragging = null;
    store.dashDragOver = null;
  }

  /** The gesture was taken away (touch scroll, focus loss): never apply it. */
  function cancelDrag(): void {
    drag = null;
    ghost = null;
    resizing = null;
    store.dashDragging = null;
    store.dashDragOver = null;
  }

  /** Leaving edit mode mid-drag must not leave a ghost or a stuck highlight. */
  $effect(() => {
    if (!store.dashEditing) {
      drag = null;
      ghost = null;
      resizing = null;
      untrack(() => {
        store.dashDragging = null;
        store.dashDragOver = null;
      });
    }
  });

  /** Width handler (preserving current height / tall mode). */
  function handleWidthResize(id: DashCardId, span: number): void {
    const h = store.getDashCardHeight(id);
    if (h !== null) store.setDashCardSize(id, span, false, h);
    else store.setDashCardSize(id, span, store.isDashCardTall(id), null);
  }

  /** Card library */
  function openLibrary(): void {
    store.dashLibraryOpen = true;
  }

  function closeLibrary(): void {
    store.dashLibraryOpen = false;
  }

  async function confirmResetDashLayout(): Promise<void> {
    const confirmed = await store.confirm({
      title: '恢复默认布局',
      message: '确定恢复仪表盘默认布局吗？',
      detail: '当前自定义的卡片顺序、显隐与尺寸设置都会被重置。',
      confirmText: '恢复默认',
      cancelText: '取消',
      tone: 'warn',
      icon: 'reset',
    });
    if (!confirmed) return;
    store.resetDashLayout();
    store.notify('ok', '已恢复默认仪表盘布局');
  }

  function onWindowKeydown(e: KeyboardEvent): void {
    if (store.confirmDialog) return;
    if (e.key === 'Escape' && store.dashLibraryOpen) {
      e.preventDefault();
      closeLibrary();
    }
  }

  function getCardDescription(id: string): string {
    const descriptions: Record<string, string> = {
      status: '连接指挥：状态、出口 IP 与电源键',
      upload: '实时上传速率、峰值与曲线',
      download: '实时下载速率、峰值与曲线',
      outbound: '出站模式：规则 / 全局 / 直连',
      traffic: '实时上下行双轨趋势曲线',
      sysproxy: '系统代理开关',
      tun: '虚拟网卡（TUN）开关',
      lanip: '内网 IP 复制与混合端口',
      config: '当前订阅、流量配额与到期时间',
      services: '常用站点连通性测速',
      memory: '应用与内核内存占用',
      connections: '实时连接 / 最近请求列表',
      groups: '策略组快捷入口',
      system: '内存占用、内网 IP 与混合端口（合并）',
      today: '今日上传/下载流量统计',
      week: '近 7 天流量趋势图表',
      top_rank: '流量最高的节点或域名排行',
      quick_speed: '当前节点延迟与一键测速',
      kernel_info: '内核版本与更新检查',
      quick_actions: '快捷操作：刷新订阅、断开连接、复制代理地址',
      mini_logs: '最近 8 条内核日志',
      uptime: '运行时长与连接摘要',
    };
    return descriptions[id] || '';
  }

  async function closeAllConnections(): Promise<void> {
    if (!kernelRunning) return;
    try {
      await api.closeConnections();
      store.notify('ok', '已断开所有连接');
      await store.refreshConnections();
    } catch (e) {
      store.notify('err', `断开连接失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }

  async function copyProxyAddress(): Promise<void> {
    const port = store.metrics?.mixed_port ?? 7890;
    const address = `http://127.0.0.1:${port}`;
    try {
      await navigator.clipboard.writeText(address);
      store.notify('ok', `已复制代理地址：${address}`);
    } catch (e) {
      store.notify('err', `复制失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }
</script>

<svelte:window onkeydown={onWindowKeydown} />

{#if store.health}
  <div class="banner" role="alert">
    <Icon name="alert" size={16} />
    <span>{store.health}</span>
    <span class="spacer"></span>
    <button type="button" class="ghost sm" onclick={() => store.dismissHealth()}>知道了</button>
  </div>
{/if}

<div class="page dash">
  <header class="page-head">
    <h1>仪表盘</h1>
    <span class="spacer"></span>
    {#if store.dashEditing}
      <button type="button" class="round-btn" title="恢复默认布局" aria-label="恢复默认布局" onclick={() => void confirmResetDashLayout()}>
        <Icon name="reset" size={15} />
      </button>
      <button type="button" class="round-btn on" title="完成编辑" aria-label="完成编辑" onclick={() => (store.dashEditing = false)}>
        <Icon name="check" size={15} />
      </button>
    {:else}
      <button
        type="button"
        class="round-btn {store.appearanceOpen ? 'on' : ''}"
        title="外观与主题"
        aria-label="外观与主题"
        aria-expanded={store.appearanceOpen}
        onclick={() => (store.appearanceOpen = !store.appearanceOpen)}
      >
        <Icon name="palette" size={15} />
      </button>
      <button type="button" class="round-btn" title="编辑卡片" aria-label="编辑卡片" onclick={() => (store.dashEditing = true)}>
        <Icon name="edit" size={15} />
      </button>
    {/if}
  </header>

  {#if store.dashEditing}
    <div class="editor-bar">
      <div class="row">
        <p class="hint" style="margin:0">
          按住卡片拖动调整顺序；拖动右下角弧形把手自由调整宽高；✕ 移除卡片。
        </p>
        <span class="spacer"></span>
        <button type="button" class="sm" onclick={openLibrary}>
          <Icon name="plus" size={12} />添加卡片
        </button>
      </div>
    </div>
  {/if}

  <div class="bento" bind:this={gridEl}>
    {#each visible as id (id)}
      <!-- The card is a non-interactive <section>; the pointer handlers are the
           edit-mode drag source (the keyboard path is the 上移 / 下移 buttons). -->
      {@const customH = store.getDashCardHeight(id)}
      <!-- svelte-ignore a11y_no_static_element_interactions, a11y_no_noninteractive_element_interactions -->
      <section
        class="tile span{store.getDashCardSpan(id)}"
        class:tall={customH === null && store.isDashCardTall(id)}
        class:custom-h={customH !== null}
        class:compact={id === 'sysproxy' || id === 'tun'}
        class:outbound-tile={id === 'outbound'}
        class:groups-tile={id === 'groups'}
        class:switch-on={(id === 'sysproxy' && sysProxyOn) || (id === 'tun' && tunOn)}
        class:editing={store.dashEditing}
        class:has-table={id === 'connections'}
        class:dragging={store.dashDragging === id}
        class:drag-over={store.dashDragOver === id && store.dashDragging !== id}
        class:resizing={resizing === id}
        data-card-id={id}
        style={customH !== null ? `--card-h:${customH}px` : undefined}
        onpointerdown={(e) => startDrag(e, id, e.currentTarget as HTMLElement)}
        onpointermove={moveDrag}
        onpointerup={endDrag}
        onpointercancel={cancelDrag}
      >
        {#if store.dashEditing}
          <div class="card-tools">
            <span class="muted small">{labelOf(id)}</span>
            <span class="spacer"></span>
            {#if store.dashSizes[id]}
              <button
                type="button"
                class="round-btn sm"
                title="恢复默认尺寸"
                aria-label="恢复 {labelOf(id)} 的默认尺寸"
                onclick={() => store.resetDashCardSize(id)}
              >
                <Icon name="reset" size={12} />
              </button>
            {/if}
            <button type="button" class="round-btn sm" title="上移" aria-label="上移 {labelOf(id)}" onclick={() => store.moveDashCard(id, -1)}>
              <Icon name="upload" size={12} />
            </button>
            <button type="button" class="round-btn sm" title="下移" aria-label="下移 {labelOf(id)}" onclick={() => store.moveDashCard(id, 1)}>
              <Icon name="download" size={12} />
            </button>
            <button type="button" class="round-btn sm" title="移除卡片" aria-label="移除 {labelOf(id)}" onclick={() => store.removeDashCard(id)}>
              <Icon name="x" size={12} />
            </button>
          </div>
          <!-- Width + height controls (the curved corner grip is the mouse shortcut) -->
          <div class="size-controls">
            <Select
              size="sm"
              ariaLabel="{labelOf(id)} 宽度"
              value={String(store.getDashCardSpan(id))}
              options={SPAN_OPTIONS.map((o) => ({ value: String(o.span), label: o.label }))}
              onchange={(next) => handleWidthResize(id, Number.parseInt(next, 10))}
            />
            <Select
              size="sm"
              ariaLabel="{labelOf(id)} 高度"
              value={heightSelectValue(id)}
              options={heightOptionsFor(id)}
              onchange={(next) => onHeightSelect(id, next)}
            />
          </div>
          {#if resizing === id}
            <span class="resize-badge num" aria-hidden="true">
              {store.getDashCardSpan(id)} 列 · {customH !== null ? `${customH}px` : store.isDashCardTall(id) ? '跨两行' : '自动高'}
            </span>
          {/if}
          <!-- Sleek curved arc grip: drag horizontally for width, vertically for height. -->
          <button
            type="button"
            class="resize-handle"
            title="拖动调整宽度与高度"
            aria-label="调整 {labelOf(id)} 的宽度与高度"
            onpointerdown={(e) => startResize(e, id, e.currentTarget as HTMLElement)}
          >
            <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true">
              <path d="M13 5.5A7.5 7.5 0 0 1 5.5 13" />
            </svg>
          </button>
        {/if}

        {#if id === 'status'}
          <!-- Aether Clash expressive command card: concentric radial liquid
               permeation wave, continuous polar-wave morphing power orb with
               radial inner core bloom, probing shimmer skeletons, and flag orbit. -->
          <div class="hero" class:running={kernelRunning}>
            <div class="hero-info">
              <div class="tile-head">
                <Icon name="shield" size={14} />
                <span class="label">状态</span>
                <span class="badge {stateCls}"><span class="dot {stateCls}" class:pulse={stateCls === 'ok'}></span>{stateLabel}</span>
              </div>
              <div class="hero-main">
                <div class="hero-flag-wrap" class:running={kernelRunning} class:probing={heroProbing}>
                  {#if heroProbing}
                    <svg class="flag-orbit" viewBox="0 0 54 54" aria-hidden="true">
                      <circle class="flag-orbit-track" cx="27" cy="27" r="24.5" />
                      <circle class="flag-orbit-arc" cx="27" cy="27" r="24.5" />
                    </svg>
                  {:else}
                    <span class="flag-radar" aria-hidden="true"></span>
                  {/if}
                  {#key heroFlagCode ?? 'none'}
                    <div class="flag-flip">
                      <Flag code={heroFlagCode} size={44} shape="circle" />
                    </div>
                  {/key}
                </div>
                <div class="hero-text">
                  {#if heroProbing}
                    <span class="hero-skel skel-ip" aria-hidden="true"></span>
                    <div class="hero-skel-row" aria-hidden="true">
                      <span class="hero-skel skel-pill"></span>
                      <span class="hero-skel skel-pill sm"></span>
                    </div>
                  {:else}
                    {#if egress?.ip}
                      <button
                        type="button"
                        class="hero-ip-btn"
                        title="点击复制出口 IP"
                        onclick={() => void copyHeroIp()}
                      >
                        <strong class="hero-ip num ellipsis">{heroValue}</strong>
                        {#if heroIpCopied}
                          <span class="ip-copied"><Icon name="check" size={13} stroke={2.4} class="pop-once" /></span>
                        {/if}
                      </button>
                    {:else}
                      <strong class="hero-ip num ellipsis" title={heroValue}>{heroValue}</strong>
                    {/if}
                    {#key `${heroValue}|${heroTypeLabel ?? ''}|${heroQuality?.label ?? ''}`}
                      {#if egress}
                        <div class="hero-tags">
                          {#if heroTypeLabel}
                            <span class="ip-pill type">{heroTypeLabel}</span>
                          {/if}
                          {#if heroQuality}
                            <span class="ip-pill quality {heroQuality.cls}" title={heroQualityTitle}>{heroQuality.label}</span>
                          {/if}
                          {#if autoGroupName}
                            <span
                              class="ip-pill auto"
                              title={`由「${autoGroupName}」自动测速切换；点击策略组可手动固定节点`}
                            >自动</span>
                          {/if}
                          <span class="muted small ellipsis" title={heroRegionNode}>{heroRegionNode}</span>
                        </div>
                      {:else if kernelRunning && store.egressFailed}
                        <div class="hero-sub-row">
                          <span class="muted small ellipsis" title={heroSub}>{heroSub}</span>
                          <button
                            type="button"
                            class="hero-reprobe"
                            title="出口 IP 探测超时，点击立即重新探测"
                            onclick={() => void store.refreshEgress(true)}
                          >
                            <Icon name="refresh" size={11} />
                            <span>重新探测</span>
                          </button>
                        </div>
                      {:else}
                        <span class="muted small ellipsis" title={heroSub}>{heroSub}</span>
                      {/if}
                    {/key}
                  {/if}
                </div>
              </div>
              <div class="hero-meta">
                <div>
                  <span class="muted small">运行时长</span>
                  <strong class="num">{kernelRunning ? formatClock(store.metrics?.uptime_secs ?? 0) : '—'}</strong>
                </div>
                <div>
                  <span class="muted small">组织</span>
                  {#if heroProbing}
                    <span class="hero-skel skel-org" aria-hidden="true"></span>
                  {:else}
                    <strong class="ellipsis" title={heroOrg}>{heroOrg}</strong>
                  {/if}
                </div>
                <div>
                  <span class="muted small">混合端口</span>
                  <strong class="num">{store.metrics?.mixed_port ?? '—'}</strong>
                </div>
              </div>
            </div>
            <div class="hero-ctl">
              <svg
                class="orb-ambient"
                class:spinning={orbSpinning}
                viewBox="0 0 420 420"
                aria-hidden="true"
              >
                <defs>
                  <radialGradient id="heroLiquidGrad" cx="50%" cy="50%" r="50%">
                    <stop offset="0%" style="stop-color: var(--hero-liquid-inner)" />
                    <stop offset="100%" style="stop-color: var(--hero-liquid-outer)" />
                  </radialGradient>
                </defs>
                <g class="amb-rot">
                  <path
                    class="amb-wave"
                    d={ambientWavePath}
                    fill="url(#heroLiquidGrad)"
                    stroke="var(--line)"
                    stroke-width="1"
                    stroke-opacity={ambStrokeOpacity.toFixed(3)}
                  />
                </g>
                <g class="amb-rot-rev" style={`opacity:${(orbMorph * 0.42).toFixed(3)}`}>
                  <path class="amb-wave-inner" d={ambientInnerPath} />
                </g>
              </svg>
              <button
                type="button"
                class="hero-orb"
                class:on={kernelRunning}
                class:busy={(kernelBusy || starting) && !kernelRunning}
                title={kernelRunning ? (proxyEngaged ? '停止内核' : '停止内核（当前直连未开代理）') : kernelBusy || starting ? '正在切换状态…' : '启动内核'}
                aria-label={kernelRunning ? '停止内核' : '启动内核'}
                aria-pressed={kernelRunning}
                disabled={!!store.busy || starting || kernelBusy || store.backendSwitching}
                onclick={toggleKernel}
              >
                <svg class="orb-svg" viewBox="0 0 100 100" aria-hidden="true">
                  <g class="orb-rot" class:spinning={orbSpinning}>
                    <path class="orb-shape" d={orbWavePath} />
                  </g>
                  {#if kernelBusy || starting}
                    <circle class="orb-busy-arc" cx="50" cy="50" r="42" />
                  {/if}
                  <circle
                    class="orb-inner-core"
                    cx="50"
                    cy="50"
                    r={orbCoreR.toFixed(2)}
                    style={`opacity:${orbCoreR > 0.2 ? 1 : 0}`}
                  />
                </svg>
                <span
                  class="orb-glyph"
                  class:core-active={orbCoreActive}
                  class:busy={kernelBusy || starting}
                >
                  <Icon name="power" size={23} stroke={2.15} />
                </span>
              </button>
            </div>
          </div>
        {:else if id === 'upload'}
          <div class="tile-head">
            <Icon name="upload" size={13} />
            <span class="label">上传</span>
            <span class="spacer"></span>
            <span class="muted small num">峰值 {formatRate(peakUp)}</span>
          </div>
          <div class="rate-stat">
            <div class="figure num rate-up">{upNow.value}<span class="unit">{upNow.unit}/s</span></div>
            <span class="muted small num">累计 {store.stats ? formatBytes(store.stats.total.up) : '—'}</span>
          </div>
          <div
            class="spark-wrap interactive"
            role="presentation"
            onpointermove={(e) => (hoverUp = scrubIndex(e, upSeries.coords.length))}
            onpointerleave={() => (hoverUp = null)}
          >
            {#if upSeries.line}
              <svg class="spark" viewBox="0 0 100 40" preserveAspectRatio="none" role="img" aria-label="上传速率趋势">
                <defs>
                  <linearGradient id="gUpSingle" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" style="stop-color: var(--up); stop-opacity: 0.28" />
                    <stop offset="100%" style="stop-color: var(--up); stop-opacity: 0" />
                  </linearGradient>
                </defs>
                <line x1="0" y1="13" x2="100" y2="13" class="spark-grid" vector-effect="non-scaling-stroke" />
                <line x1="0" y1="26" x2="100" y2="26" class="spark-grid" vector-effect="non-scaling-stroke" />
                <path d={upSeries.area} fill="url(#gUpSingle)" />
                <path d={upSeries.line} fill="none" style="stroke: var(--up)" stroke-width="1.4" stroke-linecap="round" vector-effect="non-scaling-stroke" />
              </svg>
              {#if hoverUp !== null && upSeries.coords[hoverUp]}
                {@const pt = upSeries.coords[hoverUp]}
                <span class="scrub-line" style={`left:${pt.x}%`}></span>
                <span class="scrub-dot up" style={`left:${pt.x}%;top:${(pt.y / 40) * 100}%`}></span>
                <span class="scrub-tip num" style={`left:${clamp(pt.x, 18, 82)}%`}>↑ {formatRate(pt.raw)}</span>
              {:else if kernelRunning && upTip}
                <span class="live-beacon up" style={`left:${upTip.x}%;top:${(upTip.y / 40) * 100}%`}></span>
              {/if}
            {:else}
              <div class="spark-empty muted small"><span>等待流量</span></div>
            {/if}
          </div>
        {:else if id === 'download'}
          <div class="tile-head">
            <Icon name="download" size={13} />
            <span class="label">下载</span>
            <span class="spacer"></span>
            <span class="muted small num">峰值 {formatRate(peakDown)}</span>
          </div>
          <div class="rate-stat">
            <div class="figure num rate-down">{downNow.value}<span class="unit">{downNow.unit}/s</span></div>
            <span class="muted small num">累计 {store.stats ? formatBytes(store.stats.total.down) : '—'}</span>
          </div>
          <div
            class="spark-wrap interactive"
            role="presentation"
            onpointermove={(e) => (hoverDown = scrubIndex(e, downSeries.coords.length))}
            onpointerleave={() => (hoverDown = null)}
          >
            {#if downSeries.line}
              <svg class="spark" viewBox="0 0 100 40" preserveAspectRatio="none" role="img" aria-label="下载速率趋势">
                <defs>
                  <linearGradient id="gDownSingle" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" style="stop-color: var(--down); stop-opacity: 0.30" />
                    <stop offset="100%" style="stop-color: var(--down); stop-opacity: 0" />
                  </linearGradient>
                </defs>
                <line x1="0" y1="13" x2="100" y2="13" class="spark-grid" vector-effect="non-scaling-stroke" />
                <line x1="0" y1="26" x2="100" y2="26" class="spark-grid" vector-effect="non-scaling-stroke" />
                <path d={downSeries.area} fill="url(#gDownSingle)" />
                <path d={downSeries.line} fill="none" style="stroke: var(--down)" stroke-width="1.5" stroke-linecap="round" vector-effect="non-scaling-stroke" />
              </svg>
              {#if hoverDown !== null && downSeries.coords[hoverDown]}
                {@const pt = downSeries.coords[hoverDown]}
                <span class="scrub-line" style={`left:${pt.x}%`}></span>
                <span class="scrub-dot down" style={`left:${pt.x}%;top:${(pt.y / 40) * 100}%`}></span>
                <span class="scrub-tip num" style={`left:${clamp(pt.x, 18, 82)}%`}>↓ {formatRate(pt.raw)}</span>
              {:else if kernelRunning && downTip}
                <span class="live-beacon down" style={`left:${downTip.x}%;top:${(downTip.y / 40) * 100}%`}></span>
              {/if}
            {:else}
              <div class="spark-empty muted small"><span>等待流量</span></div>
            {/if}
          </div>
        {:else if id === 'outbound'}
          <div class="outbound-row">
            <span class="outbound-lead">
              <Icon name="route" size={15} />
              <span>出站</span>
            </span>
            <div class="pills modes" class:disabled={!kernelRunning} role="group" aria-label="出站模式">
              {#each RULE_MODES as m (m)}
                <button
                  type="button"
                  class={store.ruleMode === m ? 'active' : ''}
                  disabled={!kernelRunning || !!store.busy || store.backendSwitching}
                  onclick={() => store.setRuleMode(m)}
                >
                  <Icon name={m === 'rule' ? 'layers' : m === 'global' ? 'globe' : 'link'} size={13} />
                  {ruleModeLabel(m)}
                </button>
              {/each}
            </div>
          </div>
        {:else if id === 'traffic'}
          <div class="tile-head">
            <Icon name="zap" size={13} />
            <span class="label">实时流量</span>
            <span class="spacer"></span>
            <span class="muted small num">峰值 ↑ {formatRate(peakUp)} · ↓ {formatRate(peakDown)}</span>
          </div>
          <div class="tracks">
            <div class="lane">
              <span class="lane-label muted small"><Icon name="upload" size={12} />上传</span>
              <div class="figure num up">{upNow.value}<span class="unit">{upNow.unit}/s</span></div>
              <span class="muted small num">累计 {store.stats ? formatBytes(store.stats.total.up) : '—'}</span>
            </div>
            <div class="lane">
              <span class="lane-label muted small"><Icon name="download" size={12} />下载</span>
              <div class="figure num down">{downNow.value}<span class="unit">{downNow.unit}/s</span></div>
              <span class="muted small num">累计 {store.stats ? formatBytes(store.stats.total.down) : '—'}</span>
            </div>
          </div>
          <div
            class="spark-wrap interactive"
            role="presentation"
            onpointermove={(e) => (hoverDual = scrubIndex(e, upSeries.coords.length))}
            onpointerleave={() => (hoverDual = null)}
          >
            {#if upSeries.line}
              <svg class="spark" viewBox="0 0 100 40" preserveAspectRatio="none" role="img" aria-label="实时上下行趋势">
                <defs>
                  <linearGradient id="gUp" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" style="stop-color: var(--up); stop-opacity: 0.26" />
                    <stop offset="100%" style="stop-color: var(--up); stop-opacity: 0" />
                  </linearGradient>
                  <linearGradient id="gDown" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" style="stop-color: var(--down); stop-opacity: 0.34" />
                    <stop offset="100%" style="stop-color: var(--down); stop-opacity: 0" />
                  </linearGradient>
                </defs>
                <line x1="0" y1="13" x2="100" y2="13" class="spark-grid" vector-effect="non-scaling-stroke" />
                <line x1="0" y1="26" x2="100" y2="26" class="spark-grid" vector-effect="non-scaling-stroke" />
                <path d={upSeries.area} fill="url(#gUp)" />
                <path d={downSeries.area} fill="url(#gDown)" />
                <path d={upSeries.line} fill="none" style="stroke: var(--up)" stroke-width="1.2" stroke-linecap="round" vector-effect="non-scaling-stroke" />
                <path d={downSeries.line} fill="none" style="stroke: var(--down)" stroke-width="1.5" stroke-linecap="round" vector-effect="non-scaling-stroke" />
              </svg>
              {#if hoverDual !== null && upSeries.coords[hoverDual] && downSeries.coords[hoverDual]}
                {@const u = upSeries.coords[hoverDual]}
                {@const d = downSeries.coords[hoverDual]}
                <span class="scrub-line" style={`left:${u.x}%`}></span>
                <span class="scrub-dot up" style={`left:${u.x}%;top:${(u.y / 40) * 100}%`}></span>
                <span class="scrub-dot down" style={`left:${d.x}%;top:${(d.y / 40) * 100}%`}></span>
                <span class="scrub-tip num" style={`left:${clamp(u.x, 22, 78)}%`}>↑ {formatRate(u.raw)} · ↓ {formatRate(d.raw)}</span>
              {:else if kernelRunning && upTip && downTip}
                <span class="live-beacon up" style={`left:${upTip.x}%;top:${(upTip.y / 40) * 100}%`}></span>
                <span class="live-beacon down" style={`left:${downTip.x}%;top:${(downTip.y / 40) * 100}%`}></span>
              {/if}
            {:else}
              <div class="spark-empty muted small">
                <span>启动内核后显示实时速率</span>
              </div>
            {/if}
          </div>
        {:else if id === 'sysproxy'}
          <span class="ibadge" class:on={sysProxyOn}><Icon name="monitor" size={15} /></span>
          <div class="compact-text">
            <strong>系统代理</strong>
            <span class="muted small">
              {#if kernelBusy}
                {stateLabel}…
              {:else if sysProxyOn}
                已开启 · 端口 {store.metrics?.mixed_port ?? '—'}
              {:else if tunOn}
                已让位虚拟网卡
              {:else}
                已关闭
              {/if}
            </span>
          </div>
          <label class="switch">
            <input
              type="checkbox"
              checked={sysProxyOn}
              disabled={!!store.busy || starting || kernelBusy || store.backendSwitching}
              aria-label="系统代理开关"
              onchange={(e) => toggleProxySwitch('system_proxy', e.currentTarget as HTMLInputElement)}
            />
            <span class="track"></span>
          </label>
        {:else if id === 'tun'}
          <span class="ibadge" class:on={tunOn}><Icon name="shield" size={15} /></span>
          <div class="compact-text">
            <strong>虚拟网卡</strong>
            <span class="muted small">
              {kernelBusy ? `${stateLabel}…` : tunOn ? '已开启' : '已关闭'}
            </span>
          </div>
          <label class="switch">
            <input
              type="checkbox"
              checked={tunOn}
              disabled={!!store.busy || starting || kernelBusy || store.backendSwitching}
              aria-label="TUN 模式开关"
              onchange={(e) => toggleProxySwitch('tun', e.currentTarget as HTMLInputElement)}
            />
            <span class="track"></span>
          </label>
        {:else if id === 'lanip'}
          <div class="tile-head">
            <Icon name="globe" size={13} />
            <span class="label">内网 IP</span>
            <span class="spacer"></span>
            <button
              type="button"
              class="round-btn sm"
              title={copied ? '已复制' : '复制内网 IP'}
              aria-label="复制内网 IP"
              disabled={!store.metrics?.local_ip}
              onclick={copyLanIp}
            >
              <Icon name={copied ? 'check' : 'copy'} size={13} class={copied ? 'pop-once' : ''} />
            </button>
          </div>
          <strong class="lan-ip num ellipsis" title={store.metrics?.local_ip ?? ''}>{store.metrics?.local_ip ?? '—'}</strong>
          <div class="subcard port-strip">
            <span class="muted small">混合端口</span>
            <strong class="num">{store.metrics?.mixed_port ?? '—'}</strong>
          </div>
        {:else if id === 'memory'}
          <div class="tile-head">
            <Icon name="chip" size={13} />
            <span class="label">内存信息</span>
          </div>
          <div class="figure num">{memTotal > 0 ? formatBytes(memTotal) : '—'}</div>
          <div class="membar" aria-hidden="true">
            {#if appPct > 0}<span class="slice app" style={`width:${appPct}%`}></span>{/if}
            {#if kernelPct > 0}<span class="slice kernel" style={`width:${kernelPct}%`}></span>{/if}
          </div>
          <div class="legend muted small num">
            <span><i class="sw app"></i>应用 {formatBytes(appMem)}</span>
            <span><i class="sw kernel"></i>内核 {formatBytes(kernelMem)}</span>
          </div>
        {:else if id === 'services'}
          <div class="tile-head">
            <Icon name="zap" size={13} />
            <span class="label">服务连通性</span>
            <span class="spacer"></span>
            <button
              type="button"
              class="round-btn sm"
              title="重新测速"
              aria-label="重新测速"
              disabled={serviceTesting || !kernelRunning || !probeTarget}
              onclick={runServiceTest}
            >
              <Icon name="refresh" size={13} class={serviceTesting ? 'spin' : ''} />
            </button>
          </div>
          <div class="matrix">
            {#each SERVICES as svc, si (svc.id)}
              {@const ms = serviceMs(svc.id)}
              {@const cellTesting = serviceTesting && ms === null}
              <div class="subcard cell" class:testing={cellTesting} style={`--si:${si}`} title={`${svc.label} · ${serviceText(svc.id)}`}>
                <span class="svc-icon" aria-hidden="true">
                  {#if svc.id === 'google'}
                    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                      <path d="M20 12.2a8 8 0 1 1-2.6-5.9" /><path d="M20.5 12h-8.5" />
                    </svg>
                  {:else if svc.id === 'github'}
                    <svg viewBox="0 0 24 24" width="16" height="16" fill="currentColor">
                      <path d="M12 2a10 10 0 0 0-3.16 19.49c.5.09.68-.22.68-.48v-1.7c-2.78.6-3.37-1.34-3.37-1.34-.45-1.16-1.11-1.47-1.11-1.47-.91-.62.07-.61.07-.61 1 .07 1.53 1.03 1.53 1.03.9 1.53 2.36 1.09 2.94.83.09-.65.35-1.09.63-1.34-2.22-.25-4.56-1.11-4.56-4.95 0-1.09.39-1.99 1.03-2.69-.1-.25-.45-1.27.1-2.65 0 0 .84-.27 2.75 1.03a9.5 9.5 0 0 1 5 0c1.91-1.3 2.75-1.03 2.75-1.03.55 1.38.2 2.4.1 2.65.64.7 1.03 1.6 1.03 2.69 0 3.85-2.34 4.7-4.57 4.94.36.31.68.92.68 1.85v2.75c0 .27.18.58.69.48A10 10 0 0 0 12 2Z" />
                    </svg>
                  {:else if svc.id === 'youtube'}
                    <svg viewBox="0 0 24 24" width="16" height="16" fill="currentColor">
                      <path d="M21.6 7.2a2.5 2.5 0 0 0-1.8-1.8C18 5 12 5 12 5s-6 0-7.8.4a2.5 2.5 0 0 0-1.8 1.8A26 26 0 0 0 2 12a26 26 0 0 0 .4 4.8 2.5 2.5 0 0 0 1.8 1.8C6 19 12 19 12 19s6 0 7.8-.4a2.5 2.5 0 0 0 1.8-1.8A26 26 0 0 0 22 12a26 26 0 0 0-.4-4.8ZM10 15V9l5.2 3-5.2 3Z" />
                    </svg>
                  {:else}
                    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linejoin="round">
                      <path d="M12 3.5 19.5 7.8v8.4L12 20.5 4.5 16.2V7.8Z" /><circle cx="12" cy="12" r="2.4" />
                    </svg>
                  {/if}
                </span>
                <span class="svc-ms num {serviceCls(svc.id)}">
                  {#if cellTesting}
                    <Icon name="refresh" size={12} class="spin svc-spin" />
                  {:else}
                    {#key serviceText(svc.id)}
                      <span class="svc-ms-val">{serviceText(svc.id)}</span>
                    {/key}
                  {/if}
                </span>
              </div>
            {/each}
          </div>
        {:else if id === 'config'}
          <div class="tile-head">
            <Icon name="layers" size={13} />
            <span class="label">配置与流量</span>
            <span class="spacer"></span>
            <button
              type="button"
              class="round-btn sm"
              title="刷新订阅"
              aria-label="刷新订阅"
              disabled={!!store.busy || !activeProfile || refreshingConfig}
              onclick={refreshProfile}
            >
              <Icon name="refresh" size={13} class={refreshingConfig ? 'spin' : ''} />
            </button>
            <button
              type="button"
              class="round-btn sm"
              title={activeProfile ? '查看当前机场信息' : '导入或选择配置'}
              aria-label={activeProfile ? '查看当前机场信息' : '导入或选择配置'}
              onclick={() => store.openDrawer({ kind: 'profiles', mode: activeProfile ? 'info' : 'switch' })}
            >
              <Icon name="chevron" size={13} class="rot" />
            </button>
          </div>
          {#if activeProfile}
            <div class="cfg-name-row">
              <strong class="cfg-name ellipsis" title={activeProfile.meta.name}>{activeProfile.meta.name}</strong>
              <button
                type="button"
                class="cfg-swap-btn"
                title="切换订阅"
                aria-label="切换订阅"
                onclick={() => store.openDrawer({ kind: 'profiles', mode: 'switch' })}
              >
                <Icon name="swap" size={14} />
              </button>
            </div>
            <div class="row small muted">
              <span>更新于 {formatAgo(activeProfile.meta.updated_at)}</span>
              <span class="spacer"></span>
              {#if expireDays !== null}
                <span class={expireDays <= 3 ? 'err' : ''}>{expireDays === 0 ? '已到期' : `剩余 ${expireDays} 天`}</span>
              {/if}
            </div>
            {#if total > 0}
              <div class="quota">
                <div class="wave-wrap">
                  <svg class="wave" viewBox="0 0 100 8" preserveAspectRatio="none" aria-hidden="true">
                    <line x1="0" y1="4" x2="100" y2="4" style="stroke: var(--line-strong)" stroke-width="1" vector-effect="non-scaling-stroke" />
                    {#if wavePath}
                      <path d={wavePath} fill="none" style="stroke: var(--primary)" stroke-width="2.4" stroke-linecap="round" vector-effect="non-scaling-stroke" />
                      <line x1={waveEnd} y1={waveEndY} x2={waveEnd} y2={waveEndY + 0.01} style="stroke: var(--primary)" stroke-width="4.4" stroke-linecap="round" vector-effect="non-scaling-stroke" />
                    {/if}
                  </svg>
                  {#if wavePath && kernelRunning}
                    <span class="wave-tip" style={`left:${waveEnd}%;top:${(waveEndY / 8) * 100}%`} aria-hidden="true"></span>
                  {/if}
                </div>
                <div class="row small muted num">
                  <span>{usedText} 已用</span>
                  <span class="spacer"></span>
                  <span>{formatBytes(used)} / {formatBytes(total)}</span>
                </div>
              </div>
            {:else}
              <p class="hint" style="margin:0">该订阅未提供流量信息</p>
            {/if}
          {:else}
            <button type="button" class="ghost sm" onclick={() => store.openDrawer({ kind: 'profiles', mode: 'switch' })}>
              <Icon name="plus" size={13} />导入订阅
            </button>
          {/if}
        {:else if id === 'connections'}
          <div class="tile-head">
            <div class="pills" role="tablist" aria-label="连接视图">
              <button
                type="button"
                role="tab"
                aria-selected={connTab === 'live'}
                class={connTab === 'live' ? 'active' : ''}
                onclick={() => (connTab = 'live')}
              >
                {conns.length} 实时连接
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={connTab === 'recent'}
                class={connTab === 'recent' ? 'active' : ''}
                onclick={() => (connTab = 'recent')}
              >
                最近请求
              </button>
            </div>
            <span class="spacer"></span>
            <span class="badge num">TCP {tcpCount}</span>
            <span class="badge num">UDP {udpCount}</span>
          </div>
          {#if connTab === 'live'}
            {#if !rows.length}
              <div class="blank">
                <span class="blank-icon"><Icon name="plug" size={22} /></span>
                <strong>{kernelRunning ? '当前没有活动连接' : '内核未运行'}</strong>
                <span class="muted small">
                  {kernelRunning ? '打开任意应用后，这里会实时列出每条连接的出口与流量。' : '点击「连接指挥」卡片里的电源键启动内核。'}
                </span>
              </div>
            {:else}
              <div class="tablebox scroll">
                <table class="dtable">
                  <colgroup>
                    <col style="width: 16%" /><col style="width: 26%" /><col style="width: 14%" />
                    <col style="width: 18%" /><col class="num-col" /><col class="num-col" />
                  </colgroup>
                  <thead>
                    <tr>
                      <th>来源</th><th>目标</th><th>规则</th><th>出口</th>
                      <th class="num">下载</th><th class="num">上传</th>
                    </tr>
                  </thead>
                  <tbody>
                    {#each rows as c (c.id)}
                      {@const exitName = exitText(c)}
                      {@const exitCode = detectCountryCode(exitName)}
                      <tr>
                        <td title={sourceText(c)}>
                          <span class="proc">{initialOf(procName(c) || sourceText(c))}</span>{sourceText(c)}
                        </td>
                        <td title={targetText(c)}>{targetText(c)}</td>
                        <td title={ruleText(c)}>{ruleText(c)}</td>
                        <td title={exitName}>
                          <span class="exit-cell">
                            {#if exitCode}<Flag code={exitCode} size={14} shape="rect" />{/if}
                            <span class="ellipsis">{stripFlagEmoji(exitName)}</span>
                          </span>
                        </td>
                        <td class="num">{formatBytes(c.download ?? 0)}</td>
                        <td class="num">{formatBytes(c.upload ?? 0)}</td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
            {/if}
          {:else if !store.logs.length}
            <div class="blank">
              <span class="blank-icon"><Icon name="logs" size={22} /></span>
              <strong>暂无请求记录</strong>
              <span class="muted small">内核日志（已脱敏）会显示在这里。</span>
            </div>
          {:else}
            <div class="tablebox scroll recent">
              {#each store.logs.slice(-120).reverse() as l, i (i)}
                <div class="req">
                  <span class="badge small {l.level.includes('error') ? 'bad' : l.level.includes('warn') ? 'warn' : ''}">{l.level || 'log'}</span>
                  <span class="req-text mono">{l.payload}</span>
                </div>
              {/each}
            </div>
          {/if}
        {:else if id === 'groups'}
          <div class="tile-head">
            <Icon name="layers" size={13} />
            <span class="label">策略组</span>
            <span class="badge num">{groups.length}</span>
            <span class="spacer"></span>
            <button type="button" class="round-btn sm" title="打开代理抽屉" aria-label="打开代理抽屉" onclick={() => store.openDrawer({ kind: 'proxies', group: null })}>
              <Icon name="chevron" size={13} class="rot" />
            </button>
          </div>
          {#if !groups.length}
            <div class="blank">
              <span class="blank-icon"><Icon name="layers" size={22} /></span>
              <strong>暂无策略组</strong>
              <span class="muted small">{store.proxyPreviewError ?? '导入订阅后可在这里查看策略组和节点。'}</span>
            </div>
          {:else}
            <div class="groups scroll">
              {#each dashGroups as g (g.name)}
                {@const isActiveEntry = kernelRunning && outbound.entry === g.name}
                {@const nowText = g.entry.now || `${g.entry.all?.length ?? 0} 个成员`}
                {@const nowCode = g.entry.now ? detectCountryCode(g.entry.now) : null}
                <button
                  type="button"
                  class="subcard group"
                  class:active-entry={isActiveEntry}
                  onclick={() => store.openDrawer({ kind: 'proxies', group: g.name })}
                  title={isActiveEntry ? `${g.name}（当前生效入口）` : g.name}
                >
                  <span class="ibadge square" class:on={isActiveEntry}>{initialOf(g.name)}</span>
                  <span class="group-text">
                    <span class="group-head-line">
                      <strong class="ellipsis">{g.name}</strong>
                      {#if isActiveEntry}
                        <span class="group-active-pill">生效</span>
                      {/if}
                    </span>
                    <span class="group-now muted small">
                      {#if nowCode}<Flag code={nowCode} size={13} shape="rect" />{/if}
                      <span class="ellipsis">{g.entry.now ? stripFlagEmoji(g.entry.now) : nowText}</span>
                    </span>
                  </span>
                </button>
              {/each}
            </div>
          {/if}
        {:else if id === 'system'}
          <div class="tile-head">
            <Icon name="chip" size={13} />
            <span class="label">系统与网络</span>
            <span class="spacer"></span>
            <button
              type="button"
              class="round-btn sm"
              title={copied ? '已复制' : '复制内网 IP'}
              aria-label="复制内网 IP"
              disabled={!store.metrics?.local_ip}
              onclick={copyLanIp}
            >
              <Icon name={copied ? 'check' : 'copy'} size={13} />
            </button>
          </div>
          <div class="sys-row">
            <div class="sys-mem">
              <div class="figure num">{memTotal > 0 ? formatBytes(memTotal) : '—'}</div>
              <span class="muted small">内存占用</span>
            </div>
            <div class="sys-net">
              <span class="muted small">内网 IP</span>
              <strong class="ip num ellipsis" title={store.metrics?.local_ip ?? ''}>{store.metrics?.local_ip ?? '—'}</strong>
              <span class="muted small num">混合端口 {store.metrics?.mixed_port ?? '—'}</span>
            </div>
          </div>
          <div class="membar" aria-hidden="true">
            {#if appPct > 0}<span class="slice app" style={`width:${appPct}%`}></span>{/if}
            {#if kernelPct > 0}<span class="slice kernel" style={`width:${kernelPct}%`}></span>{/if}
          </div>
          <div class="legend muted small num">
            <span><i class="sw app"></i>应用 {formatBytes(appMem)}</span>
            <span><i class="sw kernel"></i>内核 {formatBytes(kernelMem)}</span>
          </div>
        {:else if id === 'today'}
          {@const tUp = store.stats?.today.up ?? 0}
          {@const tDown = store.stats?.today.down ?? 0}
          {@const tTotal = tUp + tDown}
          {@const upPct = tTotal > 0 ? Math.max(4, Math.round((tUp / tTotal) * 100)) : 0}
          {@const downPct = tTotal > 0 ? Math.max(4, 100 - upPct) : 0}
          <div class="tile-head">
            <Icon name="chart" size={13} />
            <span class="label">今日流量</span>
            <span class="spacer"></span>
            <button type="button" class="round-btn sm" title="查看流量统计" aria-label="查看流量统计" onclick={() => store.go('traffic')}>
              <Icon name="chevron" size={13} class="rot" />
            </button>
          </div>
          <div class="today-hero">
            <strong class="figure num">{formatBytes(tTotal)}</strong>
            <span class="muted small">今日合计</span>
          </div>
          <div class="today-bar" aria-hidden="true">
            {#if tTotal > 0}
              <span class="t-slice up" style={`width:${upPct}%`}></span>
              <span class="t-slice down" style={`width:${downPct}%`}></span>
            {/if}
          </div>
          <div class="today-grid">
            <div class="subcard today-cell">
              <span class="today-lbl muted small"><i class="sw up"></i>上传</span>
              <strong class="num up">{formatBytes(tUp)}</strong>
            </div>
            <div class="subcard today-cell">
              <span class="today-lbl muted small"><i class="sw down"></i>下载</span>
              <strong class="num down">{formatBytes(tDown)}</strong>
            </div>
          </div>
        {:else if id === 'week'}
          {@const weekDays = store.stats?.days?.slice(-7) ?? []}
          {@const weekMax = Math.max(1, ...weekDays.map((d) => Math.max(d.up, d.down)))}
          {@const weekSum = weekDays.reduce((a, d) => a + d.up + d.down, 0)}
          <div class="tile-head">
            <Icon name="chart" size={13} />
            <span class="label">近 7 天流量</span>
            <span class="spacer"></span>
            {#if hoverWeekDay !== null && weekDays[hoverWeekDay]}
              {@const hd = weekDays[hoverWeekDay]}
              <span class="week-tip num">{hd.date.slice(5)} · ↑ {formatBytes(hd.up)} · ↓ {formatBytes(hd.down)}</span>
            {:else if weekDays.length}
              <span class="muted small num">峰值 {formatBytes(weekMax)}</span>
            {/if}
          </div>
          {#if weekDays.length}
            <div class="week-chart" role="img" aria-label="近 7 天流量柱状图" onpointerleave={() => (hoverWeekDay = null)}>
              <span class="wgrid g1" aria-hidden="true"></span>
              <span class="wgrid g2" aria-hidden="true"></span>
              {#each weekDays as day, i (day.date)}
                <div
                  class="week-bar"
                  role="presentation"
                  class:hovered={hoverWeekDay === i}
                  class:dimmed={hoverWeekDay !== null && hoverWeekDay !== i}
                  style={`--i:${i}`}
                  onpointerenter={() => (hoverWeekDay = i)}
                >
                  <div class="week-cols">
                    <div class="bar-up" style={`height: ${Math.max(2, Math.round((day.up / weekMax) * 100))}%`} title={`${day.date} 上行 ${formatBytes(day.up)}`}></div>
                    <div class="bar-down" style={`height: ${Math.max(2, Math.round((day.down / weekMax) * 100))}%`} title={`${day.date} 下行 ${formatBytes(day.down)}`}></div>
                  </div>
                  <span class="week-label num">{day.date.slice(5)}</span>
                </div>
              {/each}
            </div>
            <div class="week-foot muted small num">
              <span><i class="sw up"></i>上行</span>
              <span><i class="sw down"></i>下行</span>
              <span class="spacer"></span>
              <span>合计 {formatBytes(weekSum)}</span>
            </div>
          {:else}
            <div class="blank">
              <span class="blank-icon"><Icon name="chart" size={22} /></span>
              <strong>暂无流量数据</strong>
              <span class="muted small">使用代理后会自动记录流量统计。</span>
            </div>
          {/if}
        {:else if id === 'top_rank'}
          {@const rankItems = (dashRankDim === 'nodes' ? store.stats?.nodes : store.stats?.domains)?.slice(0, 5) ?? []}
          {@const rankPeak = Math.max(1, ...rankItems.map((r) => r.up + r.down))}
          {@const rankAll = rankItems.reduce((a, r) => a + r.up + r.down, 0)}
          <div class="tile-head">
            <Icon name="sort" size={13} />
            <span class="label">流量排行</span>
            <span class="spacer"></span>
            <div class="mini-pills" role="tablist" aria-label="排行维度">
              <button type="button" role="tab" aria-selected={dashRankDim === 'nodes'} class:active={dashRankDim === 'nodes'} onclick={() => (dashRankDim = 'nodes')}>节点</button>
              <button type="button" role="tab" aria-selected={dashRankDim === 'domains'} class:active={dashRankDim === 'domains'} onclick={() => (dashRankDim = 'domains')}>域名</button>
            </div>
          </div>
          {#if rankItems.length}
            {#key dashRankDim}
              <div class="rank-list">
                {#each rankItems as item, i (item.name)}
                  {@const itemBytes = item.up + item.down}
                  {@const itemPct = Math.max(3, Math.round((itemBytes / rankPeak) * 100))}
                  {@const share = rankAll > 0 ? Math.round((itemBytes / rankAll) * 100) : 0}
                  <div class="rank-item" style={`--i:${i}`}>
                    <div class="rank-top">
                      <span class="rank-num num" class:top={i === 0}>{i + 1}</span>
                      <span class="rank-name ellipsis" title={item.name}>
                        {#if dashRankDim === 'nodes'}
                          {@const fc = detectCountryCode(item.name)}
                          {#if fc}<Flag code={fc} size={13} shape="rect" class="rank-flag" />{/if}
                          {stripFlagEmoji(item.name)}
                        {:else}
                          {item.name}
                        {/if}
                      </span>
                      <span class="rank-value num">{formatBytes(itemBytes)}</span>
                      <span class="faint small num rank-share">{share}%</span>
                    </div>
                    <div class="rank-track" aria-hidden="true">
                      <div class="rank-fill" style={`width:${itemPct}%`}></div>
                    </div>
                  </div>
                {/each}
              </div>
            {/key}
          {:else}
            <div class="blank">
              <span class="blank-icon"><Icon name="sort" size={22} /></span>
              <strong>暂无排行数据</strong>
              <span class="muted small">使用代理后会自动记录{dashRankDim === 'nodes' ? '节点' : '域名'}流量。</span>
            </div>
          {/if}
        {:else if id === 'quick_speed'}
          {@const ms = serviceMs('google')}
          {@const gauge = speedGauge(ms)}
          {@const ringLen = 194.78}
          {@const ringOffset = ringLen * (1 - gauge.pct / 100)}
          <div class="tile-head">
            <Icon name="zap" size={13} />
            <span class="label">快捷测速</span>
            <span class="spacer"></span>
            {#if !serviceTesting && ms !== null}
              <span class="badge small" style={`color:${gauge.color};background:color-mix(in srgb, ${gauge.color} 14%, transparent)`}>{gauge.label}</span>
            {/if}
          </div>
          <div class="quick-speed">
            <div class="gauge-box">
              <svg class="gauge-svg" class:spinning={serviceTesting} viewBox="0 0 76 76" aria-hidden="true">
                <circle class="gauge-bg" cx="38" cy="38" r="31" />
                <circle
                  class="gauge-fg"
                  cx="38"
                  cy="38"
                  r="31"
                  style={`stroke:${serviceTesting ? 'var(--primary)' : gauge.color};stroke-dasharray:${ringLen};stroke-dashoffset:${serviceTesting ? ringLen * 0.72 : ringOffset}`}
                />
              </svg>
              <div class="gauge-center">
                <strong class="num" style={`color:${gauge.color}`}>
                  {#if ms === null}—{:else if ms < 0}超时{:else}{ms}{/if}
                </strong>
                {#if ms !== null && ms >= 0}<small class="muted">ms</small>{/if}
              </div>
            </div>
            {#if currentNode}
              <span class="speed-node muted small ellipsis" title={currentNode}>
                {#if detectCountryCode(currentNode)}
                  <Flag code={detectCountryCode(currentNode)} size={13} shape="rect" />
                {/if}
                <span class="ellipsis">{stripFlagEmoji(currentNode)}</span>
              </span>
            {/if}
            <button
              type="button"
              class="btn-tonal sm"
              disabled={serviceTesting || !kernelRunning || !probeTarget}
              onclick={runServiceTest}
            >
              <Icon name="refresh" size={13} class={serviceTesting ? 'spin' : ''} />
              {serviceTesting ? '测速中…' : '重新测速'}
            </button>
          </div>
        {:else if id === 'kernel_info'}
          <div class="tile-head">
            <Icon name="chip" size={13} />
            <span class="label">内核与版本</span>
            {#if store.hasKernelUpdate() && store.kernelUpdate && !store.isKernelUpdateSkipped()}
              <span class="badge accent num">新版本</span>
            {/if}
            <span class="spacer"></span>
            <span class="badge {stateCls}"><span class="dot {stateCls}" class:pulse={stateCls === 'ok'}></span>{kernelRunning ? '运行中' : stateLabel}</span>
          </div>
          <div class="kernel-grid">
            <div class="subcard k-cell">
              <span class="muted small">版本</span>
              <strong class="num ellipsis">{store.kernelInfo?.current_version ?? store.info?.kernel_version ?? '—'}</strong>
            </div>
            <div class="subcard k-cell">
              <span class="muted small">平台</span>
              <strong class="ellipsis">{platformLabel(store.info?.platform)}</strong>
            </div>
          </div>
          {#if (store.hasKernelUpdate() && store.kernelUpdate && !store.isKernelUpdateSkipped()) || store.kernelUpdating}
            <button
              type="button"
              class="btn-tonal sm full-w"
              onclick={() => store.openKernelUpdateModal()}
            >
              <Icon name={store.kernelUpdating ? 'refresh' : 'download'} size={13} class={store.kernelUpdating ? 'spin' : ''} />
              {store.kernelUpdating ? '正在更新内核…' : `更新内核到 ${store.kernelUpdate?.latest_version}`}
            </button>
          {:else}
            <button type="button" class="btn-tonal sm full-w" onclick={() => store.go('settings')}>
              <Icon name="refresh" size={13} />前往内核管理
            </button>
          {/if}
        {:else if id === 'quick_actions'}
          <div class="tile-head">
            <Icon name="settings" size={13} />
            <span class="label">快捷操作</span>
          </div>
          <div class="quick-actions">
            <button type="button" class="qa-btn" onclick={refreshProfile} disabled={!activeProfile}>
              <span class="qa-ico"><Icon name="refresh" size={13} /></span>
              <span>刷新订阅</span>
              <span class="spacer"></span>
              <span class="qa-arr"><Icon name="chevron-right" size={13} /></span>
            </button>
            <button type="button" class="qa-btn" onclick={closeAllConnections} disabled={!kernelRunning}>
              <span class="qa-ico"><Icon name="x" size={13} /></span>
              <span>断开全部连接</span>
              <span class="spacer"></span>
              <span class="qa-arr"><Icon name="chevron-right" size={13} /></span>
            </button>
            <button type="button" class="qa-btn" onclick={copyProxyAddress}>
              <span class="qa-ico"><Icon name="copy" size={13} /></span>
              <span>复制代理地址</span>
              <span class="spacer"></span>
              <span class="qa-arr"><Icon name="chevron-right" size={13} /></span>
            </button>
          </div>
        {:else if id === 'mini_logs'}
          <div class="tile-head">
            <Icon name="logs" size={13} />
            <span class="label">实时日志</span>
            {#if kernelRunning}
              <span class="badge soft-ok live-pill"><span class="dot ok pulse"></span>实时</span>
            {/if}
            <span class="spacer"></span>
            <button type="button" class="round-btn sm" title="打开请求日志" aria-label="打开请求日志" onclick={() => store.go('logs')}>
              <Icon name="chevron" size={13} class="rot" />
            </button>
          </div>
          {#if store.logs.length}
            <div class="mini-logs scroll">
              {#each store.logs.slice(-8).reverse() as log, i (i)}
                <div class="log-line">
                  <span class="log-level {log.level}">{log.level}</span>
                  <span class="log-text ellipsis mono">{log.payload}</span>
                </div>
              {/each}
            </div>
          {:else}
            <div class="blank">
              <span class="blank-icon"><Icon name="logs" size={22} /></span>
              <strong>暂无日志</strong>
              <span class="muted small">内核运行后会产生日志。</span>
            </div>
          {/if}
        {:else if id === 'uptime'}
          <div class="tile-head">
            <Icon name="clock" size={13} />
            <span class="label">运行计时</span>
            <span class="spacer"></span>
            {#if kernelRunning}
              <span class="badge soft-ok live-pill"><span class="dot ok pulse"></span>运行中</span>
            {/if}
          </div>
          <div class="uptime-card">
            <strong class="uptime-clock num">{kernelRunning ? formatClock(store.metrics?.uptime_secs ?? 0) : '—'}</strong>
            <div class="uptime-bar" class:active={kernelRunning} aria-hidden="true"></div>
            <div class="uptime-summary">
              <div class="subcard summary-item">
                <span class="muted small">TCP</span>
                <strong class="num">{tcpCount}</strong>
              </div>
              <div class="subcard summary-item">
                <span class="muted small">UDP</span>
                <strong class="num">{udpCount}</strong>
              </div>
              <div class="subcard summary-item">
                <span class="muted small">模式</span>
                <strong>{ruleModeLabel(store.ruleMode)}</strong>
              </div>
            </div>
          </div>
        {/if}
      </section>
    {/each}
  </div>

  {#if !visible.length}
    <div class="empty">
      <p>仪表盘上还没有卡片。</p>
      <div class="row" style="justify-content:center">
        <button type="button" class="primary" onclick={openLibrary}>
          <Icon name="plus" size={14} />从卡片库添加
        </button>
        <button type="button" onclick={() => store.resetDashLayout()}>
          <Icon name="reset" size={14} />恢复默认布局
        </button>
      </div>
    </div>
  {/if}

  <!-- Card library: every card that is not on the board. Same pattern as the
       appearance popover (transparent click-catcher + native <dialog open>) so
       the keyboard and screen readers behave and Svelte raises no a11y warning. -->
  {#if store.dashLibraryOpen}
    <button
      type="button"
      class="library-backdrop"
      aria-label="关闭卡片库"
      tabindex="-1"
      transition:fade={{ duration: 160 }}
      onclick={closeLibrary}
    ></button>
    <div
      class="library-dialog"
      role="dialog"
      aria-modal="true"
      aria-label="卡片库"
      tabindex="-1"
      in:scale={{ start: 0.94, duration: 200, easing: cubicOut }}
      out:fade={{ duration: 130 }}
    >
      <div class="library-header">
        <span class="library-ico" aria-hidden="true">
          <Icon name="dashboard" size={16} />
        </span>
        <h2>卡片库</h2>
        <span class="spacer"></span>
        <button type="button" class="library-close" title="关闭（Esc）" aria-label="关闭卡片库" onclick={closeLibrary}>
          <Icon name="close" size={15} />
        </button>
      </div>
      <div class="library-content">
        <p class="muted small" style="margin:0">
          点击「添加」把卡片放回仪表盘；添加后可以拖动排序、调整大小。
        </p>
        <div class="library-grid">
          {#each libraryCards as card (card.id)}
            <div class="library-item">
              <div class="library-item-info">
                <strong>{card.label}</strong>
                <span class="muted small">{getCardDescription(card.id)}</span>
              </div>
              <button type="button" class="library-add sm" onclick={() => store.addDashCard(card.id)}>
                <Icon name="plus" size={12} />添加
              </button>
            </div>
          {:else}
            <p class="hint" style="margin:0">所有卡片都已在仪表盘上。</p>
          {/each}
        </div>
      </div>
    </div>
  {/if}

  <!-- Label that follows the pointer while a card is being dragged. -->
  {#if ghost && ghostLabel}
    <div class="drag-ghost" style={`left:${ghost.x}px;top:${ghost.y}px`}>
      <Icon name="dashboard" size={13} />
      <span>{ghostLabel}</span>
    </div>
  {/if}

  {#if store.drawer}
    {@const drawer = store.drawer}
    {#if drawer.kind === 'proxies'}
      <ProxyDrawer focusGroup={drawer.group} onclose={() => store.closeDrawer()} />
    {:else}
      <ProfileDrawer mode={drawer.mode ?? 'switch'} onclose={() => store.closeDrawer()} />
    {/if}
  {/if}
</div>

<style>
  .banner {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    max-width: 1446px;
    margin: 0 auto 12px;
    background: var(--warn-soft);
    border: 1px solid var(--warn);
    color: var(--warn);
    border-radius: var(--radius-inner);
    padding: 10px 14px;
    font-size: calc(12.5px * var(--ui-scale));
  }

  /* Tight, natural row heights (no stretched vertical voids). Row 4 fills the
     remaining window height cleanly with matched heights for connections/groups. */
  .dash .bento {
    align-content: start;
  }

  .editor-bar {
    background: var(--primary-soft);
    border: 1px dashed var(--primary-ring);
    border-radius: var(--radius-inner);
    padding: 10px 12px;
  }

  .card-tools {
    position: relative;
    display: flex;
    align-items: center;
    gap: 2px;
    margin: -4px -6px 2px;
    padding: 2px 4px;
    border-radius: var(--radius-xs);
    background: var(--card-2);
    z-index: 3;
  }

  /* ---- hero command card (concentric radial liquid permeation + true SVG morph) ---- */
  .hero {
    --hero-liquid-inner: color-mix(in srgb, var(--card-2) 72%, var(--primary) 16%);
    --hero-liquid-outer: color-mix(in srgb, var(--card-2) 88%, var(--primary) 6%);
    display: flex;
    align-items: center;
    gap: 16px;
    flex: 1;
    min-height: 146px;
    position: relative;
  }

  :global(html[data-theme='light']) .hero {
    --hero-liquid-inner: color-mix(in srgb, var(--primary) 15%, #ffffff);
    --hero-liquid-outer: color-mix(in srgb, var(--primary) 7%, var(--card-2));
  }

  .hero-info {
    position: relative;
    z-index: 2;
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: 12px;
    height: 100%;
  }

  .hero-main {
    display: flex;
    align-items: center;
    gap: 14px;
    min-width: 0;
  }

  /* Flag sphere with crystal sheen, 3D country-flip, radar pulse & orbital arc. */
  .hero-flag-wrap {
    position: relative;
    width: 44px;
    height: 44px;
    border-radius: 50%;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    transition: transform 0.24s var(--ease-bounce);
  }

  .hero-flag-wrap:hover {
    transform: scale(1.08);
  }

  .hero-flag-wrap::after {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: 50%;
    background: linear-gradient(145deg, rgba(255, 255, 255, 0.34) 0%, rgba(255, 255, 255, 0) 48%);
    box-shadow: inset 0 1px 2px rgba(255, 255, 255, 0.35), inset 0 -2px 5px rgba(0, 0, 0, 0.16);
    pointer-events: none;
  }

  .flag-radar {
    position: absolute;
    inset: -3px;
    border-radius: 50%;
    border: 1.5px solid transparent;
    pointer-events: none;
  }

  .hero-flag-wrap.running .flag-radar {
    border-color: color-mix(in srgb, var(--primary) 55%, transparent);
    animation: flag-radar-pulse 3.2s ease-out infinite;
  }

  .flag-orbit {
    position: absolute;
    inset: -5px;
    width: 54px;
    height: 54px;
    pointer-events: none;
    animation: svg-spin 1.05s linear infinite;
  }

  .flag-orbit-track {
    fill: none;
    stroke: color-mix(in srgb, var(--primary) 20%, transparent);
    stroke-width: 2;
  }

  .flag-orbit-arc {
    fill: none;
    stroke: var(--primary);
    stroke-width: 2.2;
    stroke-linecap: round;
    stroke-dasharray: 44 112;
  }

  @keyframes flag-radar-pulse {
    0% { transform: scale(0.96); opacity: 0.7; }
    65% { transform: scale(1.26); opacity: 0; }
    100% { transform: scale(1.26); opacity: 0; }
  }

  .flag-flip {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: 50%;
    animation: flag-flip-in 0.5s var(--ease-spring) backwards;
  }

  .hero-text {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    flex: 1;
  }

  /* Shimmer skeletons matching exact line heights during egress probe. */
  .hero-skel {
    display: block;
    border-radius: 999px;
    background-image: linear-gradient(
      90deg,
      color-mix(in srgb, var(--card-2) 92%, var(--text) 6%) 25%,
      color-mix(in srgb, var(--card-hover) 86%, var(--text) 14%) 50%,
      color-mix(in srgb, var(--card-2) 92%, var(--text) 6%) 75%
    );
    background-size: 200% 100%;
    animation: shimmer-sweep 1.25s ease-in-out infinite;
  }

  .hero-skel.skel-ip {
    width: min(176px, 78%);
    height: calc(22px * var(--ui-scale));
    margin: 1px 0 2px;
  }

  .hero-skel-row {
    display: flex;
    align-items: center;
    gap: 6px;
    height: calc(19px * var(--ui-scale));
  }

  .hero-skel.skel-pill {
    width: 46px;
    height: calc(16px * var(--ui-scale));
  }

  .hero-skel.skel-pill.sm {
    width: 34px;
  }

  .hero-skel.skel-org {
    width: min(132px, 85%);
    height: calc(14px * var(--ui-scale));
    margin: 2px 0;
  }

  .hero-ip-btn {
    display: inline-flex;
    align-items: center;
    justify-content: flex-start;
    align-self: flex-start;
    gap: 6px;
    padding: 0;
    border: none;
    border-radius: 8px;
    background: transparent;
    color: inherit;
    text-align: left;
    min-width: 0;
    max-width: 100%;
  }

  .hero-ip-btn:hover:not(:disabled) {
    background: transparent;
    color: var(--primary);
  }

  .hero-ip-btn:hover:not(:disabled) .hero-ip {
    color: var(--primary);
  }

  .hero-ip-btn:active:not(:disabled) {
    transform: scale(0.98);
  }

  .ip-copied {
    display: inline-flex;
    color: var(--ok);
    flex: none;
  }

  .hero-ip {
    font-size: calc(22px * var(--ui-scale));
    font-weight: 700;
    line-height: 1.15;
    color: var(--text-strong);
    letter-spacing: -0.02em;
    transition: color 0.16s ease;
  }

  /* IP type + quality pills (p2 / p3 red box). */
  .hero-tags {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    animation: tag-pop 0.34s var(--ease-spring) backwards;
  }

  .hero-sub-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .hero-reprobe {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 20px;
    padding: 0 7px;
    border-radius: 999px;
    font-size: calc(11px * var(--ui-scale));
    font-weight: 550;
    color: var(--primary);
    background: color-mix(in srgb, var(--primary) 10%, transparent);
    border: 1px solid color-mix(in srgb, var(--primary) 24%, transparent);
    transition: background-color 0.16s ease, border-color 0.16s ease, transform 0.14s ease;
  }

  .hero-reprobe:hover:not(:disabled) {
    background: color-mix(in srgb, var(--primary) 16%, transparent);
    border-color: color-mix(in srgb, var(--primary) 38%, transparent);
  }

  .hero-reprobe:active:not(:disabled) {
    transform: scale(0.96);
  }

  :global(html[data-motion='reduced']) .hero-reprobe {
    transition: none;
  }

  .ip-pill {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 1.5px 9px;
    border-radius: 999px;
    font-size: calc(11px * var(--ui-scale));
    font-weight: 650;
    line-height: 1.45;
    white-space: nowrap;
  }

  .ip-pill.type {
    background: var(--card-2);
    color: var(--text);
    border: 1px solid var(--line);
  }

  .ip-pill.auto {
    background: var(--primary-soft);
    color: var(--primary);
    border: 1px solid color-mix(in srgb, var(--primary) 24%, transparent);
  }

  .ip-pill.quality.q-excellent {
    background: #4ade80;
    color: #052e16;
  }

  .ip-pill.quality.q-good {
    background: var(--primary-soft);
    color: var(--primary);
  }

  .ip-pill.quality.q-fair {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .ip-pill.quality.q-poor {
    background: var(--bad-soft);
    color: var(--bad);
  }

  :global(html[data-theme='light']) .ip-pill.quality.q-excellent {
    background: var(--ok-soft);
    color: var(--ok);
  }

  .hero-meta {
    margin-top: 2px;
    display: grid;
    grid-template-columns: minmax(66px, auto) minmax(0, 1fr) minmax(56px, auto);
    gap: 8px 20px;
  }

  .hero-meta > div {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .hero-meta strong {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .hero-ctl {
    position: relative;
    z-index: 1;
    flex: none;
    width: 112px;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  /* Layer 1: Concentric ambient liquid wave expanding from the orb's center. */
  .orb-ambient {
    position: absolute;
    left: 50%;
    top: 50%;
    width: 420px;
    height: 420px;
    transform: translate(-50%, -50%);
    pointer-events: none;
    z-index: 0;
  }

  .amb-rot {
    transform-box: view-box;
    transform-origin: 210px 210px;
    animation: svg-spin 46s linear infinite;
    animation-play-state: paused;
  }

  .amb-rot-rev {
    transform-box: view-box;
    transform-origin: 210px 210px;
    animation: svg-spin 64s linear infinite reverse;
    animation-play-state: paused;
  }

  .orb-ambient.spinning .amb-rot,
  .orb-ambient.spinning .amb-rot-rev {
    animation-play-state: running;
  }

  .amb-wave-inner {
    fill: color-mix(in srgb, var(--primary) 9%, transparent);
  }

  /* Layer 2: Continuous polar-wave morphing power orb with radial inner core. */
  .hero-orb {
    position: relative;
    z-index: 1;
    width: 96px;
    height: 96px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--primary);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    transition: transform 0.28s var(--ease-bounce);
  }

  .hero-orb:hover:not(:disabled) {
    background: transparent;
    transform: scale(1.05);
  }

  .hero-orb:active:not(:disabled) {
    transform: scale(0.91);
  }

  .hero-orb:disabled {
    opacity: 0.78;
  }

  .orb-svg {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    overflow: visible;
    pointer-events: none;
  }

  .orb-rot {
    transform-box: view-box;
    transform-origin: 50px 50px;
    animation: svg-spin 22s linear infinite;
    animation-play-state: paused;
  }

  .orb-rot.spinning {
    animation-play-state: running;
  }

  .orb-shape {
    fill: color-mix(in srgb, var(--primary) 58%, #dce7ff);
    transition: fill 0.36s ease;
  }

  :global(html[data-theme='light']) .orb-shape {
    fill: var(--primary);
  }

  :global(html[data-theme='light']) .hero-orb.on .orb-shape {
    fill: color-mix(in srgb, var(--primary) 72%, #ffffff);
  }

  .orb-busy-arc {
    fill: none;
    stroke: var(--primary);
    stroke-width: 2.5;
    stroke-linecap: round;
    stroke-dasharray: 52 212;
    transform-box: view-box;
    transform-origin: 50px 50px;
    animation: svg-spin 1.15s linear infinite;
  }

  .orb-inner-core {
    fill: #1b1d24;
    filter: drop-shadow(0 3px 8px rgba(0, 0, 0, 0.42));
  }

  :global(html[data-theme='light']) .orb-inner-core {
    fill: #ffffff;
    filter: drop-shadow(0 3px 8px rgba(15, 23, 42, 0.14));
  }

  .orb-glyph {
    position: relative;
    z-index: 2;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: #0e1d42;
    transition: color 0.22s ease, transform 0.28s var(--ease-bounce);
  }

  .orb-glyph.core-active {
    color: color-mix(in srgb, var(--primary) 64%, #e2ebff);
  }

  :global(html[data-theme='light']) .orb-glyph {
    color: #ffffff;
  }

  :global(html[data-theme='light']) .orb-glyph.core-active {
    color: var(--primary);
  }

  .orb-glyph.busy {
    animation: orb-glyph-pulse 1.2s ease-in-out infinite;
  }

  @keyframes orb-glyph-pulse {
    0%, 100% { transform: scale(1); opacity: 0.92; }
    50% { transform: scale(0.88); opacity: 0.56; }
  }

  @keyframes svg-spin {
    from { transform: rotate(0deg); }
    to { transform: rotate(360deg); }
  }

  /* Outbound mode strip: equal-width segments across the card. (Not `.pills.grow`
     — that class is for row layouts and would stretch this one vertically.) */
  .modes {
    display: flex;
    flex: none;
    width: 100%;
    margin-top: 2px;
  }

  .modes > button {
    flex: 1 1 0;
    min-width: 0;
    justify-content: center;
    padding: 6px 10px;
  }

  .modes.disabled > button:disabled {
    opacity: 0.72;
  }

  .modes.disabled > button.active,
  .modes.disabled > button.active:hover:not(:disabled) {
    background: var(--primary-soft);
    color: var(--primary);
  }

  /* Row 2 standalone outbound card (matches sysproxy / tun height cleanly). */
  .tile.outbound-tile {
    display: flex;
    flex-direction: column;
    justify-content: center;
    padding: 10px var(--pad-x);
    min-height: 58px;
  }

  .outbound-row {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    min-width: 0;
  }

  .tile.outbound-tile .modes {
    flex: 1;
    min-width: 0;
    width: auto;
    margin-top: 0;
  }

  .tile.outbound-tile .modes > button {
    flex: 1 1 0;
    min-width: 0;
    padding: 6px 8px;
  }

  .tile.outbound-tile .modes > button :global(.icon) {
    transition: transform 0.22s var(--ease-bounce);
  }

  .tile.outbound-tile .modes > button.active :global(.icon) {
    transform: scale(1.14);
  }

  .outbound-lead {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text);
    white-space: nowrap;
    flex: none;
  }

  .rate-stat {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .figure.rate-up {
    color: var(--up);
  }

  .figure.rate-down {
    color: var(--down);
  }

  .lan-ip {
    font-size: calc(19px * var(--ui-scale));
    font-weight: 700;
    font-family: var(--font-mono);
    color: var(--text-strong);
    letter-spacing: -0.02em;
    line-height: 1.25;
  }

  .port-strip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-top: auto;
  }

  .port-strip strong {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  /* ---- dual-track traffic card ----
     `lane` (not `track`): the Material switch uses `.track` and this scoped
     rule would otherwise hit the switch inside the dashboard tiles. */
  .tracks {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 14px;
  }

  .lane {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .lane-label {
    display: inline-flex;
    align-items: center;
    gap: 5px;
  }

  .lane .figure.up {
    color: var(--up);
  }

  .lane .figure.down {
    color: var(--down);
  }

  /* Wide chart pinned to the card's bottom edge (normal flow, so it can never
     paint over the figures); negative margins bleed it to the edges. */
  .spark-wrap {
    position: relative;
    flex: 1;
    min-height: 76px;
    width: calc(100% + 2 * var(--pad-x));
    margin: auto calc(-1 * var(--pad-x)) calc(-1 * var(--pad-y));
    display: flex;
    align-items: stretch;
    pointer-events: none;
  }

  .spark-wrap.interactive {
    pointer-events: auto;
    cursor: crosshair;
  }

  .spark {
    display: block;
    width: 100%;
    height: 100%;
  }

  .spark-grid {
    stroke: var(--line-strong);
    stroke-opacity: 0.24;
    stroke-width: 1;
    stroke-dasharray: 2 3;
  }

  .scrub-line {
    position: absolute;
    top: 4px;
    bottom: 0;
    width: 1px;
    background: var(--line-strong);
    pointer-events: none;
    transform: translateX(-0.5px);
  }

  .scrub-dot {
    position: absolute;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    transform: translate(-50%, -50%);
    box-shadow: 0 0 0 2px var(--card);
    pointer-events: none;
  }

  .scrub-dot.up { background: var(--up); }
  .scrub-dot.down { background: var(--down); }

  .scrub-tip {
    position: absolute;
    top: 4px;
    transform: translateX(-50%);
    padding: 2px 7px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow-sm);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
    white-space: nowrap;
    pointer-events: none;
    z-index: 2;
  }

  .live-beacon {
    position: absolute;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    transform: translate(-50%, -50%);
    pointer-events: none;
  }

  .live-beacon::after {
    content: '';
    position: absolute;
    inset: -3px;
    border-radius: 50%;
    border: 1.5px solid currentColor;
    animation: beacon-ring 2s ease-out infinite;
  }

  .live-beacon.up { background: var(--up); color: var(--up); }
  .live-beacon.down { background: var(--down); color: var(--down); }

  @keyframes beacon-ring {
    0% { transform: scale(0.7); opacity: 0.75; }
    100% { transform: scale(2.1); opacity: 0; }
  }

  .spark-empty {
    position: relative;
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0 var(--pad-x) 8px;
  }

  .spark-empty::before {
    content: '';
    position: absolute;
    left: var(--pad-x);
    right: var(--pad-x);
    top: 50%;
    border-top: 1px dashed var(--line-strong);
    opacity: 0.35;
  }

  .spark-empty span {
    position: relative;
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--card);
    color: var(--faint);
    font-size: calc(11px * var(--ui-scale));
  }

  /* ---- compact row tiles ---- */
  .compact-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
    line-height: 1.3;
  }

  .compact-text strong {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
    white-space: nowrap;
  }

  .compact-text .small {
    text-wrap: pretty; /* no lone character on the second line when narrow */
  }

  /* Switch tiles pick up a soft accent wash while ON, so the state reads at a
     glance without adding any chrome. */
  .tile.switch-on {
    background: linear-gradient(135deg, var(--primary-soft), var(--card) 76%);
    border-color: var(--primary-ring);
  }

  .tile.switch-on .ibadge.on {
    box-shadow: 0 2px 10px -3px var(--primary-ring);
  }

  /* ---- small tiles ---- */
  .cfg-name-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .cfg-name {
    font-size: calc(14.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    min-width: 0;
  }

  .cfg-swap-btn {
    width: 24px;
    height: 24px;
    padding: 0;
    border: none;
    border-radius: 8px;
    background: transparent;
    color: var(--muted);
    flex: none;
  }

  .cfg-swap-btn:hover:not(:disabled) {
    background: var(--primary-soft);
    color: var(--primary);
  }

  .cfg-swap-btn:hover:not(:disabled) :global(.icon) {
    transform: scale(1.14) rotate(8deg);
  }

  .cfg-swap-btn :global(.icon) {
    transition: transform 0.22s var(--ease-bounce);
  }

  .quota {
    margin-top: auto;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .wave-wrap {
    position: relative;
    width: 100%;
    height: 12px;
  }

  .wave {
    width: 100%;
    height: 12px;
    display: block;
    overflow: visible;
  }

  .wave-tip {
    position: absolute;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--primary);
    transform: translate(-50%, -50%);
    pointer-events: none;
  }

  .wave-tip::after {
    content: '';
    position: absolute;
    inset: -3px;
    border-radius: 50%;
    border: 1.5px solid var(--primary);
    animation: beacon-ring 2.2s ease-out infinite;
  }

  .matrix {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px;
    margin-top: auto;
  }

  .cell {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 10px;
    font-size: calc(11.5px * var(--ui-scale));
    transition: background 0.16s ease, transform 0.16s var(--ease-spring);
  }

  .cell:hover {
    background: var(--card-hover);
    transform: translateY(-1px);
  }

  .cell.testing {
    background-image: linear-gradient(90deg, var(--card-2) 25%, var(--card-hover) 50%, var(--card-2) 75%);
    background-size: 200% 100%;
    animation: shimmer-sweep 1.2s ease-in-out infinite;
    animation-delay: calc(var(--si, 0) * 110ms);
  }

  .svc-icon {
    color: var(--text);
    display: inline-flex;
    flex: none;
  }

  .svc-ms {
    font-weight: 600;
    flex: none;
    white-space: nowrap;
    display: inline-flex;
    align-items: center;
    min-height: 16px;
    transition: color 0.18s ease;
  }

  :global(.svc-spin) {
    color: var(--muted);
  }

  .svc-ms-val {
    display: inline-block;
    animation: tag-pop 0.26s var(--ease-spring) backwards;
  }

  .sys-row {
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    gap: 16px;
    min-width: 0;
  }

  .sys-mem,
  .sys-net {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .sys-net {
    text-align: right;
    align-items: flex-end;
  }

  .ip {
    font-size: calc(14px * var(--ui-scale));
    font-weight: 700;
    font-family: var(--font-mono);
    color: var(--text-strong);
    letter-spacing: -0.01em;
  }

  .membar {
    height: 8px;
    border-radius: 999px;
    background: var(--card-2);
    overflow: hidden;
    display: flex;
    gap: 3px;
    margin-top: auto;
  }

  /* `slice` (not `seg`): the global segmented control also styles `.seg`. */
  .membar .slice {
    height: 100%;
    min-width: 3px;
    border-radius: 999px;
    transition: width 0.45s cubic-bezier(0.2, 0.8, 0.2, 1);
  }

  .membar .slice.app {
    background: var(--mem-app);
  }

  .membar .slice.kernel {
    background: var(--mem-kernel);
  }

  .legend {
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
  }

  .legend .sw {
    display: inline-block;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    margin-right: 5px;
  }

  .legend .sw.app { background: var(--mem-app); }
  .legend .sw.kernel { background: var(--mem-kernel); }

  /* ---- bottom half & explicit pixel height ---- */
  .tile.tall {
    grid-row: span 2;
    min-height: 260px;
  }

  .tile.custom-h {
    height: var(--card-h);
    min-height: var(--card-h);
  }

  .tile.editing.custom-h {
    height: calc(var(--card-h) + 78px);
    min-height: calc(var(--card-h) + 78px);
  }

  .tile.compact.custom-h {
    align-content: center;
  }

  .tile.compact.editing {
    align-content: start;
  }

  .tile.custom-h .groups {
    max-height: none;
  }

  .tile.custom-h .mini-logs {
    max-height: none;
    flex: 1;
  }

  .tile.custom-h .week-chart {
    flex: 1;
    height: auto;
    min-height: 120px;
  }

  /* Row 4: matched viewport-filling height for connections and strategy groups. */
  .tile.has-table {
    min-height: 240px;
  }

  .tile.has-table:not(.custom-h) {
    height: clamp(240px, calc(100vh - 486px), 480px);
  }

  .tile.has-table.custom-h {
    min-height: var(--card-h);
  }

  .tile.groups-tile:not(.custom-h) {
    height: clamp(240px, calc(100vh - 486px), 480px);
    min-height: 240px;
  }

  .groups-tile .groups {
    contain: size;
    flex: 1;
    min-height: 0;
    max-height: none;
  }

  /* Six-column layout: every tile is full width, so spanning two rows has no
     meaning any more — and the row is content-sized, so the scroll area needs a
     height of its own (`contain: size` would collapse it to zero). */
  @media (max-width: 1199px) {
    .tile.tall {
      grid-row: auto;
    }

    .tile.has-table:not(.custom-h),
    .tile.groups-tile:not(.custom-h) {
      height: auto;
      min-height: 0;
    }

    .tile.has-table:not(.custom-h) .tablebox,
    .tile.tall .tablebox {
      contain: none;
      flex: none;
      height: 300px;
    }

    .groups-tile .groups {
      contain: none;
      max-height: 300px;
    }
  }

  /* The scroll area must not contribute its content height to the grid row:
     a long connection list would otherwise stretch the whole dashboard to
     thousands of pixels. `contain: size` takes it out of intrinsic sizing, so
     the tile keeps the height the grid gives it and the list scrolls inside. */
  .tablebox {
    flex: 1;
    min-height: 0;
    contain: size;
    padding-bottom: 2px;
  }

  /* ---- narrow cards ----
     A card can be resized down to a quarter of the row (≈ 230px at the default
     window, ≈ 360px on a 1446px-wide dashboard). The hero card's two-column
     layout (text · power key) squeezes the headline into one character per
     line at those widths, so below 400px it stacks instead and the key moves
     inline. `container-type: inline-size` on `.tile` makes this follow the
     card's own width, not the window's. */
  @container (max-width: 400px) {
    .hero {
      flex-direction: column;
      min-height: 0;
      gap: 10px;
    }

    .hero-ctl {
      width: auto;
      flex-direction: row;
      justify-content: flex-start;
      gap: 10px;
    }

    .hero-ctl::before {
      display: none;
    }

    .hero-orb {
      width: 76px;
      height: 76px;
    }

    .orb-ambient {
      width: 320px;
      height: 320px;
    }

    .hero-ip {
      font-size: calc(17px * var(--ui-scale));
    }

    .hero-meta {
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 6px 10px;
    }

    .modes > button {
      padding: 6px 4px;
      font-size: calc(11px * var(--ui-scale));
    }
  }

  .proc {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    border-radius: 5px;
    background: var(--card-hover);
    color: var(--muted);
    font-size: calc(9.5px * var(--ui-scale));
    font-weight: 700;
    margin-right: 6px;
    vertical-align: middle;
  }

  .recent {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .req {
    flex: none;
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 4px 8px;
    border-radius: var(--radius-xs);
    background: var(--card-2);
    font-size: calc(11px * var(--ui-scale));
  }

  .req-text {
    min-width: 0;
    word-break: break-all;
    color: var(--text);
  }

  /* Empty state: an icon and a sentence instead of a bare line of text. */
  .blank {
    flex: 1;
    min-height: 120px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    text-align: center;
    padding: 12px;
    color: var(--text);
  }

  .blank strong {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
  }

  .blank .muted {
    max-width: 300px;
  }

  .blank-icon {
    width: 44px;
    height: 44px;
    border-radius: 50%;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--card-2);
    color: var(--muted);
  }

  .exit-cell {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    max-width: 100%;
    min-width: 0;
  }

  .groups {
    flex: 1;
    min-height: 0;
    max-height: 300px;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    grid-auto-rows: max-content;
    gap: 6px;
    align-content: start;
  }

  @container (min-width: 520px) {
    .groups {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }

  .group {
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 9px;
    text-align: left;
    padding: 8px 10px;
    min-height: 48px;
    border: none;
    background: var(--card-2);
    min-width: 0;
    max-width: 100%;
    overflow: hidden;
  }

  .group:hover:not(:disabled) {
    background: var(--card-hover);
    transform: translateX(2px);
  }

  .group:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
  }

  .group.active-entry:active:not(:disabled) {
    background: color-mix(in srgb, var(--primary-soft) 84%, var(--card-2));
  }

  .group.active-entry {
    background: color-mix(in srgb, var(--primary-soft) 72%, var(--card-2));
    box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--primary) 28%, transparent);
  }

  .group-head-line {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .group-head-line strong {
    flex: 1;
    min-width: 0;
  }

  .group-active-pill {
    flex: none;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--primary-soft);
    color: var(--primary);
    font-size: calc(10px * var(--ui-scale));
    font-weight: 650;
    line-height: 1.5;
  }

  /* `align-items: stretch` (not flex-start) is what keeps the two text lines
     inside the card: with flex-start a nowrap line took its max-content width
     (335 px in a 136 px card) and painted over the next tile. */
  .group-text {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: stretch;
    min-width: 0;
    width: 100%;
    max-width: 100%;
    overflow: hidden;
    line-height: 1.3;
  }

  .group-text strong,
  .group-text > span {
    display: block;
    max-width: 100%;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .group-text strong {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .group-now {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    max-width: 100%;
  }

  :global(.rot) {
    transform: rotate(-90deg);
  }

  :global(.spin) {
    animation: spin 0.9s linear infinite;
  }

  @keyframes spin {
    to { transform: rotate(360deg); }
  }

  /* `idle` only ever arrives through the dynamic `stateCls`, so it is declared
     global: a scoped selector the compiler cannot see in the markup would be
     pruned as unused. */
  :global(.badge.idle) {
    color: var(--muted);
    background: var(--card-2);
  }

  /* ---- Edit mode: pointer-driven reorder + resize ---- */
  .tile.editing {
    cursor: grab;
    user-select: none;
    touch-action: none;
    padding-bottom: 20px;
  }

  /* The scrollable areas inside a card (connection table, group list) must keep
     scrolling on touch / pen while the card itself is a drag surface. */
  .tile.editing .scroll,
  .tile.editing .tablebox {
    touch-action: pan-y;
    cursor: default;
  }

  .tile.dragging {
    opacity: 0.45;
  }

  .tile.drag-over {
    border-color: var(--primary);
    box-shadow: 0 0 0 2px var(--primary-ring);
  }

  .tile.resizing {
    border-color: var(--primary);
    box-shadow: 0 0 0 2px var(--primary-ring);
  }

  /* Label that follows the pointer while a card is dragged. */
  .drag-ghost {
    position: fixed;
    z-index: var(--z-drawer);
    transform: translate(14px, 12px);
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 11px;
    border-radius: 999px;
    background: var(--primary);
    color: var(--on-primary);
    font-size: calc(11.5px * var(--ui-scale));
    font-weight: 600;
    box-shadow: var(--shadow);
    pointer-events: none;
    white-space: nowrap;
  }

  /* ---- Size controls ---- */
  .size-controls {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    gap: 6px;
    margin-top: 0;
    padding-top: 0;
    border-top: none;
    z-index: 3;
  }

  /* Compact (row) tiles are a three-column grid: the edit strip needs its own
     line, like `.card-tools` above it. */
  .tile.compact > .size-controls {
    grid-column: 1 / -1;
    margin-top: 0;
  }

  .resize-badge {
    position: absolute;
    right: 32px;
    bottom: 6px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--primary);
    color: var(--on-primary);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    line-height: 1.4;
    pointer-events: none;
    z-index: 4;
    box-shadow: var(--shadow-sm);
  }

  /* Sleek curved arc corner grip: drag horizontally for width, vertically for height. */
  .resize-handle {
    position: absolute;
    right: 4px;
    bottom: 4px;
    width: 24px;
    height: 24px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--faint);
    opacity: 0.78;
    cursor: nwse-resize;
    touch-action: none;
    z-index: 4;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    transition: color 0.14s ease, background 0.14s ease, opacity 0.14s ease;
  }

  .resize-handle:hover:not(:disabled),
  .resize-handle:active:not(:disabled),
  .tile.resizing .resize-handle {
    color: var(--primary);
    background: var(--primary-soft);
    opacity: 1;
    transform: none;
  }

  /* ---- Card library dialog ---- */
  .library-backdrop {
    position: fixed;
    inset: 0;
    background: rgba(8, 10, 18, 0.52);
    backdrop-filter: blur(5px);
    border: none;
    border-radius: 0;
    padding: 0;
    cursor: default;
    z-index: var(--z-library);
  }

  /* The shared `button:hover` / `button:active` rules must never paint this
     click-catcher (same reason as `.appearance-backdrop` in App.svelte). */
  .dash > button.library-backdrop:hover:not(:disabled),
  .dash > button.library-backdrop:active:not(:disabled) {
    background: rgba(8, 10, 18, 0.52);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  :global(html[data-theme='light']) .library-backdrop,
  :global(html[data-theme='light']) .dash > button.library-backdrop:hover:not(:disabled),
  :global(html[data-theme='light']) .dash > button.library-backdrop:active:not(:disabled) {
    background: rgba(20, 26, 48, 0.28);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  .library-dialog {
    position: fixed;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    margin: 0;
    width: 620px;
    max-width: calc(100vw - 32px);
    max-height: calc(100vh - 64px);
    display: flex;
    flex-direction: column;
    background: color-mix(in srgb, var(--card) 94%, transparent);
    backdrop-filter: blur(18px) saturate(1.2);
    color: var(--text);
    border: 1px solid var(--line-strong);
    border-radius: 22px;
    box-shadow: var(--shadow);
    z-index: var(--z-library-panel);
    outline: none;
  }

  .library-header {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 16px 18px 14px;
    border-bottom: 1px solid var(--line);
  }

  .library-ico {
    width: 30px;
    height: 30px;
    border-radius: 10px;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--primary-soft);
    color: var(--primary);
  }

  .library-close {
    width: 30px;
    height: 30px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: var(--card-2);
    color: var(--muted);
  }

  .library-close:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .library-header h2 {
    margin: 0;
    font-size: calc(15px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  .library-content {
    padding: 16px 18px 18px;
    overflow-y: auto;
    scrollbar-gutter: stable;
  }

  .library-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(250px, 1fr));
    gap: 10px;
    margin-top: 12px;
  }

  .library-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 11px 12px;
    background: var(--card-2);
    border-radius: 14px;
    border: 1px solid var(--line);
  }

  .library-add {
    border-radius: 999px;
    border: none;
    background: var(--primary-soft);
    color: var(--primary);
    font-weight: 600;
    padding: 5px 11px;
  }

  .library-add:hover:not(:disabled) {
    background: var(--primary);
    color: var(--on-primary);
  }

  .library-item-info {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
    flex: 1;
  }

  .library-item-info strong {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  /* ---- DIY card styles (unified minimalist + interactive charts) ---- */
  .live-pill {
    padding: 1px 8px;
    font-size: calc(10.5px * var(--ui-scale));
  }

  .btn-tonal {
    background: var(--card-2);
    border: none;
    color: var(--text);
    font-weight: 550;
  }

  .btn-tonal:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text-strong);
  }

  .full-w {
    width: 100%;
    margin-top: auto;
  }

  .full-w:active:not(:disabled) {
    transform: scale(0.99);
  }

  .sw {
    display: inline-block;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    margin-right: 4px;
    vertical-align: 0;
  }
  .sw.up { background: var(--up); }
  .sw.down { background: var(--down); }

  /* Today card */
  .today-hero {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .today-bar {
    height: 7px;
    border-radius: 999px;
    background: var(--card-2);
    overflow: hidden;
    display: flex;
    gap: 2px;
    transform-origin: left;
    animation: rank-grow 0.42s cubic-bezier(0.2, 0.8, 0.2, 1) both;
  }

  .t-slice {
    height: 100%;
    border-radius: 999px;
    transition: width 0.45s cubic-bezier(0.2, 0.8, 0.2, 1);
  }

  .t-slice.up { background: var(--up); }
  .t-slice.down { background: var(--down); }

  .today-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin-top: auto;
  }

  .today-cell {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 8px 10px;
  }

  .today-lbl {
    display: inline-flex;
    align-items: center;
  }

  .today-cell strong {
    font-size: calc(13.5px * var(--ui-scale));
    font-weight: 650;
  }

  .today-cell strong.up { color: var(--up); }
  .today-cell strong.down { color: var(--down); }

  /* Week bar chart */
  .week-tip {
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--primary);
    background: var(--primary-soft);
    padding: 1px 8px;
    border-radius: 999px;
    white-space: nowrap;
  }

  .week-chart {
    position: relative;
    flex: 1;
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    gap: 6px;
    min-height: 120px;
    padding: 12px 8px 6px;
    background: var(--card-2);
    border-radius: var(--radius-inner);
  }

  .wgrid {
    position: absolute;
    left: 10px;
    right: 10px;
    border-top: 1px dashed var(--line-strong);
    opacity: 0.35;
    pointer-events: none;
  }

  .wgrid.g1 { top: 32%; }
  .wgrid.g2 { top: 60%; }

  .week-bar {
    position: relative;
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 5px;
    height: 100%;
    padding: 4px 2px 2px;
    border-radius: var(--radius-xs);
    min-width: 0;
    transition: background 0.14s ease, opacity 0.16s ease;
  }

  .week-bar.hovered {
    background: var(--card-hover);
  }

  .week-bar.dimmed {
    opacity: 0.45;
  }

  .week-cols {
    flex: 1;
    width: 100%;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    gap: 3px;
    min-height: 0;
  }

  .bar-up,
  .bar-down {
    flex: 1;
    max-width: 11px;
    min-height: 2px;
    border-radius: 4px 4px 1px 1px;
    transform-origin: bottom;
    animation: dash-bar-grow 0.46s cubic-bezier(0.2, 0.85, 0.25, 1) both;
    animation-delay: calc(var(--i, 0) * 45ms);
    transition: height 0.35s cubic-bezier(0.2, 0.8, 0.2, 1), filter 0.14s ease;
  }

  .week-bar.hovered .bar-up,
  .week-bar.hovered .bar-down {
    filter: brightness(1.08);
  }

  @keyframes dash-bar-grow {
    from { transform: scaleY(0.06); opacity: 0.35; }
    to { transform: scaleY(1); opacity: 1; }
  }

  .bar-up { background: var(--up); }
  .bar-down { background: var(--down); }

  .week-label {
    font-size: calc(10px * var(--ui-scale));
    color: var(--muted);
    white-space: nowrap;
  }

  .week-foot {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  /* Ranking card */
  .mini-pills {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 2px;
    border-radius: 999px;
    background: var(--well);
    border: 1px solid var(--line);
  }

  .mini-pills > button {
    border: none;
    background: transparent;
    color: var(--muted);
    padding: 2px 9px;
    border-radius: 999px;
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
  }

  .mini-pills > button:hover:not(:disabled) {
    background: transparent;
    color: var(--text);
  }

  .mini-pills > button.active {
    background: var(--primary);
    color: var(--on-primary);
  }

  .rank-list {
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .rank-item {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 6px 8px;
    background: var(--card-2);
    border-radius: var(--radius-xs);
  }

  .rank-top {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .rank-num {
    width: 16px;
    text-align: center;
    font-size: calc(11px * var(--ui-scale));
    font-weight: 700;
    color: var(--muted);
    flex: none;
  }

  .rank-num.top {
    color: var(--primary);
  }

  .rank-name {
    flex: 1;
    min-width: 0;
    font-size: calc(12px * var(--ui-scale));
    font-weight: 500;
    color: var(--text);
  }

  .rank-name :global(.rank-flag) {
    margin-right: 5px;
    vertical-align: -1.5px;
  }

  .rank-value {
    font-size: calc(11.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    flex: none;
  }

  .rank-share {
    width: 28px;
    text-align: right;
    flex: none;
  }

  .rank-track {
    height: 4px;
    border-radius: 999px;
    background: var(--card);
    overflow: hidden;
  }

  .rank-fill {
    height: 100%;
    border-radius: 999px;
    background: var(--primary);
    transform-origin: left;
    animation: rank-grow 0.4s cubic-bezier(0.2, 0.8, 0.2, 1) both;
    animation-delay: calc(var(--i, 0) * 35ms);
    transition: width 0.4s cubic-bezier(0.2, 0.8, 0.2, 1);
  }

  @keyframes rank-grow {
    from { transform: scaleX(0); }
    to { transform: scaleX(1); }
  }

  /* Quick speed gauge card */
  .quick-speed {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    padding: 4px 0 2px;
  }

  .gauge-box {
    position: relative;
    width: 78px;
    height: 78px;
    display: grid;
    place-items: center;
  }

  .gauge-svg {
    width: 100%;
    height: 100%;
    transform: rotate(-90deg);
  }

  .gauge-svg.spinning {
    animation: spin 1.1s linear infinite;
  }

  .gauge-bg {
    fill: none;
    stroke: var(--card-2);
    stroke-width: 6;
  }

  .gauge-fg {
    fill: none;
    stroke-width: 6;
    stroke-linecap: round;
    transition: stroke-dashoffset 0.55s cubic-bezier(0.2, 0.8, 0.2, 1), stroke 0.25s ease;
  }

  .gauge-center {
    position: absolute;
    display: flex;
    align-items: baseline;
    justify-content: center;
    gap: 1px;
  }

  .gauge-center strong {
    font-size: calc(18px * var(--ui-scale));
    font-weight: 700;
    line-height: 1;
  }

  .gauge-center small {
    font-size: calc(9.5px * var(--ui-scale));
    font-weight: 600;
  }

  .speed-node {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    max-width: 100%;
  }

  /* Kernel info card */
  .kernel-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin-top: 2px;
  }

  .k-cell {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 9px 10px;
  }

  .k-cell strong {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  /* Quick actions card */
  .quick-actions {
    display: flex;
    flex-direction: column;
    gap: 6px;
    flex: 1;
  }

  .qa-btn {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 9px;
    padding: 8px 10px;
    border: none;
    border-radius: var(--radius-inner);
    background: var(--card-2);
    color: var(--text);
    font-size: calc(12px * var(--ui-scale));
    font-weight: 550;
    transition: background 0.14s ease, color 0.14s ease;
  }

  .qa-btn:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text-strong);
  }

  .qa-btn:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
    color: var(--text-strong);
  }

  .qa-btn:hover:not(:disabled) .qa-arr {
    transform: translateX(2px);
    color: var(--primary);
  }

  .qa-ico {
    width: 24px;
    height: 24px;
    border-radius: 7px;
    background: var(--card);
    color: var(--primary);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .qa-arr {
    color: var(--faint);
    display: inline-flex;
    transition: transform 0.14s ease, color 0.14s ease;
  }

  /* Mini logs card */
  .mini-logs {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-height: 110px;
    max-height: 220px;
    overflow-y: auto;
    scrollbar-gutter: stable;
  }

  .log-line {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 5px 9px;
    background: var(--card-2);
    border-radius: var(--radius-xs);
    font-size: calc(11px * var(--ui-scale));
    animation: log-in 0.18s ease both;
  }

  @keyframes log-in {
    from { opacity: 0; transform: translateY(-2px); }
    to { opacity: 1; transform: none; }
  }

  .log-level {
    flex: none;
    padding: 1px 6px;
    border-radius: 999px;
    font-size: calc(9.5px * var(--ui-scale));
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.02em;
  }

  .log-level.info { background: var(--info-soft); color: var(--info); }
  .log-level.warning { background: var(--warn-soft); color: var(--warn); }
  .log-level.error { background: var(--bad-soft); color: var(--bad); }

  .log-text {
    flex: 1;
    min-width: 0;
    color: var(--text);
  }

  /* Uptime card */
  .uptime-card {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding-top: 4px;
  }

  .uptime-clock {
    font-size: calc(26px * var(--ui-scale));
    font-weight: 700;
    color: var(--text-strong);
    letter-spacing: -0.02em;
    line-height: 1.1;
  }

  .uptime-bar {
    width: 100%;
    height: 3px;
    border-radius: 999px;
    background: var(--card-2);
    overflow: hidden;
    position: relative;
  }

  .uptime-bar.active::after {
    content: '';
    position: absolute;
    inset: 0;
    width: 38%;
    border-radius: 999px;
    background: linear-gradient(90deg, transparent, var(--primary), transparent);
    animation: uptime-sweep 2.4s ease-in-out infinite;
  }

  @keyframes uptime-sweep {
    0% { transform: translateX(-100%); }
    100% { transform: translateX(300%); }
  }

  .uptime-summary {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 6px;
    width: 100%;
  }

  .summary-item {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    padding: 7px 4px;
  }

  .summary-item strong {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    white-space: nowrap;
  }
</style>
