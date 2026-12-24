<script lang="ts">
  // The desktop floating ball: its own always-on-top, transparent window.
  //
  // Collapsed it is a 60 px true sphere centred in a transparent 68×68 window:
  // a status ring coloured by the live latency, the delay read-out on top and
  // the main (download) rate underneath. A click (pointer travel < 4 px)
  // expands it into a 300×410 panel that can switch nodes, flip proxy /
  // outbound modes, start / stop the kernel and copy the proxy address.
  //
  // Losing focus collapses it back to the sphere: the Rust side resizes the
  // window and emits `aether://floating-expanded`, so the frontend always
  // follows the real shape of the window.

  import { onMount, tick, untrack } from 'svelte';
  import { fade, fly } from 'svelte/transition';
  import { cubicOut } from 'svelte/easing';
  import { listen } from '@tauri-apps/api/event';
  import * as api from '../lib/ipc';
  import { DELAY_TIMEOUT_MS, type ProxyEntry, type RuleMode } from '../lib/ipc';
  import { store, kernelStateLabel, modeLabel, ruleModeLabel } from '../lib/store.svelte';
  import { formatBytes, formatRate, formatCompactRate, delayClass } from '../lib/format';
  import { isGroupEntry, resolveOutbound, SPECIAL_TYPES } from '../lib/outbound';
  import { ProxySwitchCoordinator } from '../lib/proxy-switch';
  import Icon from '../lib/Icon.svelte';
  import Flag from '../lib/Flag.svelte';
  import { detectCountryCode, stripFlagEmoji } from '../lib/flags';
  import * as win from '../lib/window';

  const RULE_MODES: RuleMode[] = ['rule', 'global', 'direct'];
  const PROXY_MODES: { id: 'direct' | 'system_proxy' | 'tun'; label: string }[] = [
    { id: 'direct', label: '直连' },
    { id: 'system_proxy', label: '系统代理' },
    { id: 'tun', label: '虚拟网卡' },
  ];
  /** Delay probe target: answers with 204 and no body. */
  const DELAY_URL = 'https://www.gstatic.com/generate_204';
  /** How often the sphere re-measures the current node's delay. */
  const DELAY_EVERY_MS = 30_000;
  /** A press that moved the pointer further than this is a drag, not a click. */
  const DRAG_THRESHOLD_PX = 4;

  let expanded = $state(false);
  let delay = $state<number | null>(null);
  let delayTesting = $state(false);
  let testingGroup = $state(false);
  let testingNode = $state<string | null>(null);
  let copiedAddr = $state(false);

  const switcher = new ProxySwitchCoordinator({
    session: () => store.sessionId,
    select: (group, name) => store.runVoid('切换节点', () => api.selectProxy(group, name)),
    list: () => api.listProxies(),
  });
  let note = $state<string | null>(null);
  let noteTimer: ReturnType<typeof setTimeout> | null = null;
  let delayTimer: ReturnType<typeof setInterval> | null = null;
  /** True while the sphere / panel is being dragged (visual press feedback). */
  let dragging = $state(false);

  /**
   * Group the user picked by hand, tagged with the outbound mode it was picked
   * in (`group: ''` = "no group"). Switching rule ↔ global must retarget the
   * list at the group that mode actually routes through (`GLOBAL` in global
   * mode) — otherwise a click would change a group nothing is routed through
   * while the panel still claims the node was switched.
   */
  let picked = $state<{ mode: RuleMode; group: string } | null>(null);

  /**
   * Horizontal strategy-group strip inside the 300 px panel. Four chips
   * (e.g. 3 groups + GLOBAL) do not fit at once, so the active chip is kept
   * centred when the panel opens / the mode changes, and tiny ‹ › buttons make
   * the hidden chips discoverable.
   */
  let chipRowEl = $state<HTMLDivElement | undefined>(undefined);
  let chipNav = $state({ left: false, right: false });
  let chipKey = '';

  function updateChipNav(): void {
    const row = chipRowEl;
    if (!row) return;
    const max = Math.max(0, row.scrollWidth - row.clientWidth);
    const left = row.scrollLeft > 1;
    const right = row.scrollLeft < max - 1;
    if (chipNav.left !== left || chipNav.right !== right) chipNav = { left, right };
  }

  function scrollChips(dir: -1 | 1): void {
    const row = chipRowEl;
    if (!row) return;
    row.scrollBy({ left: dir * Math.max(72, row.clientWidth * 0.7), behavior: 'smooth' });
  }

  // Keep the selected chip (e.g. GLOBAL after switching to 全局 mode) visible.
  $effect(() => {
    if (!expanded) {
      chipKey = '';
      return;
    }
    const names = groups.map((g) => g.name).join('\u0001');
    const key = `${targetGroup}\u0002${names}`;
    if (key === chipKey) return;
    chipKey = key;
    void tick().then(() => {
      const row = chipRowEl;
      if (!row) return;
      const active = row.querySelector<HTMLElement>('.chip.active');
      if (active) {
        const rowRect = row.getBoundingClientRect();
        const chipRect = active.getBoundingClientRect();
        const left =
          row.scrollLeft + (chipRect.left - rowRect.left) - (row.clientWidth - chipRect.width) / 2;
        row.scrollTo({ left: Math.max(0, left), behavior: 'smooth' });
      }
      requestAnimationFrame(updateChipNav);
    });
  });

  /**
   * Delays measured inside the open group, tagged with the kernel session they
   * belong to. One object on purpose: the session and the map must change
   * together, and a map from a previous kernel must never come back through a
   * later probe.
   */
  let groupDelay = $state<{ session: number; map: Record<string, number> }>({
    session: -1,
    map: {},
  });

  /** Guards every delayed answer: only the newest probe may commit. */
  let delaySeq = 0;
  /** Exit key of the probe in flight / last started (plain: no rendering). */
  let probeKey = '';
  /** Exit key the displayed `delay` was measured through (reactive: rendered). */
  let measuredKey = $state('');
  let disposed = false;

  let status = $derived(store.status);
  let kernelRunning = $derived(
    status?.kernel_state === 'running' || status?.kernel_state === 'verifying',
  );
  let stateCls = $derived(
    status?.kernel_state === 'running'
      ? 'ok'
      : status?.kernel_state === 'failed'
        ? 'bad'
        : kernelRunning
          ? 'warn'
          : 'idle',
  );
  let latest = $derived(store.traffic.length ? store.traffic[store.traffic.length - 1] : null);
  let outbound = $derived(resolveOutbound(store.proxies, store.ruleMode));
  let probeTarget = $derived(outbound.probe);

  /** Every proxy group in the kernel's map — `GLOBAL` included: in global mode
   *  it is the group that decides the exit, so it must be selectable. */
  let groups = $derived.by(() => {
    const out: { name: string; now: string }[] = [];
    for (const [name, entry] of Object.entries(store.proxies) as [string, ProxyEntry][]) {
      if (!isGroupEntry(entry)) continue;
      out.push({ name, now: entry.now ?? '—' });
    }
    return out;
  });

  /**
   * The group a click on a node actually modifies: the entry group of the
   * current outbound mode, unless the user picked another one **in this mode**
   * and that group still exists. An explicit "no group" choice is honoured
   * (otherwise the derived value would snap the select straight back).
   */
  let targetGroup = $derived.by(() => {
    if (picked && picked.mode === store.ruleMode) {
      if (picked.group === '') return '';
      if (isGroupEntry(store.proxies[picked.group])) return picked.group;
    }
    return outbound.entry ?? '';
  });

  /** Members of the target group, with the special outbounds labelled. */
  let members = $derived.by(() => {
    if (!targetGroup) return [];
    const entry = store.proxies[targetGroup];
    return (entry?.all ?? []).map((name) => {
      const node = store.proxies[name];
      return {
        name,
        type: node?.type ?? '',
        special: !!node?.type && SPECIAL_TYPES.has(node.type),
        group: isGroupEntry(node),
      };
    });
  });
  function say(text: string): void {
    note = text;
    if (noteTimer) clearTimeout(noteTimer);
    noteTimer = setTimeout(() => (note = null), 2200);
  }

  /** Everything that can change the exit a delay was measured through. */
  function exitKey(): string {
    return [
      store.sessionId,
      store.ruleMode,
      outbound.entry ?? '',
      outbound.node ?? '',
      kernelRunning,
    ].join('|');
  }

  /** Measure the delay of the node traffic currently leaves through. */
  async function measure(): Promise<void> {
    const target = probeTarget;
    if (!kernelRunning || !target) {
      delay = null;
      return;
    }
    const key = exitKey();
    const seq = ++delaySeq;
    delayTesting = true;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 560));
    try {
      const [ms] = await Promise.all([
        api.proxyDelay(target, DELAY_URL, DELAY_TIMEOUT_MS),
        minSpin,
      ]);
      if (seq === delaySeq && !disposed && key === exitKey()) {
        delay = ms;
        measuredKey = key;
      }
    } catch {
      await minSpin;
      if (seq === delaySeq && !disposed && key === exitKey()) {
        delay = -1;
        measuredKey = key;
      }
    } finally {
      if (seq === delaySeq) delayTesting = false;
    }
  }

  /**
   * Re-measure only when the exit changes (session / outbound mode / node).
   * The proxy map is replaced on every poll, so comparing the resolved exit —
   * not the map — is what keeps this from probing every 2.5 s.
   */
  $effect(() => {
    const key = exitKey();
    if (key === probeKey) return;
    probeKey = key;
    // `measure` reads more reactive state than the key above: run it untracked
    // so this effect can never re-trigger itself through its own writes.
    untrack(() => void measure());
  });

  function delayText(ms: number | null): string {
    if (ms === null) return '—';
    if (ms < 0) return '超时';
    return `${ms} ms`;
  }

  function delayCls(ms: number | null | undefined): string {
    if (ms === null || ms === undefined) return 'delay-none';
    return ms < 0 ? 'delay-bad' : delayClass(ms);
  }

  /**
   * Measured delay of the current exit, or `null` when it belongs to a
   * previous one (the exit changed while the probe was in flight) — so a late
   * answer is never shown under a node it was not measured on.
   */
  let shownDelay = $derived.by(() => {
    if (!kernelRunning || !probeTarget) return null;
    return measuredKey === exitKey() ? delay : null;
  });

  /** Outer ring colour: green / amber / coral by latency, grey when stopped. */
  let ringCls = $derived.by(() => {
    if (!kernelRunning) return 'idle';
    if (shownDelay !== null) {
      if (shownDelay < 0) return 'bad';
      if (shownDelay < 150) return 'ok';
      if (shownDelay < 400) return 'warn';
      return 'bad';
    }
    return delayTesting ? 'warn' : 'ok';
  });

  /** Liquid fill level inside the crystal ball (scales softly with live download speed). */
  let liquidLevel = $derived.by(() => {
    if (!kernelRunning) return 38;
    const down = latest?.down ?? 0;
    if (down <= 0) return 46;
    return Math.min(72, Math.round(46 + Math.log10(down + 1) * 4.2));
  });

  /** Full read-out for the sphere's tooltip / screen-reader label. */
  let ballTitle = $derived.by(() => {
    const state = status ? (kernelStateLabel[status.kernel_state] ?? status.kernel_state) : '未连接';
    const d =
      shownDelay === null
        ? delayTesting
          ? '测速中'
          : '未测速'
        : shownDelay < 0
          ? '超时'
          : `${shownDelay} ms`;
    return `${state} · 延迟 ${d} · 下载 ${formatRate(latest?.down ?? 0)} · 点击展开`;
  });

  async function setExpanded(next: boolean): Promise<void> {
    if (expanded === next) return;
    expanded = next;
    try {
      await api.floatingSetExpanded(next);
    } catch {
      // The window could not be resized: keep the panel visible anyway.
    }
    if (next) {
      await store.refreshProxies();
      await store.refreshConnections();
    }
  }

  // ---- dragging ----------------------------------------------------------
  // Pointer events + the backend window position. The window position is only
  // read once the pointer has actually moved, so a plain click never depends on
  // an IPC round-trip and can never be mistaken for a drag.
  interface Press {
    id: number;
    startX: number;
    startY: number;
    /** Window position when the drag began (`null` while still being fetched). */
    origin: { x: number; y: number } | null;
    loading: boolean;
    moved: boolean;
    /** The drag really started: a click must no longer expand / collapse. */
    swallowClick: boolean;
  }
  let press: Press | null = null;
  /**
   * `click` must be ignored until this timestamp (ms) when a drag just ended.
   * A deadline rather than a flag + timeout: it does not depend on whether the
   * browser dispatches the `click` in the same task as the `pointerup`.
   */
  let swallowClickUntil = 0;

  function onPointerDown(e: PointerEvent): void {
    if (e.button !== 0 || press) return;
    const el = e.currentTarget as HTMLElement;
    const target = e.target as HTMLElement | null;
    // Controls *inside* the surface must keep working (buttons, the scrollable
    // node list). The sphere itself is the drag handle — it is a <button>, so
    // a control that is the surface must not exclude itself.
    const control = target?.closest('button, input, select, a, .scroll');
    if (control && control !== el) return;
    try {
      // Keep receiving moves once the pointer leaves the (tiny) window.
      el.setPointerCapture(e.pointerId);
    } catch {
      /* a synthetic pointer cannot be captured: the drag still works */
    }
    press = {
      id: e.pointerId,
      startX: e.screenX,
      startY: e.screenY,
      origin: null,
      loading: false,
      moved: false,
      swallowClick: false,
    };
  }

  async function onPointerMove(e: PointerEvent): Promise<void> {
    const p = press;
    if (!p || e.pointerId !== p.id) return;
    const dx = e.screenX - p.startX;
    const dy = e.screenY - p.startY;
    if (!p.moved) {
      if (Math.hypot(dx, dy) < DRAG_THRESHOLD_PX) return;
      p.moved = true;
      dragging = true;
      // A real drag: whatever the pointerup reports, the click that follows
      // must not open / close the panel.
      p.swallowClick = true;
    }
    if (!p.origin) {
      if (p.loading) return; // the next move carries a fresher position
      p.loading = true;
      const pos = await win.outerPosition();
      if (press !== p) return; // released while the position was in flight
      p.loading = false;
      if (!pos) return;
      p.origin = pos;
    }
    // `screenX/Y` are CSS pixels, the window position is in device pixels.
    const scale = window.devicePixelRatio || 1;
    await win.setPhysicalPosition(p.origin.x + dx * scale, p.origin.y + dy * scale);
  }

  function onPointerUp(e: PointerEvent): void {
    const p = press;
    if (!p || e.pointerId !== p.id) return;
    press = null;
    dragging = false;
    if (p.swallowClick) {
      swallowClickUntil = performance.now() + 300;
    }
    // Without a start position (the drag began before the window position
    // came back) there is nothing to save: the window never moved.
    if (!p.origin) return;
    const scale = window.devicePixelRatio || 1;
    const x = Math.round(p.origin.x + (e.screenX - p.startX) * scale);
    const y = Math.round(p.origin.y + (e.screenY - p.startY) * scale);
    api.floatingSavePos(x, y).catch(() => {
      /* the position is a convenience, never worth a visible error */
    });
  }

  /** The gesture was taken away (touch scroll, focus loss): never save it. */
  function onPointerCancel(): void {
    const p = press;
    if (!p) return;
    press = null;
    dragging = false;
    if (p.swallowClick) {
      swallowClickUntil = performance.now() + 300;
    }
  }

  function toggleExpanded(next: boolean): void {
    // A drag that just ended must not open / close the panel.
    if (performance.now() < swallowClickUntil) return;
    void setExpanded(next);
  }
  // ---- actions -----------------------------------------------------------
  async function switchProxyMode(mode: 'direct' | 'system_proxy' | 'tun'): Promise<void> {
    await store.setMode(mode);
  }

  async function toggleKernel(): Promise<void> {
    if (kernelRunning) await store.kernelStop();
    else await store.kernelStart();
  }

  /**
   * Select `name` in the group the current outbound mode routes through, then
   * **verify** it against the kernel before claiming success: a `PUT` that
   * answered 204 on a group nothing is routed through must never be reported
   * as "已切换".
   */
  async function pick(name: string): Promise<void> {
    const target = targetGroup;
    if (!target) return;
    // Same coordinator as the 代理 page / drawer: retries a failed readback and
    // ignores late answers from an older click or kernel session.
    const result = await switcher.pick(target, name);
    if (result.status === 'stale') return;
    if (result.status === 'failed') {
      say('切换失败');
      return;
    }
    if (result.map) store.applyProxies(result.map);
    if (result.status === 'confirmed') {
      if (result.matches) {
        say(`已切换到 ${name}`);
      } else {
        // mihomo resolves the selection itself (a url-test group can re-pick,
        // a `now` can name another group): report what actually took effect.
        say(`已请求 ${name}，该组当前为 ${result.actual}`);
      }
    } else {
      say('切换请求已提交，暂时无法确认结果');
    }
    void store.refreshEgress();
    if (!result.map) void store.refreshProxies();
  }

  async function testGroup(): Promise<void> {
    const name = targetGroup;
    if (!name || testingGroup) return;
    const session = store.sessionId;
    testingGroup = true;
    try {
      const map = await api.groupDelay(name, DELAY_URL, DELAY_TIMEOUT_MS);
      // Commit only on the kernel session that was asked: merging into a map
      // from a previous session is what brought stale delays back.
      if (session !== store.sessionId) return;
      groupDelay = {
        session,
        map: { ...(groupDelay.session === session ? groupDelay.map : {}), ...map },
      };
    } catch {
      say('整组测速失败');
    } finally {
      testingGroup = false;
    }
  }

  async function testOne(name: string): Promise<void> {
    if (testingNode === name) return;
    const session = store.sessionId;
    testingNode = name;
    let ms: number;
    try {
      ms = await api.proxyDelay(name, DELAY_URL, DELAY_TIMEOUT_MS);
    } catch {
      ms = -1;
    } finally {
      if (testingNode === name) testingNode = null;
    }
    if (session !== store.sessionId) return; // measured on a previous kernel
    groupDelay = {
      session,
      map: { ...(groupDelay.session === session ? groupDelay.map : {}), [name]: ms },
    };
  }

  /** Per-node delays of the target group, or `{}` when they are stale. */
  let delays: Record<string, number | undefined> = $derived(
    groupDelay.session === store.sessionId ? groupDelay.map : {},
  );

  async function copyAddress(): Promise<void> {
    const port = store.metrics?.mixed_port ?? 7890;
    const address = `http://127.0.0.1:${port}`;
    try {
      await navigator.clipboard.writeText(address);
      copiedAddr = true;
      setTimeout(() => (copiedAddr = false), 1400);
      say(`已复制 ${address}`);
    } catch {
      say('复制失败');
    }
  }

  // ---- visibility --------------------------------------------------------
  // Hiding the ball must stop its collection: an invisible window has no
  // reason to keep the dashboard polling (status, traffic, metrics, proxies,
  // connections) and a 30 s delay probe running.
  //
  // `visible` is the single source of truth. `bootstrap()` is asynchronous, so
  // a window hidden while it is still in flight must not come back to life
  // when it finishes: `startCollection` re-checks `visible` itself.
  let visible = true;

  function startCollection(): void {
    if (!visible || disposed) return;
    store.startPolling();
    if (!delayTimer) {
      delayTimer = setInterval(() => void measure(), DELAY_EVERY_MS);
    }
  }

  function stopCollection(): void {
    store.stopPolling();
    if (delayTimer) {
      clearInterval(delayTimer);
      delayTimer = null;
    }
  }

  onMount(() => {
    store.initTheme();
    void store.bootstrap().then(startCollection);
    // The Rust side tells the window when it is hidden / shown again (tray,
    // settings, title-bar button, the panel's own ✕).
    const unlisten = listen<boolean>('aether://floating-visibility', (event) => {
      visible = event.payload;
      if (visible) {
        // Re-read everything for the window that is being shown again.
        void store.bootstrap().then(startCollection);
      } else {
        stopCollection();
      }
    });
    // The backend resizes the window itself when the ball loses focus; this
    // keeps `expanded` (and therefore the rendered DOM) in step with it.
    const unlistenExpanded = listen<boolean>('aether://floating-expanded', (event) => {
      const next = !!event.payload;
      if (expanded === next) return;
      expanded = next;
      if (next) {
        void store.refreshProxies();
        void store.refreshConnections();
      }
    });
    return () => {
      disposed = true;
      visible = false;
      stopCollection();
      if (noteTimer) clearTimeout(noteTimer);
      store.disposeTheme();
      void unlisten.then((off) => off());
      void unlistenExpanded.then((off) => off());
    };
  });
</script>
{#if !expanded}
  <!-- Collapsed translucent liquid crystal orb: drag anywhere, click (travel < 4 px) to open. -->
  <div class="ball-wrap">
    <button
      type="button"
      class="ball {ringCls}"
      class:dragging
      style={`--level:${liquidLevel}%`}
      aria-label={ballTitle}
      title={ballTitle}
      onpointerdown={onPointerDown}
      onpointermove={onPointerMove}
      onpointerup={onPointerUp}
      onpointercancel={onPointerCancel}
      onclick={() => toggleExpanded(true)}
    >
      <!-- Dual counter-scrolling translucent liquid waves clipped inside the glass orb -->
      <span class="orb-liquid" aria-hidden="true">
        <span class="wave-layer back">
          <svg class="wave-svg back" viewBox="0 0 120 12" preserveAspectRatio="none">
            <path d="M0 6 Q15 1 30 6 T60 6 T90 6 T120 6 V12 H0 Z" />
          </svg>
        </span>
        <span class="wave-layer front">
          <svg class="wave-svg front" viewBox="0 0 120 12" preserveAspectRatio="none">
            <path d="M0 6 Q15 10.5 30 6 T60 6 T90 6 T120 6 V12 H0 Z" />
          </svg>
        </span>
        <span class="bubble b1"></span>
        <span class="bubble b2"></span>
        <span class="bubble b3"></span>
      </span>

      <span class="orb-glint" aria-hidden="true"></span>

      <span class="ball-top">
        {#if kernelRunning && shownDelay !== null}
          <span class="ball-delay num">
            {#if shownDelay < 0}超时{:else}{shownDelay}<small>ms</small>{/if}
          </span>
        {:else}
          <span class="ball-dot {kernelRunning ? ringCls : 'idle'}"></span>
        {/if}
      </span>
      <span class="ball-rate num">
        <Icon name="download" size={9} />
        <span>{formatCompactRate(latest?.down ?? 0)}</span>
      </span>
    </button>
  </div>
{:else}
  <!-- The panel is a drag surface: pointer handlers on a box that carries
       role="dialog" (the keyboard path is the buttons inside it). -->
  <div
    class="panel"
    role="dialog"
    aria-label="Aether Clash 悬浮球"
    tabindex="-1"
    onpointerdown={onPointerDown}
    onpointermove={onPointerMove}
    onpointerup={onPointerUp}
    onpointercancel={onPointerCancel}
  >
    <header class="head">
      <span class="dot {stateCls}" class:pulse={stateCls === 'ok'}></span>
      <strong class="title">
        {status ? (kernelStateLabel[status.kernel_state] ?? status.kernel_state) : '未连接'}
      </strong>
      <span class="badge soft-accent num">{status ? modeLabel(status.mode) : '—'}</span>
      <span class="spacer"></span>
      <button type="button" class="round-btn sm head-act" title="打开主窗口" aria-label="打开主窗口" onclick={() => void api.floatingShowMain()}>
        <Icon name="maximize" size={13} />
      </button>
      <button type="button" class="round-btn sm head-act" title="收起为悬浮球" aria-label="收起为悬浮球" onclick={() => toggleExpanded(false)}>
        <Icon name="close" size={14} />
      </button>
    </header>

    <div class="stats">
      <div class="stat down-card">
        <span class="muted small stat-label"><Icon name="download" size={10} />下载</span>
        <strong class="num down">{formatRate(latest?.down ?? 0)}</strong>
      </div>
      <div class="stat up-card">
        <span class="muted small stat-label"><Icon name="upload" size={10} />上传</span>
        <strong class="num up">{formatRate(latest?.up ?? 0)}</strong>
      </div>
      <div class="stat delay-card">
        <span class="muted small stat-label"><Icon name="zap" size={10} />延迟</span>
        <strong class="num {delayCls(shownDelay)}">{delayText(shownDelay)}</strong>
      </div>
    </div>

    <div class="current-node">
      <span class="muted small node-k">当前节点</span>
      <span class="node-v ellipsis" title={outbound.node ?? ''}>
        {#if outbound.node}
          {@const nc = detectCountryCode(outbound.node)}
          {#if nc}<Flag code={nc} size={14} shape="rect" />{/if}
          <span class="ellipsis">{stripFlagEmoji(outbound.node)}</span>
        {:else}
          —
        {/if}
      </span>
      <button
        type="button"
        class="round-btn sm"
        title="重新测速"
        aria-label="重新测速"
        disabled={delayTesting || !kernelRunning || !probeTarget}
        onclick={() => void measure()}
      >
        <Icon name="refresh" size={13} class={delayTesting ? 'spin' : ''} />
      </button>
    </div>

    <div class="seg" role="group" aria-label="代理接入">
      {#each PROXY_MODES as m (m.id)}
        <button
          type="button"
          class={status?.mode === m.id ? 'active' : ''}
          disabled={!!store.busy || store.backendSwitching}
          onclick={() => void switchProxyMode(m.id)}
        >
          {m.label}
        </button>
      {/each}
    </div>

    <div class="seg" role="group" aria-label="出站模式">
      {#each RULE_MODES as m (m)}
        <button
          type="button"
          class={store.ruleMode === m ? 'active' : ''}
          disabled={!kernelRunning || !!store.busy}
          onclick={() => void store.setRuleMode(m)}
        >
          {ruleModeLabel(m)}
        </button>
      {/each}
    </div>

    <div class="action-pair" role="group" aria-label="内核">
      <button
        type="button"
        class="act-pill"
        class:running={kernelRunning}
        disabled={!!store.busy || store.backendSwitching}
        onclick={() => void toggleKernel()}
      >
        <Icon name="power" size={12} />{kernelRunning ? '停止内核' : '启动内核'}
      </button>
      <button type="button" class="act-pill" disabled={!kernelRunning} onclick={() => void copyAddress()}>
        <Icon name={copiedAddr ? 'check' : 'copy'} size={12} class={copiedAddr ? 'pop-once' : ''} />{copiedAddr ? '已复制' : '复制地址'}
      </button>
    </div>

    <div class="picker">
      <div class="picker-head">
        {#if groups.length}
          <div class="chips-wrap">
            {#if chipNav.left}
              <button
                type="button"
                class="chip-nav"
                title="向左查看更多策略组"
                aria-label="向左查看更多策略组"
                onclick={() => scrollChips(-1)}
              >
                <Icon name="chevron-left" size={11} />
              </button>
            {/if}
            <div
              class="group-chips no-scrollbar"
              class:fade-left={chipNav.left}
              class:fade-right={chipNav.right}
              role="group"
              aria-label="选择策略组"
              bind:this={chipRowEl}
              onscroll={updateChipNav}
            >
              {#each groups as g (g.name)}
                <button
                  type="button"
                  class="chip {targetGroup === g.name ? 'active' : ''}"
                  aria-pressed={targetGroup === g.name}
                  title={`${g.name} · 当前 ${g.now}`}
                  onclick={() => (picked = { mode: store.ruleMode, group: g.name })}
                >
                  {g.name}
                </button>
              {/each}
            </div>
            {#if chipNav.right}
              <button
                type="button"
                class="chip-nav"
                title="向右查看更多策略组"
                aria-label="向右查看更多策略组"
                onclick={() => scrollChips(1)}
              >
                <Icon name="chevron-right" size={11} />
              </button>
            {/if}
          </div>
        {:else}
          <span class="muted small">策略组</span>
          <span class="spacer"></span>
        {/if}
        <button
          type="button"
          class="round-btn sm"
          title="整组测速"
          aria-label="整组测速"
          disabled={!targetGroup || testingGroup || !kernelRunning}
          onclick={() => void testGroup()}
        >
          <Icon name="zap" size={13} class={testingGroup ? 'spin' : ''} />
        </button>
      </div>

      {#if targetGroup}
        <div class="nodes scroll">
          <!-- Keyed by position + name: a group can legitimately list the same
               member twice, and a duplicate key would break the block. -->
          {#each members as m, i (`${i}:${m.name}`)}
            {@const current = store.proxies[targetGroup]?.now === m.name}
            {@const ms = delays[m.name]}
            <div class="node-row" class:current>
              <button
                type="button"
                class="node-pick"
                class:current
                onclick={() => void pick(m.name)}
                title={m.name}
              >
                {#if !m.special && !m.group}
                  {@const fc = detectCountryCode(m.name)}
                  {#if fc}<Flag code={fc} size={13} shape="rect" />{/if}
                {/if}
                <span class="ellipsis">{!m.special && !m.group ? stripFlagEmoji(m.name) : m.name}</span>
                {#if current}<Icon name="check" size={12} class="pop-once" />{/if}
              </button>
              {#if !m.special && !m.group}
                <button
                  type="button"
                  class="delay-pill num {delayCls(ms)}"
                  title={ms === undefined ? '测速' : '点击重新测速'}
                  aria-label="测速 {m.name}"
                  disabled={testingNode === m.name}
                  onclick={() => void testOne(m.name)}
                >
                  {#if testingNode === m.name}
                    <Icon name="refresh" size={10} class="spin" />
                  {:else if ms === undefined}
                    <Icon name="zap" size={11} />
                  {:else}
                    {ms < 0 ? '超时' : `${ms}ms`}
                  {/if}
                </button>
              {:else}
                <span class="muted small kind-lbl">{m.group ? '策略组' : m.type}</span>
              {/if}
            </div>
          {:else}
            <p class="hint" style="margin:0">该策略组没有成员。</p>
          {/each}
        </div>
      {:else}
        <p class="hint" style="margin:0">
          {kernelRunning
            ? store.ruleMode === 'direct'
              ? '直连模式不经过策略组。'
              : '当前出站模式没有可用的策略组。'
            : '内核未运行。'}
        </p>
      {/if}
    </div>

    <footer class="foot">
      <span class="muted small num">
        近 60 秒 {formatBytes(store.totalUp + store.totalDown)} · 连接 {store.connections.length}
      </span>
    </footer>

    {#if note || store.toast}
      <div
        class="float-note"
        role="status"
        in:fly={{ y: 8, duration: 190, easing: cubicOut }}
        out:fade={{ duration: 140 }}
      >
        <span class="ellipsis">{note ?? store.toast?.text}</span>
      </div>
    {/if}
  </div>
{/if}
<style>
  /* The window itself is transparent (see app.css `html.floating-view`): only
     the sphere / panel paints, so no white rectangle can ever show around it. */

  .ball-wrap {
    width: 100vw;
    height: 100vh;
    display: grid;
    place-items: center;
    background: transparent;
  }

  /* ---- the 60 px translucent liquid crystal orb ------------------------ */
  .ball {
    --orb-light: #34d399;
    --orb-deep: #059669;
    --orb-ink: #f8fafc;
    --level: 46%;
    width: 60px;
    height: 60px;
    padding: 0;
    margin: 0;
    border: 1px solid rgba(255, 255, 255, 0.42);
    border-radius: 50%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 1.5px;
    position: relative;
    overflow: hidden;
    cursor: grab;
    touch-action: none;
    user-select: none;
    color: var(--orb-ink);
    background:
      radial-gradient(circle at 34% 24%, rgba(255, 255, 255, 0.56), rgba(255, 255, 255, 0.08) 42%, transparent 64%),
      radial-gradient(circle at 66% 84%, color-mix(in srgb, var(--orb-light) 32%, transparent), transparent 58%),
      radial-gradient(circle at 50% 50%, rgba(18, 22, 34, 0.52), rgba(10, 12, 20, 0.72));
    box-shadow:
      0 6px 16px rgba(0, 0, 0, 0.32),
      0 0 12px -3px color-mix(in srgb, var(--orb-light) 55%, transparent),
      inset 0 2px 5px rgba(255, 255, 255, 0.55),
      inset 0 -6px 11px color-mix(in srgb, var(--orb-deep) 46%, transparent);
    animation: orb-breathe 3.6s ease-in-out infinite;
    transition: transform 0.2s cubic-bezier(0.34, 1.56, 0.64, 1), box-shadow 0.28s ease;
  }

  @keyframes orb-breathe {
    0%, 100% {
      box-shadow:
        0 6px 16px rgba(0, 0, 0, 0.32),
        0 0 11px -3px color-mix(in srgb, var(--orb-light) 50%, transparent),
        inset 0 2px 5px rgba(255, 255, 255, 0.52),
        inset 0 -6px 11px color-mix(in srgb, var(--orb-deep) 44%, transparent);
    }
    50% {
      box-shadow:
        0 7px 18px rgba(0, 0, 0, 0.34),
        0 0 18px -2px color-mix(in srgb, var(--orb-light) 72%, transparent),
        inset 0 2px 6px rgba(255, 255, 255, 0.68),
        inset 0 -6px 12px color-mix(in srgb, var(--orb-deep) 56%, transparent);
    }
  }

  /* Bottom caustic glow arc inside the crystal sphere */
  .ball::before {
    content: '';
    position: absolute;
    left: 18%;
    right: 18%;
    bottom: 5px;
    height: 11px;
    border-radius: 50%;
    background: radial-gradient(ellipse at center, rgba(255, 255, 255, 0.38), transparent 72%);
    z-index: 2;
    pointer-events: none;
  }

  /* Primary curved glossy dome reflection */
  .ball::after {
    content: '';
    position: absolute;
    left: 10px;
    top: 5px;
    width: 28px;
    height: 14px;
    border-radius: 50%;
    background: linear-gradient(180deg, rgba(255, 255, 255, 0.72), rgba(255, 255, 255, 0.08));
    transform: rotate(-18deg);
    z-index: 3;
    pointer-events: none;
  }

  /* Tiny secondary crystal glint dot */
  .orb-glint {
    position: absolute;
    right: 14px;
    top: 13px;
    width: 4px;
    height: 4px;
    border-radius: 50%;
    background: rgba(255, 255, 255, 0.78);
    box-shadow: 0 0 4px rgba(255, 255, 255, 0.7);
    z-index: 3;
    pointer-events: none;
  }

  /* Liquid container rises and falls smoothly with live download rate */
  .orb-liquid {
    position: absolute;
    inset: 0;
    border-radius: 50%;
    overflow: hidden;
    z-index: 0;
    pointer-events: none;
  }

  .wave-layer {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: var(--level);
    transition: height 0.65s cubic-bezier(0.2, 0.8, 0.2, 1);
  }

  .wave-layer.back {
    background: linear-gradient(
      180deg,
      color-mix(in srgb, var(--orb-light) 36%, transparent),
      color-mix(in srgb, var(--orb-deep) 64%, transparent)
    );
  }

  .wave-layer.front {
    height: calc(var(--level) - 4%);
    background: linear-gradient(
      180deg,
      color-mix(in srgb, var(--orb-light) 58%, transparent),
      color-mix(in srgb, var(--orb-deep) 88%, transparent)
    );
  }

  .wave-svg {
    position: absolute;
    left: 0;
    bottom: calc(100% - 1px);
    width: 200%;
    height: 10px;
    display: block;
  }

  .wave-svg.back path {
    fill: color-mix(in srgb, var(--orb-light) 36%, transparent);
  }

  .wave-svg.front path {
    fill: color-mix(in srgb, var(--orb-light) 58%, transparent);
  }

  .wave-svg.back {
    animation: orb-wave 7.2s linear infinite reverse;
  }

  .wave-svg.front {
    animation: orb-wave 4.6s linear infinite;
  }

  @keyframes orb-wave {
    from { transform: translateX(0); }
    to { transform: translateX(-50%); }
  }

  /* Subtle floating micro-bubbles trapped inside the liquid */
  .bubble {
    position: absolute;
    bottom: 6px;
    border-radius: 50%;
    background: radial-gradient(circle at 35% 35%, rgba(255, 255, 255, 0.85), rgba(255, 255, 255, 0.15));
    animation: orb-bubble 4.2s ease-in infinite;
    opacity: 0;
  }

  .bubble.b1 { left: 16px; width: 4px; height: 4px; animation-duration: 3.8s; animation-delay: 0.2s; }
  .bubble.b2 { left: 32px; width: 3px; height: 3px; animation-duration: 4.8s; animation-delay: 1.5s; }
  .bubble.b3 { left: 43px; width: 3.5px; height: 3.5px; animation-duration: 4.3s; animation-delay: 2.6s; }

  @keyframes orb-bubble {
    0% { transform: translateY(0) scale(0.7); opacity: 0; }
    20% { opacity: 0.55; }
    80% { opacity: 0.35; }
    100% { transform: translateY(-34px) scale(1.1); opacity: 0; }
  }

  .ball:hover:not(:disabled) {
    transform: scale(1.06);
  }

  .ball.dragging,
  .ball:active:not(:disabled) {
    cursor: grabbing;
    transform: scale(0.92);
    animation-play-state: paused;
  }

  /* Crystal tint by live latency / status */
  .ball.ok { --orb-light: #34d399; --orb-deep: #047857; }
  .ball.warn { --orb-light: #fbbf24; --orb-deep: #b45309; }
  .ball.bad { --orb-light: #fb7185; --orb-deep: #be123c; }
  .ball.idle { --orb-light: #93a3c7; --orb-deep: #475569; }

  /* Light theme: airy clear frosted crystal with dark legible ink */
  :global(html[data-theme='light']) .ball {
    --orb-ink: #0f172a;
    border: 1px solid rgba(255, 255, 255, 0.85);
    background:
      radial-gradient(circle at 34% 24%, rgba(255, 255, 255, 0.92), rgba(241, 245, 255, 0.56) 46%, rgba(226, 232, 248, 0.42) 100%);
    box-shadow:
      0 6px 15px rgba(15, 23, 42, 0.18),
      0 0 12px -3px color-mix(in srgb, var(--orb-light) 50%, transparent),
      inset 0 2px 6px rgba(255, 255, 255, 0.95),
      inset 0 -5px 10px color-mix(in srgb, var(--orb-deep) 24%, transparent);
  }

  :global(html[data-theme='light']) .ball-delay,
  :global(html[data-theme='light']) .ball-rate {
    text-shadow: 0 1px 4px rgba(255, 255, 255, 0.92), 0 0 2px rgba(255, 255, 255, 0.85);
  }

  :global(html[data-theme='light']) .ball::after {
    background: linear-gradient(180deg, rgba(255, 255, 255, 0.92), rgba(255, 255, 255, 0.12));
  }

  .ball-top {
    position: relative;
    z-index: 4;
    height: 17px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .ball-delay {
    font-size: 12.5px;
    font-weight: 700;
    line-height: 1;
    letter-spacing: -0.01em;
    white-space: nowrap;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.42);
  }

  .ball-delay small {
    font-size: 7.5px;
    font-weight: 600;
    margin-left: 1px;
    opacity: 0.78;
  }

  .ball-dot {
    --ring: #8b90a2;
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--ring);
    box-shadow: 0 0 0 3px color-mix(in srgb, var(--ring) 28%, transparent);
  }

  .ball-dot.ok { --ring: var(--ok); }
  .ball-dot.warn { --ring: var(--warn); }
  .ball-dot.bad { --ring: var(--bad); }
  .ball-dot.idle { --ring: #8b90a2; }

  .ball-rate {
    position: relative;
    z-index: 4;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 2px;
    font-size: 10px;
    font-weight: 650;
    line-height: 1;
    opacity: 0.94;
    white-space: nowrap;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.38);
  }

  .ball-rate :global(.icon) {
    opacity: 0.78;
    flex: none;
  }
  /* ---- expanded panel (318 × 436 window) ------------------------------- */
  .panel {
    position: relative;
    width: calc(100vw - 8px);
    height: calc(100vh - 8px);
    margin: 4px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px 13px 10px;
    background:
      radial-gradient(120% 70% at 50% -10%, color-mix(in srgb, var(--primary) 12%, transparent), transparent 62%),
      color-mix(in srgb, var(--card) 93%, transparent);
    backdrop-filter: blur(18px) saturate(1.2);
    color: var(--text);
    border: 1px solid color-mix(in srgb, var(--primary-ring) 38%, var(--line-strong));
    border-radius: 20px;
    box-shadow:
      0 18px 40px rgba(0, 0, 0, 0.28),
      inset 0 1px 0 rgba(255, 255, 255, 0.35);
    overflow: hidden;
    user-select: none;
    outline: none;
    transform-origin: center bottom;
    animation: panel-bloom 0.24s var(--ease-spring) backwards;
  }

  @keyframes panel-bloom {
    from {
      opacity: 0;
      transform: scale(0.92) translateY(8px);
    }
    to {
      opacity: 1;
      transform: none;
    }
  }

  .head {
    display: flex;
    align-items: center;
    gap: 7px;
    cursor: grab;
    touch-action: none;
    padding-bottom: 2px;
  }

  .head .title {
    font-size: calc(13px * var(--ui-scale));
    color: var(--text-strong);
    white-space: nowrap;
  }

  .head .badge {
    padding: 1.5px 8px;
    font-size: calc(10px * var(--ui-scale));
  }

  .head-act {
    background: color-mix(in srgb, var(--card-2) 85%, transparent);
  }

  .stats {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 6px;
  }

  .stat {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 7px 9px;
    border-radius: 13px;
    border: 1px solid var(--line);
    background: color-mix(in srgb, var(--card-2) 86%, transparent);
    min-width: 0;
    transition: border-color 0.16s ease, transform 0.16s var(--ease-spring);
  }

  .stat:hover {
    border-color: var(--line-strong);
    transform: translateY(-1px);
  }

  .stat-label {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    font-size: calc(10px * var(--ui-scale));
  }

  .stat strong {
    font-size: calc(12px * var(--ui-scale));
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .stat strong.down {
    color: var(--down, var(--primary));
  }

  .stat strong.up {
    color: var(--up, var(--text-strong));
  }

  .current-node {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px 6px 10px;
    border-radius: 12px;
    background: color-mix(in srgb, var(--card-2) 72%, transparent);
    border: 1px solid var(--line);
    min-width: 0;
  }

  .node-k {
    flex: none;
    font-size: calc(10.5px * var(--ui-scale));
  }

  .node-v {
    flex: 1;
    min-width: 0;
    display: inline-flex;
    align-items: center;
    justify-content: flex-end;
    gap: 5px;
    font-size: calc(12px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .panel .seg > button {
    padding: 5.5px 8px;
    font-size: calc(11px * var(--ui-scale));
  }

  .action-pair {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px;
  }

  .act-pill {
    height: 31px;
    border: 1px solid var(--line);
    border-radius: 999px;
    background: color-mix(in srgb, var(--card-2) 86%, transparent);
    color: var(--text);
    font-size: calc(11.5px * var(--ui-scale));
    font-weight: 600;
  }

  .act-pill:hover:not(:disabled) {
    background: var(--card-hover);
    border-color: var(--line-strong);
  }

  .act-pill.running {
    color: var(--bad);
    background: var(--bad-soft);
    border-color: transparent;
  }

  .picker {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .picker-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .chips-wrap {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 3px;
  }

  .group-chips {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    overflow-x: auto;
    padding: 1px 2px;
    scroll-behavior: smooth;
  }

  .group-chips.fade-left {
    mask-image: linear-gradient(to right, transparent, black 16px, black 100%);
  }

  .group-chips.fade-right {
    mask-image: linear-gradient(to right, black 0, black calc(100% - 16px), transparent);
  }

  .group-chips.fade-left.fade-right {
    mask-image: linear-gradient(to right, transparent, black 16px, black calc(100% - 16px), transparent);
  }

  /* Discoverable ‹ › arrows shown only when the strip actually overflows. */
  .chip-nav {
    flex: none;
    width: 20px;
    height: 20px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: var(--card-2);
    color: var(--muted);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .chip-nav:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .chip {
    flex: none;
    padding: 3.5px 10px;
    border-radius: 999px;
    border: 1px solid transparent;
    background: var(--card-2);
    color: var(--muted);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    white-space: nowrap;
  }

  .chip:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .chip.active,
  .chip.active:hover:not(:disabled) {
    background: var(--primary);
    color: var(--on-primary);
  }

  .nodes {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding-right: 2px;
  }

  .node-row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 2px 6px 2px 4px;
    border-radius: 10px;
    flex: none;
    transition: background 0.14s var(--ease-spring);
  }

  .node-row:hover {
    background: color-mix(in srgb, var(--card-2) 85%, transparent);
  }

  .node-row.current {
    background: var(--primary-soft);
  }

  .node-row.current::before {
    content: '';
    position: absolute;
    left: 0;
    top: 7px;
    bottom: 7px;
    width: 3px;
    border-radius: 999px;
    background: var(--primary);
  }

  .node-pick {
    flex: 1;
    min-width: 0;
    justify-content: flex-start;
    gap: 6px;
    padding: 5px 6px 5px 8px;
    border: none;
    border-radius: 8px;
    background: transparent;
    color: var(--text);
    font-size: calc(11.5px * var(--ui-scale));
    font-weight: 500;
    white-space: nowrap;
    overflow: hidden;
  }

  .node-pick:hover:not(:disabled) {
    background: transparent;
    color: var(--text-strong);
  }

  .node-pick.current {
    color: var(--primary);
    font-weight: 650;
  }

  .delay-pill {
    flex: none;
    height: 21px;
    min-width: 26px;
    padding: 0 6px;
    border: none;
    border-radius: 999px;
    background: transparent;
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 650;
    white-space: nowrap;
  }

  .delay-pill:hover:not(:disabled) {
    background: var(--card-hover);
  }

  .delay-pill.delay-none {
    color: var(--muted);
  }

  .kind-lbl {
    flex: none;
    padding-right: 4px;
    font-size: calc(10px * var(--ui-scale));
  }

  .foot {
    display: flex;
    align-items: center;
    padding-top: 2px;
    min-height: 16px;
  }

  .float-note {
    position: absolute;
    left: 12px;
    right: 12px;
    bottom: 30px;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 6px 12px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--card) 92%, transparent);
    backdrop-filter: blur(12px);
    border: 1px solid var(--primary-ring);
    box-shadow: 0 8px 20px rgba(0, 0, 0, 0.22);
    color: var(--primary);
    font-size: calc(11px * var(--ui-scale));
    font-weight: 600;
    pointer-events: none;
  }
</style>
