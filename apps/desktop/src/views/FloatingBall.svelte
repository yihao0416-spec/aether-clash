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
  import { listen } from '@tauri-apps/api/event';
  import * as api from '../lib/ipc';
  import { DELAY_TIMEOUT_MS, type ProxyEntry, type RuleMode } from '../lib/ipc';
  import { store, kernelStateLabel, modeLabel, ruleModeLabel } from '../lib/store.svelte';
  import { formatBytes, formatRate, formatCompactRate, delayClass } from '../lib/format';
  import { isGroupEntry, resolveOutbound, SPECIAL_TYPES } from '../lib/outbound';
  import { ProxySwitchCoordinator } from '../lib/proxy-switch';
  import Icon from '../lib/Icon.svelte';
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
    try {
      const ms = await api.proxyDelay(target, DELAY_URL, DELAY_TIMEOUT_MS);
      if (seq === delaySeq && !disposed && key === exitKey()) {
        delay = ms;
        measuredKey = key;
      }
    } catch {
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
    const session = store.sessionId;
    let ms: number;
    try {
      ms = await api.proxyDelay(name, DELAY_URL, DELAY_TIMEOUT_MS);
    } catch {
      ms = -1;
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
  <!-- Collapsed sphere: drag anywhere, click (travel < 4 px) to open. -->
  <div class="ball-wrap">
    <button
      type="button"
      class="ball {ringCls}"
      class:dragging
      aria-label={ballTitle}
      title={ballTitle}
      onpointerdown={onPointerDown}
      onpointermove={onPointerMove}
      onpointerup={onPointerUp}
      onpointercancel={onPointerCancel}
      onclick={() => toggleExpanded(true)}
    >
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
      <span class="dot {stateCls}"></span>
      <strong class="title">
        {status ? (kernelStateLabel[status.kernel_state] ?? status.kernel_state) : '未连接'}
      </strong>
      <span class="badge num">{status ? modeLabel(status.mode) : '—'}</span>
      <span class="spacer"></span>
      <button type="button" class="round-btn sm" title="打开主窗口" aria-label="打开主窗口" onclick={() => void api.floatingShowMain()}>
        <Icon name="maximize" size={13} />
      </button>
      <button type="button" class="round-btn sm" title="收起为悬浮球" aria-label="收起为悬浮球" onclick={() => toggleExpanded(false)}>
        <Icon name="minus" size={13} />
      </button>
      <button type="button" class="round-btn sm" title="隐藏悬浮球" aria-label="隐藏悬浮球" onclick={() => void api.floatingToggle(false)}>
        <Icon name="close" size={13} />
      </button>
    </header>

    <div class="stats">
      <div class="stat">
        <span class="muted small">下载</span>
        <strong class="num down">{formatRate(latest?.down ?? 0)}</strong>
      </div>
      <div class="stat">
        <span class="muted small">上传</span>
        <strong class="num">{formatRate(latest?.up ?? 0)}</strong>
      </div>
      <div class="stat">
        <span class="muted small">延迟</span>
        <strong class="num {delayCls(shownDelay)}">{delayText(shownDelay)}</strong>
      </div>
    </div>

    <div class="row">
      <span class="muted small">当前节点</span>
      <span class="spacer"></span>
      <strong class="node ellipsis" title={outbound.node ?? ''}>{outbound.node ?? '—'}</strong>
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

    <div class="seg" role="group" aria-label="内核">
      <button
        type="button"
        disabled={!!store.busy || store.backendSwitching}
        onclick={() => void toggleKernel()}
      >
        <Icon name="power" size={12} />{kernelRunning ? '停止内核' : '启动内核'}
      </button>
      <button type="button" disabled={!kernelRunning} onclick={() => void copyAddress()}>
        <Icon name="copy" size={12} />复制地址
      </button>
    </div>

    <div class="picker">
      <div class="picker-head">
        {#if groups.length}
          <div class="chips-wrap">
            <button
              type="button"
              class="chip-nav"
              title="向左查看更多策略组"
              aria-label="向左查看更多策略组"
              disabled={!chipNav.left}
              onclick={() => scrollChips(-1)}
            >
              <Icon name="chevron-left" size={11} />
            </button>
            <div
              class="group-chips no-scrollbar"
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
            <button
              type="button"
              class="chip-nav"
              title="向右查看更多策略组"
              aria-label="向右查看更多策略组"
              disabled={!chipNav.right}
              onclick={() => scrollChips(1)}
            >
              <Icon name="chevron-right" size={11} />
            </button>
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
                <span class="ellipsis">{m.name}</span>
                {#if current}<Icon name="check" size={12} />{/if}
              </button>
              {#if !m.special && !m.group}
                <span class="num ms {delayCls(ms)}">
                  {ms === undefined ? '—' : ms < 0 ? '超时' : `${ms} ms`}
                </span>
                <button
                  type="button"
                  class="round-btn sm"
                  title="测速"
                  aria-label="测速 {m.name}"
                  onclick={() => void testOne(m.name)}
                >
                  <Icon name="zap" size={11} />
                </button>
              {:else}
                <span class="muted small">{m.group ? '策略组' : m.type}</span>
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
      <span class="spacer"></span>
      {#if note || store.toast}
        <span class="note small" title={note ?? store.toast?.text ?? ''}>
          {note ?? store.toast?.text}
        </span>
      {/if}
    </footer>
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

  /* ---- the 60 px sphere ------------------------------------------------ */
  .ball {
    --ring: var(--ok);
    width: 60px;
    height: 60px;
    padding: 0;
    margin: 0;
    border: none;
    border-radius: 50%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 1px;
    position: relative;
    overflow: hidden;
    cursor: grab;
    touch-action: none;
    user-select: none;
    color: #f2f4ff;
    background:
      radial-gradient(circle at 34% 24%, rgba(255, 255, 255, 0.24), transparent 46%),
      radial-gradient(circle at 72% 82%, rgba(0, 0, 0, 0.34), transparent 62%),
      linear-gradient(150deg, #303549 0%, #1c1f2b 56%, #13151c 100%);
    box-shadow:
      0 6px 14px rgba(0, 0, 0, 0.42),
      0 2px 4px rgba(0, 0, 0, 0.32),
      0 0 10px -2px color-mix(in srgb, var(--ring) 45%, transparent);
    transition: transform 0.16s ease, box-shadow 0.2s ease, filter 0.16s ease;
  }

  /* Status ring (outer layer of the double-layer sphere). */
  .ball::before {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: 50%;
    box-shadow:
      inset 0 0 0 2.5px var(--ring),
      inset 0 0 0 3.5px rgba(0, 0, 0, 0.28);
    opacity: 0.92;
    pointer-events: none;
  }

  /* Specular highlight — makes the disc read as a lit sphere, not a flat circle. */
  .ball::after {
    content: '';
    position: absolute;
    left: 12%;
    top: 8%;
    width: 44%;
    height: 26%;
    border-radius: 50%;
    background: radial-gradient(ellipse at center, rgba(255, 255, 255, 0.38), transparent 72%);
    transform: rotate(-16deg);
    pointer-events: none;
  }

  .ball:hover:not(:disabled) {
    background:
      radial-gradient(circle at 34% 24%, rgba(255, 255, 255, 0.28), transparent 46%),
      radial-gradient(circle at 72% 82%, rgba(0, 0, 0, 0.32), transparent 62%),
      linear-gradient(150deg, #363c53 0%, #202433 56%, #161821 100%);
  }

  .ball.dragging,
  .ball:active:not(:disabled) {
    cursor: grabbing;
    transform: scale(0.96);
  }

  .ball.ok { --ring: var(--ok); }
  .ball.warn { --ring: var(--warn); }
  .ball.bad { --ring: var(--bad); }
  .ball.idle { --ring: #8b90a2; }

  /* Light theme: frosted white sphere with dark ink. */
  :global(html[data-theme='light']) .ball {
    color: #1a2140;
    background:
      radial-gradient(circle at 34% 24%, rgba(255, 255, 255, 0.95), transparent 48%),
      radial-gradient(circle at 72% 84%, rgba(84, 104, 190, 0.18), transparent 64%),
      linear-gradient(150deg, #ffffff 0%, #eef1fb 56%, #dde3f4 100%);
    box-shadow:
      0 6px 14px rgba(23, 32, 68, 0.24),
      0 2px 4px rgba(23, 32, 68, 0.16),
      0 0 10px -2px color-mix(in srgb, var(--ring) 55%, transparent);
  }

  :global(html[data-theme='light']) .ball::before {
    box-shadow:
      inset 0 0 0 2.5px var(--ring),
      inset 0 0 0 3.5px rgba(255, 255, 255, 0.6);
    opacity: 0.9;
  }

  :global(html[data-theme='light']) .ball::after {
    background: radial-gradient(ellipse at center, rgba(255, 255, 255, 0.9), transparent 72%);
  }

  :global(html[data-theme='light']) .ball:hover:not(:disabled) {
    background:
      radial-gradient(circle at 34% 24%, rgba(255, 255, 255, 1), transparent 48%),
      radial-gradient(circle at 72% 84%, rgba(84, 104, 190, 0.16), transparent 64%),
      linear-gradient(150deg, #ffffff 0%, #f1f4fc 56%, #e2e8f6 100%);
  }

  .ball-top {
    position: relative;
    z-index: 1;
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
  }

  .ball-delay small {
    font-size: 7.5px;
    font-weight: 600;
    margin-left: 1px;
    opacity: 0.72;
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
    z-index: 1;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 2px;
    font-size: 10px;
    font-weight: 600;
    line-height: 1;
    opacity: 0.92;
    white-space: nowrap;
  }

  .ball-rate :global(.icon) {
    opacity: 0.7;
    flex: none;
  }
  /* ---- expanded panel (300 × 410 window) ------------------------------- */
  .panel {
    width: calc(100vw - 8px);
    height: calc(100vh - 8px);
    margin: 4px;
    display: flex;
    flex-direction: column;
    gap: 7px;
    padding: 11px 12px;
    background: var(--card);
    color: var(--text);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-card);
    box-shadow: var(--shadow);
    overflow: hidden;
    user-select: none;
    outline: none;
  }

  .head {
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: grab;
    touch-action: none;
  }

  .head .title {
    font-size: calc(12.5px * var(--ui-scale));
    color: var(--text-strong);
    white-space: nowrap;
  }

  .head .badge {
    padding: 1px 7px;
    font-size: calc(10px * var(--ui-scale));
  }

  .stats {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 6px;
  }

  .stat {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: 6px 8px;
    border-radius: var(--radius-inner);
    background: var(--card-2);
    min-width: 0;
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

  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    min-height: 24px;
  }

  .node {
    font-size: calc(12px * var(--ui-scale));
    color: var(--text-strong);
    max-width: 150px;
  }

  .panel .seg > button {
    padding: 5px 8px;
    font-size: calc(11px * var(--ui-scale));
  }

  .picker {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 5px;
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
    gap: 2px;
  }

  .group-chips {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    overflow-x: auto;
    padding: 1px 0;
  }

  /* Always-discoverable ‹ › arrows for the horizontal group strip. */
  .chip-nav {
    flex: none;
    width: 18px;
    height: 18px;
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

  .chip-nav:disabled {
    opacity: 0.3;
  }

  .chip {
    flex: none;
    padding: 3px 9px;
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
    padding-right: 1px;
  }

  .node-row {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 2px 4px;
    border-radius: var(--radius-xs);
    flex: none;
  }

  .node-row.current {
    background: var(--primary-soft);
  }

  .node-pick {
    flex: 1;
    min-width: 0;
    justify-content: flex-start;
    gap: 6px;
    padding: 4px 6px;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: calc(11.5px * var(--ui-scale));
    font-weight: 500;
    white-space: nowrap;
    overflow: hidden;
  }

  .node-pick:hover:not(:disabled) {
    background: var(--card-2);
  }

  .node-pick.current {
    color: var(--primary);
    font-weight: 600;
  }

  .ms {
    font-size: calc(10.5px * var(--ui-scale));
    white-space: nowrap;
  }

  .foot {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px 6px;
    min-height: 16px;
  }

  .note {
    color: var(--primary);
    flex: 1 1 100%;
    line-height: 1.3;
    text-align: right;
    overflow-wrap: anywhere;
  }
</style>
