<script lang="ts">
  import { untrack } from 'svelte';
  import {
    store,
    kernelStateLabel,
    ruleModeLabel,
    DASH_CARDS,
    type DashCardId,
  } from '../lib/store.svelte';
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
  import { GLOBAL_GROUP, isGroupEntry, resolveOutbound } from '../lib/outbound';
  import Icon from '../lib/Icon.svelte';
  import ProxyDrawer from '../lib/ProxyDrawer.svelte';
  import ProfileDrawer from '../lib/ProfileDrawer.svelte';
  import * as api from '../lib/ipc';
  import { DELAY_TIMEOUT_MS } from '../lib/ipc';
  import type { RuleMode, ProxyEntry, ConnectionEntry } from '../lib/ipc';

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

  let status = $derived(store.status);
  let activeProfile = $derived(
    store.profiles.find((p) => p.meta.active) ?? store.profiles[0] ?? null,
  );
  let latest = $derived(store.traffic.length ? store.traffic[store.traffic.length - 1] : null);
  let kernelRunning = $derived(
    status?.kernel_state === 'running' || status?.kernel_state === 'verifying',
  );
  let kernelBusy = $derived(
    status?.kernel_state === 'starting' ||
      status?.kernel_state === 'verifying' ||
      status?.kernel_state === 'reloading' ||
      status?.kernel_state === 'rolling_back',
  );
  let sysProxyOn = $derived(status?.mode === 'system_proxy');
  let tunOn = $derived(status?.mode === 'tun');

  let stateLabel = $derived(
    status ? (kernelStateLabel[status.kernel_state] ?? status.kernel_state) : '未连接',
  );
  let stateCls = $derived(
    status?.kernel_state === 'running'
      ? 'ok'
      : status?.kernel_state === 'failed'
        ? 'bad'
        : kernelBusy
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
  let egress = $derived(store.egress);
  let groups = $derived.by((): { name: string; now: string }[] => {
    const out: { name: string; now: string }[] = [];
    for (const [name, entry] of Object.entries(store.proxies) as [string, ProxyEntry][]) {
      if (!isGroupEntry(entry) || name === GLOBAL_GROUP) continue;
      out.push({ name, now: entry.now ?? '—' });
    }
    // GLOBAL is the exit in global mode; surface it first there (and when it
    // is the only group in the config, so the card never reads 暂无策略组).
    const globalEntry = store.proxies[GLOBAL_GROUP];
    const globalMode = store.ruleMode === 'global';
    if (isGroupEntry(globalEntry) && (globalMode || !out.length)) {
      out.unshift({ name: GLOBAL_GROUP, now: globalEntry.now ?? '—' });
    }
    out.sort((a, b) => {
      if (a.name === GLOBAL_GROUP) return -1;
      if (b.name === GLOBAL_GROUP) return 1;
      if (a.name === '🚀 节点选择') return -1;
      if (b.name === '🚀 节点选择') return 1;
      return 0;
    });
    return out;
  });
  /**
   * The outbound traffic actually leaves through, resolved from the proxy map
   * for the current outbound mode — never "the first group in the map": the
   * backend returns groups sorted by name, so `⚡ 自动选择` comes before the
   * `🚀 节点选择` group the built-in rules route through.
   */
  let outbound = $derived(resolveOutbound(store.proxies, store.ruleMode));
  let currentNode = $derived(outbound.node);
  /** What a latency probe can be sent to (`null` when nothing is resolved). */
  let probeTarget = $derived(outbound.probe);

  /** Big headline: public egress IP when known, else what is serving right now. */
  let heroValue = $derived(
    egress?.ip ?? currentNode ?? (kernelRunning ? `端口 ${store.metrics?.mixed_port ?? '—'}` : '未连接'),
  );
  // Always names the resolved outbound next to the exit country, so the card
  // visibly follows the node / mode the user picked on the 代理 page.
  let heroSub = $derived(
    egress
      ? `${egress.country_code ?? '—'} · ${currentNode ?? '出口 IP'}`
      : kernelRunning
        ? store.ruleMode === 'direct'
          ? '直连模式'
          : '当前节点'
        : '内核未运行',
  );
  let heroOrg = $derived(egress?.org ?? currentNode ?? '—');
  /** Region code shown in the round badge (Windows has no flag emoji). */
  let region = $derived(
    egress?.country_code && /^[A-Za-z]{2}$/.test(egress.country_code)
      ? egress.country_code.toUpperCase()
      : '',
  );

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

  function series(pick: (p: { up: number; down: number }) => number) {
    const pts = store.traffic;
    const w = 100;
    const h = 40;
    if (pts.length < 2) return { line: '', area: '' };
    // Smooth the samples themselves (5-point binomial): one 12 KB/s sample
    // between idle ticks becomes a soft mound instead of a needle.
    const values = smoothTraffic(pts.map(pick));
    const step = w / (values.length - 1);
    const coords = values.map((v, i) => ({
      x: i * step,
      y: h - 1.5 - Math.min(1, v / chartMax) * (h - 9),
    }));
    const line = smoothPath(coords);
    return { line, area: `${line} L${w},${h} L0,${h} Z` };
  }

  let upSeries = $derived(series((p) => p.up));
  let downSeries = $derived(series((p) => p.down));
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

  /** Sine wave for the used part of the quota bar (viewBox 100×8). */
  let wavePath = $derived.by(() => {
    if (!waveEnd) return '';
    // Always show a visible sliver: a hairline at 0.05% would read as "empty".
    const end = waveEnd;
    const amp = 2.05;
    const wavelength = 7.4;
    let d = '';
    for (let x = 0; x <= end + 0.01; x += 0.5) {
      const y = 4 - Math.sin((x / wavelength) * Math.PI * 2) * amp;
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
    try {
      const next: Partial<Record<ServiceId, { key: string; ms: number }>> = {};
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
          next[svc.id] = { key, ms };
        }),
      );
      if (seq !== serviceSeq || key !== serviceKey()) return;
      serviceResults = next;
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
    const chains = c.chains ?? [];
    return chains.length ? chains[chains.length - 1] : '—';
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
    if (starting || store.busy) {
      el.checked = store.status?.mode === kind;
      return;
    }
    const active = kind === 'system_proxy' ? sysProxyOn : tunOn;
    try {
      if (active) {
        await store.setMode('direct');
        return;
      }
      if (!kernelRunning) {
        starting = true;
        await store.kernelStart();
        starting = false;
      }
      if (store.status?.kernel_state === 'running' || store.status?.kernel_state === 'verifying') {
        await store.setMode(kind);
      } else {
        store.notify('err', '内核未就绪，请检查订阅后重试');
      }
    } finally {
      // The checkbox is a controlled input: mirror the authoritative mode so a
      // failed switch never leaves the UI showing "on".
      el.checked = store.status?.mode === kind;
    }
  }

  async function toggleKernel(): Promise<void> {
    if (store.busy) return;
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
    // Applying a profile restarts the kernel: serialise it against the other
    // kernel / proxy state changes.
    const report = await store.runExclusive('刷新订阅', () => api.refreshProfile(id));
    if (report) {
      store.lastReport = report;
      if (report.outcome.ok) store.notify('ok', '订阅已刷新');
      else store.notify('err', `刷新失败：${report.error ?? '未知错误'}`);
      await store.refreshProfiles();
      await store.refreshStatus();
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
  /** Vertical travel (px) of the corner handle that switches the double height. */
  const TALL_THRESHOLD_PX = 72;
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

  function startResize(e: PointerEvent, id: DashCardId, el: HTMLElement): void {
    if (!store.dashEditing || drag || e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    drag = {
      kind: 'resize',
      id,
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      span: store.getDashCardSpan(id),
      tall: store.isDashCardTall(id),
      columnWidth: Math.max(1, columnWidth()),
    };
    resizing = id;
    try {
      el.setPointerCapture(e.pointerId);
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
    // Corner handle: horizontal travel picks the width (in grid columns),
    // dragging clearly down / up switches the double height on / off.
    const span = drag.span + Math.round((e.clientX - drag.startX) / drag.columnWidth);
    const dy = e.clientY - drag.startY;
    const tall = dy >= TALL_THRESHOLD_PX ? true : dy <= -TALL_THRESHOLD_PX ? false : drag.tall;
    if (span !== store.getDashCardSpan(drag.id) || tall !== store.isDashCardTall(drag.id)) {
      store.setDashCardSize(drag.id, span, tall);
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

  /** Resize handlers (the select / checkbox in the card's edit strip). */
  function handleResize(id: DashCardId, span: number, tall: boolean): void {
    store.setDashCardSize(id, span, tall);
  }

  /** Card library */
  function openLibrary(): void {
    store.dashLibraryOpen = true;
  }

  function closeLibrary(): void {
    store.dashLibraryOpen = false;
  }

  function getCardDescription(id: string): string {
    const descriptions: Record<string, string> = {
      status: '连接指挥：电源键、出口 IP 与出站模式',
      traffic: '实时上下行速率与趋势曲线',
      sysproxy: '系统代理开关',
      tun: '虚拟网卡（TUN）开关',
      services: '常用站点连通性测速',
      config: '当前订阅、流量配额与到期时间',
      connections: '实时连接 / 最近请求列表',
      groups: '策略组快捷入口',
      system: '内存占用、内网 IP 与混合端口',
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

{#if store.health}
  <div class="banner" role="alert">
    <Icon name="alert" size={16} />
    <span>{store.health}</span>
    <span class="spacer"></span>
    <button type="button" class="ghost sm" onclick={() => (store.health = null)}>知道了</button>
  </div>
{/if}

<div class="page dash">
  <header class="page-head">
    <h1>仪表盘</h1>
    <span class="spacer"></span>
    {#if store.dashEditing}
      <button type="button" class="round-btn" title="恢复默认布局" aria-label="恢复默认布局" onclick={() => store.resetDashLayout()}>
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
          按住卡片拖动调整顺序；拖动卡片右下角的把手调整宽度（向下拖切换双倍高度）；✕ 移除卡片。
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
      <!-- svelte-ignore a11y_no_static_element_interactions, a11y_no_noninteractive_element_interactions -->
      <section
        class="tile span{store.getDashCardSpan(id)}"
        class:tall={store.isDashCardTall(id)}
        class:compact={id === 'sysproxy' || id === 'tun'}
        class:switch-on={(id === 'sysproxy' && sysProxyOn) || (id === 'tun' && tunOn)}
        class:editing={store.dashEditing}
        class:has-table={id === 'connections'}
        class:dragging={store.dashDragging === id}
        class:drag-over={store.dashDragOver === id && store.dashDragging !== id}
        class:resizing={resizing === id}
        data-card-id={id}
        onpointerdown={(e) => startDrag(e, id, e.currentTarget as HTMLElement)}
        onpointermove={moveDrag}
        onpointerup={endDrag}
        onpointercancel={cancelDrag}
      >
        {#if store.dashEditing}
          <div class="card-tools">
            <span class="muted small">{labelOf(id)}</span>
            <span class="spacer"></span>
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
          <!-- Size controls (the corner handle is the mouse shortcut) -->
          <div class="size-controls">
            <select
              class="size-select"
              value={store.getDashCardSpan(id)}
              aria-label="{labelOf(id)} 宽度"
              onchange={(e) => handleResize(id, parseInt(e.currentTarget.value), store.isDashCardTall(id))}
            >
              {#each SPAN_OPTIONS as o (o.span)}
                <option value={o.span}>{o.label}</option>
              {/each}
            </select>
            <label class="tall-toggle">
              <input
                type="checkbox"
                checked={store.isDashCardTall(id)}
                onchange={(e) => handleResize(id, store.getDashCardSpan(id), e.currentTarget.checked)}
              />
              <span class="muted small">双倍高度</span>
            </label>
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
          </div>
          <!-- The handle captures the pointer; move / up bubble up to the card,
               which owns the single drag state. -->
          <button
            type="button"
            class="resize-handle"
            title="拖动调整宽度；向下拖切换双倍高度"
            aria-label="调整 {labelOf(id)} 的大小"
            onpointerdown={(e) => startResize(e, id, e.currentTarget as HTMLElement)}
          ></button>
        {/if}

        {#if id === 'status'}
          <!-- Aether Clash's own command card: status, exit, prism power key and
               the outbound mode in one place (no separate floating strip). -->
          <div class="hero">
            <div class="hero-info">
              <div class="tile-head">
                <Icon name="shield" size={14} />
                <span class="label">连接指挥</span>
                <span class="badge {stateCls}"><span class="dot {stateCls}"></span>{stateLabel}</span>
              </div>
              <div class="hero-main">
                <span class="flag" aria-hidden="true">
                  {#if region}{region}{:else}<Icon name="globe" size={15} />{/if}
                </span>
                <div class="hero-text">
                  <strong class="hero-ip num ellipsis" title={heroValue}>{heroValue}</strong>
                  <span class="muted small ellipsis">{heroSub}</span>
                </div>
              </div>
              <div class="hero-meta">
                <div>
                  <span class="muted small">运行时长</span>
                  <strong class="num">{kernelRunning ? formatClock(store.metrics?.uptime_secs ?? 0) : '—'}</strong>
                </div>
                <div>
                  <span class="muted small">组织</span>
                  <strong class="ellipsis" title={heroOrg}>{heroOrg}</strong>
                </div>
                <div>
                  <span class="muted small">混合端口</span>
                  <strong class="num">{store.metrics?.mixed_port ?? '—'}</strong>
                </div>
              </div>
            </div>
            <div class="hero-ctl">
              <button
                type="button"
                class="prism"
                class:on={kernelRunning}
                class:busy={kernelBusy || starting}
                title={kernelRunning ? '停止内核' : '启动内核'}
                aria-label={kernelRunning ? '停止内核' : '启动内核'}
                aria-pressed={kernelRunning}
                disabled={!!store.busy || starting}
                onclick={toggleKernel}
              >
                <span class="prism-frame" aria-hidden="true"></span>
                <Icon name="power" size={26} stroke={2} />
              </button>
              <span class="prism-caption muted small">{kernelRunning ? '运行中' : '点击启动'}</span>
            </div>
          </div>
          <div class="pills modes" role="group" aria-label="出站模式">
            {#each RULE_MODES as m (m)}
              <button
                type="button"
                class={store.ruleMode === m ? 'active' : ''}
                disabled={!kernelRunning}
                onclick={() => store.setRuleMode(m)}
              >
                <Icon name={m === 'rule' ? 'layers' : m === 'global' ? 'globe' : 'link'} size={13} />
                {ruleModeLabel(m)}
              </button>
            {/each}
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
            {#if upSeries.line}
              <path d={upSeries.area} fill="url(#gUp)" />
              <path d={downSeries.area} fill="url(#gDown)" />
              <path d={upSeries.line} fill="none" style="stroke: var(--up)" stroke-width="1.2" stroke-linecap="round" vector-effect="non-scaling-stroke" />
              <path d={downSeries.line} fill="none" style="stroke: var(--down)" stroke-width="1.5" stroke-linecap="round" vector-effect="non-scaling-stroke" />
            {:else}
              <text x="50" y="22" text-anchor="middle" style="fill: var(--faint)" font-size="3.2">启动内核后显示实时速率</text>
            {/if}
          </svg>
        {:else if id === 'sysproxy'}
          <span class="ibadge" class:on={sysProxyOn}><Icon name="monitor" size={15} /></span>
          <div class="compact-text">
            <strong>系统代理</strong>
            <span class="muted small">
              {#if sysProxyOn}
                已开启 · 端口 {store.metrics?.mixed_port ?? '—'}
              {:else if tunOn}
                已关闭 · 当前使用虚拟网卡
              {:else}
                已关闭 · 系统流量直连
              {/if}
            </span>
          </div>
          <label class="switch">
            <input
              type="checkbox"
              checked={sysProxyOn}
              disabled={!!store.busy || starting}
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
              {tunOn ? '已开启 · 全局接管所有应用流量' : '已关闭 · 开启时自动就绪'}
            </span>
          </div>
          <label class="switch">
            <input
              type="checkbox"
              checked={tunOn}
              disabled={!!store.busy || starting}
              aria-label="TUN 模式开关"
              onchange={(e) => toggleProxySwitch('tun', e.currentTarget as HTMLInputElement)}
            />
            <span class="track"></span>
          </label>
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
            {#each SERVICES as svc (svc.id)}
              <div class="subcard cell" title={`${svc.label} · ${serviceText(svc.id)}`}>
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
                <span class="svc-ms num {serviceCls(svc.id)}">{serviceText(svc.id)}</span>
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
              disabled={!!store.busy || !activeProfile}
              onclick={refreshProfile}
            >
              <Icon name="refresh" size={13} />
            </button>
            <button type="button" class="round-btn sm" title="打开配置抽屉" aria-label="打开配置抽屉" onclick={() => store.openDrawer({ kind: 'profiles' })}>
              <Icon name="chevron" size={13} class="rot" />
            </button>
          </div>
          {#if activeProfile}
            <div class="cfg-name ellipsis" title={activeProfile.meta.name}>{activeProfile.meta.name}</div>
            <div class="row small muted">
              <span>更新于 {formatAgo(activeProfile.meta.updated_at)}</span>
              <span class="spacer"></span>
              {#if expireDays !== null}
                <span class={expireDays <= 3 ? 'err' : ''}>{expireDays === 0 ? '已到期' : `剩余 ${expireDays} 天`}</span>
              {/if}
            </div>
            {#if total > 0}
              <div class="quota">
                <svg class="wave" viewBox="0 0 100 8" preserveAspectRatio="none" aria-hidden="true">
                  <line x1="0" y1="4" x2="100" y2="4" style="stroke: var(--line-strong)" stroke-width="1" vector-effect="non-scaling-stroke" />
                  {#if wavePath}
                    <path d={wavePath} fill="none" style="stroke: var(--primary)" stroke-width="2.4" stroke-linecap="round" vector-effect="non-scaling-stroke" />
                    <line x1={waveEnd} y1="4" x2={waveEnd} y2="4.01" style="stroke: var(--primary)" stroke-width="4.4" stroke-linecap="round" vector-effect="non-scaling-stroke" />
                  {/if}
                </svg>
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
            <button type="button" class="ghost sm" onclick={() => store.openDrawer({ kind: 'profiles' })}>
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
                    <col style="width: 11.5%" /><col style="width: 18.5%" /><col style="width: 6.5%" />
                    <col style="width: 13.5%" /><col style="width: 11%" /><col class="num-col" />
                    <col class="num-col" /><col class="num-col" />
                  </colgroup>
                  <thead>
                    <tr>
                      <th>来源</th><th>目标</th><th>协议</th><th>规则</th><th>出口</th>
                      <th class="num">下载</th><th class="num">上传</th><th class="num">时长</th>
                    </tr>
                  </thead>
                  <tbody>
                    {#each rows as c (c.id)}
                      <tr>
                        <td title={sourceText(c)}>
                          <span class="proc">{initialOf(procName(c) || sourceText(c))}</span>{sourceText(c)}
                        </td>
                        <td title={targetText(c)}>{targetText(c)}</td>
                        <td>{protoText(c)}</td>
                        <td title={ruleText(c)}>{ruleText(c)}</td>
                        <td title={exitText(c)}>{exitText(c)}</td>
                        <td class="num">{formatBytes(c.download ?? 0)}</td>
                        <td class="num">{formatBytes(c.upload ?? 0)}</td>
                        <td class="num">{connAge(c)}</td>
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
              <strong>{kernelRunning ? '暂无策略组数据' : '内核未运行'}</strong>
              <span class="muted small">导入订阅并启动内核后，这里会列出可切换的策略组。</span>
            </div>
          {:else}
            <div class="groups scroll">
              {#each groups as g (g.name)}
                <button
                  type="button"
                  class="subcard group"
                  onclick={() => store.openDrawer({ kind: 'proxies', group: g.name })}
                  title={`${g.name} → ${g.now}（在抽屉中切换节点）`}
                >
                  <span class="ibadge square">{initialOf(g.name)}</span>
                  <span class="group-text">
                    <strong class="ellipsis">{g.name}</strong>
                    <span class="muted small ellipsis">{g.now}</span>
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
          <div class="tile-head">
            <Icon name="chart" size={13} />
            <span class="label">今日流量</span>
            <span class="spacer"></span>
            <button type="button" class="round-btn sm" title="查看流量统计" onclick={() => store.go('traffic')}>
              <Icon name="chevron" size={13} class="rot" />
            </button>
          </div>
          <div class="today-stats">
            <div class="stat-row">
              <span class="muted small">上传</span>
              <strong class="num">{formatBytes(store.stats?.today.up ?? 0)}</strong>
            </div>
            <div class="stat-row">
              <span class="muted small">下载</span>
              <strong class="num">{formatBytes(store.stats?.today.down ?? 0)}</strong>
            </div>
            <div class="stat-row">
              <span class="muted small">总计</span>
              <strong class="num">{formatBytes((store.stats?.today.up ?? 0) + (store.stats?.today.down ?? 0))}</strong>
            </div>
          </div>
        {:else if id === 'week'}
          <div class="tile-head">
            <Icon name="chart" size={13} />
            <span class="label">近 7 天流量</span>
          </div>
          {#if store.stats?.days?.length}
            <div class="week-chart">
              {#each store.stats.days.slice(-7) as day}
                <div class="week-bar">
                  <div class="bar-up" style={`height: ${Math.min(100, (day.up / Math.max(1, ...store.stats.days.map(d => d.up + d.down))) * 100)}%`}></div>
                  <div class="bar-down" style={`height: ${Math.min(100, (day.down / Math.max(1, ...store.stats.days.map(d => d.up + d.down))) * 100)}%`}></div>
                  <span class="week-label">{day.date.slice(5)}</span>
                </div>
              {/each}
            </div>
          {:else}
            <div class="blank">
              <span class="blank-icon"><Icon name="chart" size={22} /></span>
              <strong>暂无流量数据</strong>
              <span class="muted small">使用代理后会自动记录流量统计。</span>
            </div>
          {/if}
        {:else if id === 'top_rank'}
          <div class="tile-head">
            <Icon name="sort" size={13} />
            <span class="label">流量排行</span>
          </div>
          {#if store.stats?.nodes?.length}
            <div class="rank-list">
              {#each store.stats.nodes.slice(0, 5) as node, i}
                <div class="rank-item">
                  <span class="rank-num">{i + 1}</span>
                  <span class="rank-name ellipsis">{node.name}</span>
                  <span class="rank-value num">{formatBytes(node.up + node.down)}</span>
                </div>
              {/each}
            </div>
          {:else}
            <div class="blank">
              <span class="blank-icon"><Icon name="sort" size={22} /></span>
              <strong>暂无排行数据</strong>
              <span class="muted small">使用代理后会自动记录节点流量。</span>
            </div>
          {/if}
        {:else if id === 'quick_speed'}
          <div class="tile-head">
            <Icon name="zap" size={13} />
            <span class="label">快捷测速</span>
          </div>
          <div class="quick-speed">
            <div class="speed-value">
              <span class="figure num {serviceCls('google')}">{serviceText('google')}</span>
              <span class="muted small">当前节点延迟</span>
            </div>
            <button
              type="button"
              class="sm"
              disabled={serviceTesting || !kernelRunning || !probeTarget}
              onclick={runServiceTest}
            >
              <Icon name="refresh" size={13} class={serviceTesting ? 'spin' : ''} />
              {serviceTesting ? '测速中' : '重新测速'}
            </button>
          </div>
        {:else if id === 'kernel_info'}
          <div class="tile-head">
            <Icon name="chip" size={13} />
            <span class="label">内核与版本</span>
          </div>
          <div class="kernel-info">
            <div class="info-row">
              <span class="muted small">当前版本</span>
              <strong>{store.info?.kernel_version ?? '—'}</strong>
            </div>
            <div class="info-row">
              <span class="muted small">平台</span>
              <strong>{store.info?.platform ?? '—'}</strong>
            </div>
            <button type="button" class="sm" onclick={() => store.go('settings')}>
              <Icon name="refresh" size={13} />检查更新
            </button>
          </div>
        {:else if id === 'quick_actions'}
          <div class="tile-head">
            <Icon name="settings" size={13} />
            <span class="label">快捷操作</span>
          </div>
          <div class="quick-actions">
            <button type="button" class="sm" onclick={refreshProfile} disabled={!activeProfile}>
              <Icon name="refresh" size={13} />刷新订阅
            </button>
            <button type="button" class="sm" onclick={closeAllConnections} disabled={!kernelRunning}>
              <Icon name="x" size={13} />断开全部连接
            </button>
            <button type="button" class="sm" onclick={copyProxyAddress}>
              <Icon name="copy" size={13} />复制代理地址
            </button>
          </div>
        {:else if id === 'mini_logs'}
          <div class="tile-head">
            <Icon name="logs" size={13} />
            <span class="label">实时日志</span>
          </div>
          {#if store.logs.length}
            <div class="mini-logs">
              {#each store.logs.slice(-8).reverse() as log}
                <div class="log-line">
                  <span class="log-level {log.level}">{log.level}</span>
                  <span class="log-text ellipsis">{log.payload}</span>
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
          </div>
          <div class="uptime-card">
            <div class="uptime-value">
              <strong class="figure num">{kernelRunning ? formatClock(store.metrics?.uptime_secs ?? 0) : '—'}</strong>
            </div>
            <div class="uptime-summary">
              <div class="summary-item">
                <span class="muted small">TCP</span>
                <strong class="num">{tcpCount}</strong>
              </div>
              <div class="summary-item">
                <span class="muted small">UDP</span>
                <strong class="num">{udpCount}</strong>
              </div>
              <div class="summary-item">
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
      onclick={closeLibrary}
    ></button>
    <dialog class="library-dialog" open aria-label="卡片库">
      <div class="library-header">
        <h2>卡片库</h2>
        <span class="spacer"></span>
        <button type="button" class="round-btn sm" aria-label="关闭卡片库" onclick={closeLibrary}>
          <Icon name="close" size={14} />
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
              <button type="button" class="sm" onclick={() => store.addDashCard(card.id)}>
                <Icon name="plus" size={12} />添加
              </button>
            </div>
          {:else}
            <p class="hint" style="margin:0">所有卡片都已在仪表盘上。</p>
          {/each}
        </div>
      </div>
    </dialog>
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
      <ProfileDrawer onclose={() => store.closeDrawer()} />
    {/if}
  {/if}
</div>

<style>
  .banner {
    display: flex;
    align-items: center;
    gap: 10px;
    background: var(--warn-soft);
    border: 1px solid var(--warn);
    color: var(--warn);
    border-radius: var(--radius-inner);
    padding: 10px 14px;
    margin-bottom: 12px;
    font-size: calc(12.5px * var(--ui-scale));
  }

  /* The dashboard fills the window: `.page` is a flex column, the grid takes
     the remaining height and stretches its rows, so the connection table
     absorbs whatever is left (no black hole below). */
  .dash .bento {
    flex: 1;
    align-content: stretch;
  }

  .editor-bar {
    background: var(--primary-soft);
    border: 1px dashed var(--primary-ring);
    border-radius: var(--radius-inner);
    padding: 10px 12px;
  }

  .card-tools {
    display: flex;
    align-items: center;
    gap: 2px;
    margin: -4px -6px 2px;
    padding: 2px 4px;
    border-radius: var(--radius-xs);
    background: var(--card-2);
    z-index: 2;
  }

  /* ---- hero command card ---- */
  .hero {
    display: flex;
    align-items: stretch;
    gap: 12px;
    flex: 1;
    min-height: 132px;
  }

  .hero-info {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .hero-main {
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
  }

  .flag {
    width: 34px;
    height: 34px;
    border-radius: 50%;
    background: var(--card-2);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    font-size: calc(11px * var(--ui-scale));
    font-weight: 700;
    letter-spacing: 0.02em;
    color: var(--text);
    flex: none;
  }

  .hero-text {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .hero-ip {
    font-size: calc(22px * var(--ui-scale));
    font-weight: 700;
    line-height: 1.15;
    color: var(--text-strong);
    letter-spacing: -0.01em;
  }

  .hero-meta {
    margin-top: auto;
    display: grid;
    grid-template-columns: repeat(3, minmax(0, auto));
    justify-content: start;
    gap: 8px 18px;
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
    /* A value must never break into one character per line, however narrow the
       card was resized: clip it and let the `title` tooltip carry the rest. */
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .hero-ctl {
    flex: none;
    width: 132px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    position: relative;
  }

  /* Soft tonal backlight — a surface, not a glow. */
  .hero-ctl::before {
    content: '';
    position: absolute;
    inset: -30px -40px -30px -10px;
    background: radial-gradient(circle at 55% 45%, var(--primary-soft), transparent 68%);
    pointer-events: none;
  }

  /* Aether Clash signature key: a rounded squircle with an inset frame
     (the prism motif of the brand mark), not a generic round button. */
  .prism {
    position: relative;
    width: 84px;
    height: 84px;
    padding: 0;
    border: none;
    border-radius: 30px;
    background: var(--card-2);
    color: var(--muted);
    transition: transform 0.16s ease, color 0.16s ease, background 0.16s ease;
  }

  .prism:hover:not(:disabled) {
    background: var(--card-hover);
    transform: translateY(-1px);
  }

  .prism:disabled {
    opacity: 0.6;
  }

  .prism-frame {
    position: absolute;
    inset: 9px;
    border-radius: 22px;
    border: 1.5px solid var(--line-strong);
    transition: border-color 0.16s ease;
  }

  .prism :global(.icon) {
    position: relative;
  }

  .prism.on {
    background: var(--primary);
    color: var(--on-primary);
  }

  .prism.on .prism-frame {
    border-color: color-mix(in srgb, var(--on-primary) 38%, transparent);
  }

  .prism.on:hover:not(:disabled) {
    background: var(--primary-container);
  }

  .prism.busy {
    animation: pulse 1.1s ease-in-out infinite;
  }

  .prism-caption {
    position: relative;
    font-size: calc(11px * var(--ui-scale));
  }

  @keyframes pulse {
    0%, 100% { transform: scale(1); }
    50% { transform: scale(0.95); }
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
  .spark {
    display: block;
    flex: none;
    width: calc(100% + 2 * var(--pad-x));
    height: 76px;
    margin: auto calc(-1 * var(--pad-x)) calc(-1 * var(--pad-y));
    pointer-events: none;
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
  .cfg-name {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .quota {
    margin-top: auto;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .wave {
    width: 100%;
    height: 12px;
    display: block;
    overflow: visible;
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
    transition: width 0.25s ease;
  }

  .membar .slice.app {
    background: linear-gradient(90deg, var(--mem-app), color-mix(in srgb, var(--mem-app) 78%, white));
  }

  .membar .slice.kernel {
    background: linear-gradient(90deg, var(--mem-kernel), color-mix(in srgb, var(--mem-kernel) 78%, white));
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

  /* ---- bottom half ---- */
  .tile.tall {
    grid-row: span 2;
    min-height: 260px;
  }

  /* The connection table has its own minimum: `.tablebox` is `contain: size`,
     so it contributes nothing to the row height and a card that was resized to
     a normal height would collapse it to a couple of pixels. A fixed
     `min-height` on the card gives the list a real viewport again, and a
     `tall` card simply grows past it. */
  .tile.has-table {
    min-height: 320px;
  }

  /* Six-column layout: every tile is full width, so spanning two rows has no
     meaning any more — and the row is content-sized, so the scroll area needs a
     height of its own (`contain: size` would collapse it to zero). */
  @media (max-width: 1199px) {
    .tile.tall {
      grid-row: auto;
    }

    .tile.tall .tablebox {
      contain: none;
      flex: none;
      height: 300px;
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

    .prism {
      width: 48px;
      height: 48px;
      border-radius: 18px;
    }

    .prism-frame {
      inset: 6px;
      border-radius: 13px;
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

  .groups {
    flex: 1;
    min-height: 0;
    max-height: 300px;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px;
    align-content: start;
  }

  .group {
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 9px;
    text-align: left;
    padding: 8px 10px;
    border: none;
    background: var(--card-2);
    min-width: 0;
    max-width: 100%;
    overflow: hidden;
  }

  .group:hover:not(:disabled) {
    background: var(--card-hover);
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
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  /* Compact (row) tiles are a three-column grid: the edit strip needs its own
     line, like `.card-tools` above it. */
  .tile.compact > .size-controls {
    grid-column: 1 / -1;
    margin-top: 0;
  }

  .size-select {
    flex: 1;
    min-width: 0;
    padding: 4px 8px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--line);
    background: var(--card-2);
    color: var(--text);
    font-size: calc(11px * var(--ui-scale));
    cursor: pointer;
  }

  .tall-toggle {
    display: flex;
    align-items: center;
    gap: 4px;
    cursor: pointer;
    white-space: nowrap;
  }

  .tall-toggle input {
    cursor: pointer;
  }

  /* Corner handle: drag horizontally for the width, down / up for double height. */
  .resize-handle {
    position: absolute;
    right: 0;
    bottom: 0;
    width: 22px;
    height: 22px;
    padding: 0;
    border: none;
    border-radius: var(--radius-xs) 0 0 0;
    background: var(--primary-soft);
    cursor: nwse-resize;
    touch-action: none;
    z-index: 3;
  }

  .resize-handle::after {
    content: '';
    position: absolute;
    right: 5px;
    bottom: 5px;
    width: 8px;
    height: 8px;
    border-right: 2px solid var(--primary);
    border-bottom: 2px solid var(--primary);
    border-bottom-right-radius: 2px;
  }

  .resize-handle:hover:not(:disabled),
  .resize-handle:active:not(:disabled) {
    background: var(--primary);
  }

  .resize-handle:hover:not(:disabled)::after,
  .resize-handle:active:not(:disabled)::after {
    border-color: var(--on-primary);
  }

  /* ---- Card library dialog ---- */
  .library-backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.5);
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
    background: rgba(0, 0, 0, 0.5);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  /* Native <dialog open> (implicit role=dialog, no a11y warning) with the UA
     chrome reset so it renders as a card. */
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
    background: var(--card);
    color: var(--text);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-card);
    box-shadow: var(--shadow);
    z-index: var(--z-library-panel);
  }

  .library-header {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 14px 18px;
    border-bottom: 1px solid var(--line);
  }

  .library-header h2 {
    margin: 0;
    font-size: calc(15px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .library-content {
    padding: 16px 18px 18px;
    overflow-y: auto;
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
    padding: 10px 12px;
    background: var(--card-2);
    border-radius: var(--radius-inner);
    border: 1px solid var(--line);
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

  /* ---- DIY card styles ---- */
  .today-stats {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 8px;
  }

  .stat-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 8px 12px;
    background: var(--card-2);
    border-radius: var(--radius-sm);
  }

  .stat-row strong {
    font-size: calc(14px * var(--ui-scale));
    font-weight: 600;
    color: var(--primary);
  }

  .week-chart {
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    gap: 8px;
    height: 120px;
    margin-top: 12px;
    padding: 8px;
    background: var(--card-2);
    border-radius: var(--radius-sm);
  }

  .week-bar {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    height: 100%;
  }

  .bar-up,
  .bar-down {
    width: 100%;
    min-height: 2px;
    border-radius: 2px;
    transition: height 0.3s ease;
  }

  .bar-up {
    background: var(--primary);
  }

  .bar-down {
    background: var(--accent);
  }

  .week-label {
    font-size: calc(10px * var(--ui-scale));
    color: var(--muted);
    white-space: nowrap;
  }

  .rank-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 8px;
  }

  .rank-item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    background: var(--card-2);
    border-radius: var(--radius-sm);
  }

  .rank-num {
    width: 20px;
    height: 20px;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--primary);
    color: var(--on-primary);
    border-radius: 50%;
    font-size: calc(11px * var(--ui-scale));
    font-weight: 600;
  }

  .rank-name {
    flex: 1;
    font-size: calc(12px * var(--ui-scale));
  }

  .rank-value {
    font-size: calc(12px * var(--ui-scale));
    font-weight: 600;
    color: var(--primary);
  }

  .quick-speed {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 12px;
    padding: 16px;
    margin-top: 8px;
  }

  .speed-value {
    text-align: center;
  }

  .speed-value .figure {
    font-size: calc(28px * var(--ui-scale));
  }

  .kernel-info {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 8px;
  }

  .info-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 8px 12px;
    background: var(--card-2);
    border-radius: var(--radius-sm);
  }

  .info-row strong {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 600;
  }

  .quick-actions {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 8px;
  }

  .quick-actions button {
    width: 100%;
    justify-content: flex-start;
  }

  .mini-logs {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-top: 8px;
    max-height: 200px;
    overflow-y: auto;
  }

  .log-line {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    background: var(--card-2);
    border-radius: var(--radius-sm);
    font-size: calc(11px * var(--ui-scale));
  }

  .log-level {
    padding: 2px 6px;
    border-radius: 3px;
    font-size: calc(10px * var(--ui-scale));
    font-weight: 600;
    text-transform: uppercase;
  }

  .log-level.info {
    background: var(--info-soft);
    color: var(--info);
  }

  .log-level.warning {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .log-level.error {
    background: var(--error-soft);
    color: var(--error);
  }

  .log-text {
    flex: 1;
    color: var(--text);
  }

  .uptime-card {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 12px;
    padding: 16px;
    margin-top: 8px;
  }

  .uptime-value {
    text-align: center;
  }

  .uptime-value .figure {
    font-size: calc(32px * var(--ui-scale));
    color: var(--primary);
  }

  .uptime-summary {
    display: flex;
    gap: 16px;
    width: 100%;
  }

  .summary-item {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding: 8px;
    background: var(--card-2);
    border-radius: var(--radius-sm);
  }

  .summary-item strong {
    font-size: calc(14px * var(--ui-scale));
    font-weight: 600;
  }
</style>
