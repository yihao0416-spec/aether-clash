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
  import { DELAY_TIMEOUT_MS, type FloatingStyle, type ProxyEntry, type RuleMode } from '../lib/ipc';
  import { store, modeLabel, ruleModeLabel } from '../lib/store.svelte';
  import { isKernelTransitioning, isProxyEngaged, kernelStatusText, proxySwitchActive } from '../lib/profile-lifecycle';
  import { formatBytes, formatRate, formatCompactRate, delayClass } from '../lib/format';
  import {
    GLOBAL_GROUP,
    isGroupEntry,
    orderedProxyGroups,
    resolveOutbound,
    acceptBallProbe,
    selectedProxyMember,
    sortProxyMembers,
    SPECIAL_TYPES,
    type NodeSortMode,
  } from '../lib/outbound';
  import { ProxySwitchCoordinator } from '../lib/proxy-switch';
  import Icon from '../lib/Icon.svelte';
  import Flag from '../lib/Flag.svelte';
  import FloatingCatWidget from '../lib/FloatingCatWidget.svelte';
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
  const PANEL_DEFAULT = { w: 400, h: 560 };
  const PANEL_MIN = { w: 320, h: 420 };
  const PANEL_MAX = { w: 720, h: 860 };
  const SIZE_PRESETS = [
    { id: 'compact', label: '紧凑', w: 340, h: 460 },
    { id: 'standard', label: '标准', w: 400, h: 560 },
    { id: 'wide', label: '宽大', w: 480, h: 640 },
    { id: 'xl', label: '超大', w: 560, h: 700 },
  ] as const;

  let expanded = $state(false);
  let editingSize = $state(false);
  let liveFloatingStyle = $state<FloatingStyle | null>(null);
  let floatingStyle = $derived<FloatingStyle>(
    liveFloatingStyle ?? store.prefs?.floating_style ?? 'orb',
  );
  let panelW = $state(PANEL_DEFAULT.w);
  let panelH = $state(PANEL_DEFAULT.h);
  let resizingKind = $state<'corner' | 'right' | 'bottom' | null>(null);
  let delayTesting = $state(false);
  let testingNode = $state<string | null>(null);
  let copiedAddr = $state(false);
  let nodeQuery = $state('');

  const SORT_CYCLE: NodeSortMode[] = ['default', 'delay', 'region'];
  const SORT_SHORT_LABEL: Record<NodeSortMode, string> = {
    default: '默认',
    delay: '延迟',
    region: '地区',
  };
  const SORT_FULL_LABEL: Record<NodeSortMode, string> = {
    default: '默认排序',
    delay: '延迟优先',
    region: '地区 A-Z',
  };
  let sortMode = $derived(store.nodeSortMode);
  let delays = $derived(store.proxyDelays);

  function cycleSortMode(): void {
    const idx = SORT_CYCLE.indexOf(sortMode);
    const next = SORT_CYCLE[(idx + 1) % SORT_CYCLE.length];
    store.setNodeSortMode(next);
    say(`节点排序：${SORT_FULL_LABEL[next]}`);
    if (next === 'delay' && kernelRunning && targetGroup) {
      store.ensureGroupDelaysForSort(targetGroup);
    }
  }

  const INFO_PSEUDO_RE =
    /(剩余|流量|到期|过期|套餐|官网|网址|更新|重置|traffic|expire|reset|notice)/i;
  function isInfoPseudoNode(name: string): boolean {
    return INFO_PSEUDO_RE.test(name);
  }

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

  /** Guards every delayed answer: only the newest probe may commit. */
  let delaySeq = 0;
  /** Exit key of the probe in flight / last started (plain: no rendering). */
  let probeKey = '';
  let disposed = false;

  let isCompactPanel = $derived(panelW <= 355);
  let isWideModes = $derived(panelW >= 480);
  let isTwoColNodes = $derived(panelW >= 540);
  let isDefaultSize = $derived(panelW === PANEL_DEFAULT.w && panelH === PANEL_DEFAULT.h);

  // Keep panelW / panelH synced with persisted preferences when not dragging.
  $effect(() => {
    const saved = store.prefs?.floating_size;
    if (!saved || resizingKind) return;
    const clamped = clampPanelSize(saved[0], saved[1]);
    panelW = clamped.w;
    panelH = clamped.h;
  });

  function clampPanelSize(w: number, h: number): { w: number; h: number } {
    return {
      w: Math.max(PANEL_MIN.w, Math.min(PANEL_MAX.w, Math.round(w))),
      h: Math.max(PANEL_MIN.h, Math.min(PANEL_MAX.h, Math.round(h))),
    };
  }

  let resizeInFlight = false;
  let resizeQueued: { w: number; h: number; persist: boolean } | null = null;

  async function applyPanelSize(w: number, h: number, persist: boolean): Promise<void> {
    const next = clampPanelSize(w, h);
    panelW = next.w;
    panelH = next.h;
    if (resizeInFlight) {
      resizeQueued = {
        w: next.w,
        h: next.h,
        persist: persist || (resizeQueued?.persist ?? false),
      };
      return;
    }
    resizeInFlight = true;
    let cur: { w: number; h: number; persist: boolean } | null = {
      w: next.w,
      h: next.h,
      persist,
    };
    let didPersist = false;
    try {
      while (cur) {
        const req = cur;
        resizeQueued = null;
        try {
          const [cw, ch] = await api.floatingSetSize(req.w, req.h, req.persist);
          if (!resizeQueued) {
            panelW = cw;
            panelH = ch;
          }
          if (req.persist) didPersist = true;
        } catch {
          /* ignore transient resize error */
        }
        cur = resizeQueued;
      }
      if (didPersist) {
        void store.refreshPrefs();
      }
    } finally {
      resizeInFlight = false;
    }
  }

  function applyPreset(w: number, h: number): void {
    void applyPanelSize(w, h, true);
    say(`已设为 ${w} × ${h}`);
  }

  function resetPanelSize(): void {
    applyPreset(PANEL_DEFAULT.w, PANEL_DEFAULT.h);
  }

  interface ResizePress {
    id: number;
    kind: 'corner' | 'right' | 'bottom';
    startX: number;
    startY: number;
    startW: number;
    startH: number;
  }
  let resizePress: ResizePress | null = null;

  function startPanelResize(e: PointerEvent, kind: 'corner' | 'right' | 'bottom'): void {
    if (e.button !== 0 || resizePress) return;
    e.stopPropagation();
    e.preventDefault();
    const el = e.currentTarget as HTMLElement;
    try {
      el.setPointerCapture(e.pointerId);
    } catch {
      /* synthetic pointer fallback */
    }
    resizePress = {
      id: e.pointerId,
      kind,
      startX: e.screenX,
      startY: e.screenY,
      startW: panelW,
      startH: panelH,
    };
    resizingKind = kind;
  }

  function movePanelResize(e: PointerEvent): void {
    const r = resizePress;
    if (!r || e.pointerId !== r.id) return;
    const dx = r.kind === 'bottom' ? 0 : e.screenX - r.startX;
    const dy = r.kind === 'right' ? 0 : e.screenY - r.startY;
    void applyPanelSize(r.startW + dx, r.startH + dy, false);
  }

  function endPanelResize(e: PointerEvent): void {
    const r = resizePress;
    if (!r || e.pointerId !== r.id) return;
    const dx = r.kind === 'bottom' ? 0 : e.screenX - r.startX;
    const dy = r.kind === 'right' ? 0 : e.screenY - r.startY;
    resizePress = null;
    resizingKind = null;
    void applyPanelSize(r.startW + dx, r.startH + dy, true);
  }

  function cancelPanelResize(): void {
    if (!resizePress) return;
    resizePress = null;
    resizingKind = null;
  }

  let status = $derived(store.status);
  let kernelRunning = $derived(store.kernelIsRunning());
  let kernelBusy = $derived(isKernelTransitioning(status));
  let stateCls = $derived(
    isProxyEngaged(status)
      ? 'ok'
      : status?.kernel_state === 'failed'
        ? 'bad'
        : kernelRunning || kernelBusy
          ? 'warn'
          : 'idle',
  );
  let latest = $derived(store.traffic.length ? store.traffic[store.traffic.length - 1] : null);
  let outbound = $derived(resolveOutbound(store.proxies, store.ruleMode));
  let probeTarget = $derived(outbound.probe);

  /** Every proxy group ordered identically to the main window (`GLOBAL` first). */
  let groups = $derived(
    orderedProxyGroups(store.proxies).map(({ name, entry }) => ({
      name,
      now: entry.now ?? '—',
    })),
  );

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

  let testingGroup = $derived(!!targetGroup && !!store.testingProxyGroups[targetGroup]);

  /**
   * Members of the target group:
   * - hide sub-groups inside `GLOBAL` (consistent with 代理 page);
   * - filter by inline search query;
   * - follow the shared `store.nodeSortMode` (`default` / `delay` / `region`)
   *   and `store.proxyDelays` synced with the main window;
   * - keep real proxy nodes above groups/`DIRECT`/quota pseudo-nodes.
   */
  let members = $derived.by(() => {
    if (!targetGroup) return [];
    const entry = store.proxies[targetGroup];
    const q = nodeQuery.trim().toLowerCase();
    const raw = entry?.all ?? [];
    const filtered = raw.filter((name) => {
      if (targetGroup === GLOBAL_GROUP && isGroupEntry(store.proxies[name])) return false;
      if (q && !name.toLowerCase().includes(q)) return false;
      return true;
    });
    const selected =
      kernelRunning && (targetGroup !== GLOBAL_GROUP || store.ruleMode === 'global')
        ? selectedProxyMember(store.proxies, targetGroup)
        : null;

    const toMeta = (name: string, index: number) => {
      const node = store.proxies[name];
      const special = !!node?.type && SPECIAL_TYPES.has(node.type);
      const group = isGroupEntry(node);
      const info = !special && !group && isInfoPseudoNode(name);
      const tier = info ? 3 : special ? 2 : group ? 1 : 0;
      return { name, type: node?.type ?? '', special, group, info, tier, delay: delays[name], index };
    };

    const metaList = filtered.map(toMeta);
    const metaByName = new Map(metaList.map((m) => [m.name, m]));
    const realNames = metaList.filter((m) => m.tier === 0).map((m) => m.name);
    const otherItems = metaList
      .filter((m) => m.tier > 0)
      .sort((a, b) => {
        const aSel = a.name === selected ? 0 : 1;
        const bSel = b.name === selected ? 0 : 1;
        if (aSel !== bSel) return aSel - bSel;
        if (a.tier !== b.tier) return a.tier - b.tier;
        return a.index - b.index;
      });

    const sortedReal = sortProxyMembers(realNames, sortMode, delays, selected)
      .map((name) => metaByName.get(name))
      .filter((m): m is NonNullable<typeof m> => !!m);

    if (selected && otherItems.length && otherItems[0].name === selected) {
      return [otherItems[0], ...sortedReal, ...otherItems.slice(1)];
    }
    return [...sortedReal, ...otherItems];
  });

  // Auto-measure when opened in delay-sort mode (mirrors ProxyDrawer).
  $effect(() => {
    const open = expanded;
    const up = kernelRunning;
    const mode = sortMode;
    const groupName = targetGroup;
    if (!open || !up || mode !== 'delay' || !groupName) return;
    untrack(() => store.ensureGroupDelaysForSort(groupName));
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
      store.profiles.find((profile) => profile.meta.active)?.meta.id ?? '',
      outbound.entry ?? '',
      outbound.node ?? '',
      kernelRunning,
    ].join('|');
  }

  /** Measure the delay of the node traffic currently leaves through. */
  async function measure(manual = false): Promise<void> {
    const target = probeTarget;
    if (!kernelRunning || !target || !visible) return;
    const key = exitKey();
    const seq = ++delaySeq;
    store.syncSharedProxyState();
    const started = Date.now();
    delayTesting = true;
    try {
      const [ms] = await Promise.all([
        api.proxyDelay(target, DELAY_URL, DELAY_TIMEOUT_MS).catch(() => -1),
        manual ? new Promise((resolve) => setTimeout(resolve, 560)) : Promise.resolve(),
      ]);
      if (seq !== delaySeq || disposed || !visible || key !== exitKey()) return;
      store.syncSharedProxyState();
      if (acceptBallProbe(ms, started, store.proxyDelays[target], store.delayMeasuredAt(target), manual)) {
        store.setProxyDelay(target, ms);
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

  let shownDelay = $derived(kernelRunning && probeTarget ? delays[probeTarget] ?? null : null);

  /** Outer ring colour: green / amber / coral by latency, grey when stopped. */
  let ringCls = $derived.by<'ok' | 'warn' | 'bad' | 'idle'>(() => {
    if (!kernelRunning) return 'idle';
    if (shownDelay !== null) {
      if (shownDelay < 0) return 'bad';
      if (shownDelay < 150) return 'ok';
      if (shownDelay < 400) return 'warn';
      return 'bad';
    }
    return delayTesting ? 'warn' : 'ok';
  });

  /** Liquid fill level inside the crystal ball (scales softly with live total speed). */
  let liquidLevel = $derived.by(() => {
    if (!kernelRunning) return 38;
    const rate = (latest?.down ?? 0) + (latest?.up ?? 0);
    if (rate <= 0) return 46;
    return Math.min(72, Math.round(46 + Math.log10(rate + 1) * 4.2));
  });

  /** Full read-out for the sphere's tooltip / screen-reader label. */
  let ballTitle = $derived.by(() => {
    const state = kernelStatusText(status);
    const d =
      shownDelay === null
        ? delayTesting
          ? '测速中'
          : '未测速'
        : shownDelay < 0
          ? '超时'
          : `${shownDelay} ms`;
    return `${state} · 延迟 ${d} · 下载 ${formatRate(latest?.down ?? 0)} · 上传 ${formatRate(latest?.up ?? 0)} · 点击展开`;
  });

  async function setExpanded(next: boolean): Promise<void> {
    if (expanded === next) return;
    onPointerCancel();
    resizeQueued = null;
    expanded = next;
    store.setPollSurface(next ? 'floating-expanded' : 'floating-collapsed');
    if (!next) {
      nodeQuery = '';
      editingSize = false;
      resizingKind = null;
      resizePress = null;
    } else if (store.prefs?.floating_size) {
      const clamped = clampPanelSize(store.prefs.floating_size[0], store.prefs.floating_size[1]);
      panelW = clamped.w;
      panelH = clamped.h;
    }
    try {
      await api.floatingSetExpanded(next);
    } catch {
      // The window could not be resized: keep the panel visible anyway.
    }
    if (next) {
      store.syncSharedProxyState();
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
    const control = target?.closest('button, input, select, a, .scroll, .size-editor, .resize-zone');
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
    if (expanded || !p.origin) return;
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
    await store.setMode(mode, mode === 'direct' || !proxySwitchActive(store.status, mode));
  }

  async function toggleKernel(): Promise<void> {
    if (!!store.busy || store.backendSwitching || kernelBusy) return;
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
    if (!kernelRunning) {
      say('内核未运行，请先启动内核');
      return;
    }
    const target = targetGroup;
    if (!target) return;
    const result = await store.pickAndRouteProxy(target, name, switcher);
    if (result.status === 'stale') return;
    if (result.status === 'failed') {
      say('切换失败');
      return;
    }
    if (result.status === 'confirmed') {
      if (result.matches) {
        say(result.message ?? `已切换到 ${stripFlagEmoji(name)}`);
      } else {
        say(`已请求 ${name}，该组当前为 ${result.actual}`);
      }
    } else {
      say(result.message ?? '切换请求已提交，暂时无法确认结果');
    }
  }

  async function testGroup(): Promise<void> {
    const name = targetGroup;
    if (!name || testingGroup) return;
    const map = await store.testProxyGroup(name, { silent: true });
    if (!map) say('整组测速失败');
  }

  async function testOne(name: string): Promise<void> {
    if (testingNode === name) return;
    testingNode = name;
    try {
      await store.testNodeDelays([name]);
    } finally {
      if (testingNode === name) testingNode = null;
    }
  }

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
    store.setPollSurface('floating-collapsed');
    void store.bootstrap().then(() => {
      store.syncSharedProxyState();
      startCollection();
    });
    // The Rust side tells the window when it is hidden / shown again (tray,
    // settings, title-bar button, the panel's own ✕).
    const unlisten = listen<boolean>('aether://floating-visibility', (event) => {
      visible = event.payload;
      if (visible) {
        store.setPollSurface(expanded ? 'floating-expanded' : 'floating-collapsed');
        // Re-read everything for the window that is being shown again.
        void store.bootstrap().then(() => {
          store.syncSharedProxyState();
          startCollection();
        });
      } else {
        stopCollection();
      }
    });
    // The backend resizes the window itself when the ball loses focus; this
    // keeps `expanded` (and therefore the rendered DOM) in step with it.
    const unlistenExpanded = listen<boolean>('aether://floating-expanded', (event) => {
      const next = !!event.payload;
      if (expanded === next) return;
      onPointerCancel();
      resizeQueued = null;
      expanded = next;
      store.setPollSurface(next ? 'floating-expanded' : 'floating-collapsed');
      if (!next) {
        nodeQuery = '';
        editingSize = false;
        resizingKind = null;
        resizePress = null;
      }
      if (next) {
        store.syncSharedProxyState();
        if (store.prefs?.floating_size) {
          const clamped = clampPanelSize(store.prefs.floating_size[0], store.prefs.floating_size[1]);
          panelW = clamped.w;
          panelH = clamped.h;
        }
        void store.refreshProxies();
        void store.refreshConnections();
      }
    });
    const unlistenTraffic = listen<api.TrafficPoint>('aether://traffic', (e) => {
      if (visible) store.pushLiveTraffic(e.payload);
    });
    const unlistenState = listen('aether://state-changed', () => {
      if (visible) {
        store.syncSharedProxyState();
        void Promise.all([store.refreshPrefs(), store.refreshProfiles(), store.refreshStatus()]);
        if (expanded) void store.refreshConnections();
      }
    });
    const unlistenStyle = listen<FloatingStyle>('aether://floating-style', (event) => {
      liveFloatingStyle = event.payload === 'cat' ? 'cat' : 'orb';
      void store.refreshPrefs();
    });
    return () => {
      disposed = true;
      visible = false;
      stopCollection();
      if (noteTimer) clearTimeout(noteTimer);
      store.disposeTheme();
      void unlisten.then((off) => off());
      void unlistenExpanded.then((off) => off());
      void unlistenTraffic.then((off) => off());
      void unlistenState.then((off) => off());
      void unlistenStyle.then((off) => off());
    };
  });
</script>
{#if !expanded}
  <!-- Collapsed floating widget: circular liquid crystal orb (default) or cat-ear dual-speed monitor. -->
  <div class="ball-wrap">
    {#if floatingStyle === 'cat'}
      <FloatingCatWidget
        {ringCls}
        {kernelRunning}
        {dragging}
        upBytes={latest?.up ?? 0}
        downBytes={latest?.down ?? 0}
        {shownDelay}
        {delayTesting}
        title={ballTitle}
        onpointerdown={onPointerDown}
        onpointermove={onPointerMove}
        onpointerup={onPointerUp}
        onpointercancel={onPointerCancel}
        onclick={() => toggleExpanded(true)}
      />
    {:else}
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
        <span class="ball-rates num">
          <span class="ball-rate down">
            <Icon name="download" size={8} />
            <span>{formatCompactRate(latest?.down ?? 0)}</span>
          </span>
          <span class="ball-rate up">
            <Icon name="upload" size={8} />
            <span>{formatCompactRate(latest?.up ?? 0)}</span>
          </span>
        </span>
      </button>
    {/if}
  </div>
{:else}
  <!-- The panel is a drag surface: pointer handlers on a box that carries
       role="dialog" (the keyboard path is the buttons inside it). -->
  <div
    class="panel"
    class:editing-size={editingSize}
    class:resizing={!!resizingKind}
    class:compact-panel={isCompactPanel}
    class:wide-modes={isWideModes}
    class:two-col-nodes={isTwoColNodes}
    role="dialog"
    aria-label="Aether Clash 悬浮球"
    tabindex="-1"
    onkeydown={(e) => {
      if (e.key === 'Escape' && editingSize) {
        e.stopPropagation();
        editingSize = false;
      }
    }}
    onpointerdown={onPointerDown}
    onpointermove={onPointerMove}
    onpointerup={onPointerUp}
    onpointercancel={onPointerCancel}
  >
    <header class="head">
      <span class="dot {stateCls}" class:pulse={stateCls === 'ok'}></span>
      <strong class="title">
        {kernelStatusText(status)}
      </strong>
      <span class="badge soft-accent num">{status ? (kernelBusy ? kernelStatusText(status) : kernelRunning && status.mode === 'direct' ? '未开代理' : modeLabel(status.mode)) : '—'}</span>
      <span class="spacer"></span>
      <button
        type="button"
        class="head-power"
        class:running={kernelRunning}
        title={kernelRunning ? '停止内核' : kernelBusy ? '内核状态切换中…' : '启动内核'}
        aria-label={kernelRunning ? '停止内核' : '启动内核'}
        disabled={!!store.busy || store.backendSwitching || kernelBusy}
        onclick={() => void toggleKernel()}
      >
        <Icon name="power" size={11} />{kernelRunning ? '停止' : '启动'}
      </button>
      <button
        type="button"
        class="round-btn sm head-act"
        title={copiedAddr ? '已复制代理地址' : '复制代理地址'}
        aria-label="复制代理地址"
        disabled={!kernelRunning}
        onclick={() => void copyAddress()}
      >
        <Icon name={copiedAddr ? 'check' : 'copy'} size={12} class={copiedAddr ? 'pop-once' : ''} />
      </button>
      <button type="button" class="round-btn sm head-act" title="打开主窗口" aria-label="打开主窗口" onclick={() => void api.floatingShowMain()}>
        <Icon name="maximize" size={12} />
      </button>
      <button
        type="button"
        class="round-btn sm head-act"
        class:edit-on={editingSize}
        title={editingSize ? '完成大小调整' : '自定义弹窗大小'}
        aria-label={editingSize ? '完成大小调整' : '自定义弹窗大小'}
        aria-pressed={editingSize}
        onclick={() => (editingSize = !editingSize)}
      >
        <Icon name={editingSize ? 'check' : 'edit'} size={12} />
      </button>
      <button type="button" class="round-btn sm head-act" title="收起为悬浮球" aria-label="收起为悬浮球" onclick={() => toggleExpanded(false)}>
        <Icon name="close" size={13} />
      </button>
    </header>

    {#if editingSize}
      <section
        class="size-editor"
        aria-label="自定义弹窗大小"
        in:fly={{ y: -6, duration: 170, easing: cubicOut }}
        out:fade={{ duration: 120 }}
      >
        <div class="size-preset-row">
          <div class="size-presets" role="group" aria-label="快捷尺寸">
            {#each SIZE_PRESETS as p (p.id)}
              <button
                type="button"
                class="size-pill"
                class:active={panelW === p.w && panelH === p.h}
                onclick={() => applyPreset(p.w, p.h)}
              >
                {p.label}
              </button>
            {/each}
          </div>
          <span class="size-dim num">{panelW} × {panelH}</span>
          <button
            type="button"
            class="round-btn sm size-reset"
            title="恢复默认大小 (400 × 560)"
            aria-label="恢复默认大小"
            disabled={isDefaultSize}
            onclick={resetPanelSize}
          >
            <Icon name="reset" size={11} />
          </button>
        </div>
        <div class="size-sliders">
          <label class="size-slider">
            <span class="size-lbl">宽</span>
            <input
              type="range"
              min={PANEL_MIN.w}
              max={PANEL_MAX.w}
              step="10"
              value={panelW}
              aria-label="弹窗宽度"
              oninput={(e) => void applyPanelSize(Number((e.currentTarget as HTMLInputElement).value), panelH, false)}
              onchange={(e) => void applyPanelSize(Number((e.currentTarget as HTMLInputElement).value), panelH, true)}
            />
            <span class="size-val num">{panelW}</span>
          </label>
          <label class="size-slider">
            <span class="size-lbl">高</span>
            <input
              type="range"
              min={PANEL_MIN.h}
              max={PANEL_MAX.h}
              step="10"
              value={panelH}
              aria-label="弹窗高度"
              oninput={(e) => void applyPanelSize(panelW, Number((e.currentTarget as HTMLInputElement).value), false)}
              onchange={(e) => void applyPanelSize(panelW, Number((e.currentTarget as HTMLInputElement).value), true)}
            />
            <span class="size-val num">{panelH}</span>
          </label>
        </div>
        <p class="size-hint">拖动右下角弧形把手或右边 / 底边也可自由缩放</p>
      </section>
    {/if}

    <section class="hero-card">
      <div class="current-row">
        <span class="current-flag">
          {#if outbound.node}
            {@const nc = detectCountryCode(outbound.node) ?? detectCountryCode(store.egress?.country_code)}
            {#if nc}<Flag code={nc} size={18} shape="rect" />{/if}
          {/if}
        </span>
        <strong class="current-name ellipsis" title={outbound.node ?? ''}>
          {outbound.node ? stripFlagEmoji(outbound.node) : '未连接'}
        </strong>
        <button
          type="button"
          class="latency-pill num {delayCls(shownDelay)}"
          title="点击重新测速"
          aria-label="重新测速当前节点"
          disabled={delayTesting || !kernelRunning || !probeTarget}
          onclick={() => void measure(true)}
        >
          <Icon name="refresh" size={10} class={delayTesting ? 'spin' : ''} />
          <span>{delayText(shownDelay)}</span>
        </button>
      </div>
      <div class="telemetry-strip num">
        <span class="tel down"><Icon name="download" size={10} />{formatRate(latest?.down ?? 0)}</span>
        <span class="tel up"><Icon name="upload" size={10} />{formatRate(latest?.up ?? 0)}</span>
        <span class="tel muted">近60s {formatBytes(store.totalUp + store.totalDown)}</span>
        <span class="tel muted">连接 {store.connections.length}</span>
      </div>
    </section>

    <div class="mode-controls">
      <div class="seg" role="group" aria-label="代理接入">
        {#each PROXY_MODES as m (m.id)}
          <button
            type="button"
            class={m.id === 'direct' ? (proxySwitchActive(status, 'system_proxy') || proxySwitchActive(status, 'tun') ? '' : 'active') : (proxySwitchActive(status, m.id) ? 'active' : '')}
            disabled={!!store.busy || store.backendSwitching || kernelBusy}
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
            disabled={!kernelRunning || !!store.busy || store.backendSwitching || kernelBusy}
            onclick={() => void store.setRuleMode(m)}
          >
            {ruleModeLabel(m)}
          </button>
        {/each}
      </div>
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
          class="picker-sort"
          class:active={sortMode !== 'default'}
          title={`当前：${SORT_FULL_LABEL[sortMode]}（与主窗口同步，点击切换）`}
          aria-label={`节点排序：${SORT_FULL_LABEL[sortMode]}，点击切换`}
          disabled={!targetGroup}
          onclick={cycleSortMode}
        >
          <Icon name="sort" size={11} />
          <span>{SORT_SHORT_LABEL[sortMode]}</span>
        </button>
        <button
          type="button"
          class="round-btn sm picker-act"
          title="整组测速"
          aria-label="整组测速"
          disabled={!targetGroup || testingGroup || !kernelRunning}
          onclick={() => void testGroup()}
        >
          <Icon name="zap" size={13} class={testingGroup ? 'spin' : ''} />
        </button>
      </div>

      {#if targetGroup}
        <div class="node-search">
          <Icon name="search" size={13} />
          <input
            type="text"
            bind:value={nodeQuery}
            placeholder="搜索节点（如 新加坡 / 香港 / 美国）"
            aria-label="搜索节点"
            spellcheck="false"
          />
          {#if nodeQuery}
            <button
              type="button"
              class="search-clear"
              title="清除搜索"
              aria-label="清除搜索"
              onclick={() => (nodeQuery = '')}
            >
              <Icon name="x" size={11} />
            </button>
          {/if}
          <span class="count-badge num">{members.length}</span>
        </div>

        <div class="nodes scroll">
          <!-- Keyed by position + name: a group can legitimately list the same
               member twice, and a duplicate key would break the block. -->
          {#each members as m, i (`${i}:${m.name}`)}
            {@const current = store.proxies[targetGroup]?.now === m.name}
            {@const ms = delays[m.name]}
            <div class="node-row" class:current class:dim={m.info}>
              <button
                type="button"
                class="node-pick"
                class:current
                disabled={!kernelRunning || !!store.busy}
                onclick={() => void pick(m.name)}
                title={m.name}
              >
                {#if !m.special && !m.group && !m.info}
                  {@const fc = detectCountryCode(m.name)}
                  {#if fc}<Flag code={fc} size={15} shape="rect" />{/if}
                {/if}
                <span class="ellipsis">{!m.special && !m.group && !m.info ? stripFlagEmoji(m.name) : m.name}</span>
                {#if current}<Icon name="check" size={13} class="pop-once" />{/if}
              </button>
              {#if !m.special && !m.group && !m.info}
                <button
                  type="button"
                  class="delay-pill num {delayCls(ms)}"
                  title={ms === undefined ? '测速' : '点击重新测速'}
                  aria-label="测速 {m.name}"
                  disabled={testingNode === m.name || !kernelRunning}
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
                <span class="muted small kind-lbl">{m.info ? '信息' : m.group ? '策略组' : m.type}</span>
              {/if}
            </div>
          {:else}
            <p class="hint" style="margin:8px 4px">
              {nodeQuery.trim() ? '未找到匹配的节点。' : '该策略组没有成员。'}
            </p>
          {/each}
        </div>
      {:else}
        <p class="hint" style="margin:8px 4px">
          {kernelRunning
            ? store.ruleMode === 'direct'
              ? '直连模式不经过策略组。'
              : '当前出站模式没有可用的策略组。'
            : '内核未运行。'}
        </p>
      {/if}
    </div>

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

    {#if editingSize}
      <button
        type="button"
        class="resize-zone resize-right"
        class:active={resizingKind === 'right'}
        title="拖动调整弹窗宽度"
        aria-label="拖动调整弹窗宽度"
        onpointerdown={(e) => startPanelResize(e, 'right')}
        onpointermove={movePanelResize}
        onpointerup={endPanelResize}
        onpointercancel={cancelPanelResize}
      ></button>
      <button
        type="button"
        class="resize-zone resize-bottom"
        class:active={resizingKind === 'bottom'}
        title="拖动调整弹窗高度"
        aria-label="拖动调整弹窗高度"
        onpointerdown={(e) => startPanelResize(e, 'bottom')}
        onpointermove={movePanelResize}
        onpointerup={endPanelResize}
        onpointercancel={cancelPanelResize}
      ></button>
      <button
        type="button"
        class="resize-zone resize-corner"
        class:active={resizingKind === 'corner'}
        title="拖动调整弹窗宽高"
        aria-label="拖动调整弹窗宽高"
        onpointerdown={(e) => startPanelResize(e, 'corner')}
        onpointermove={movePanelResize}
        onpointerup={endPanelResize}
        onpointercancel={cancelPanelResize}
      >
        <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true">
          <path d="M13 5.5A7.5 7.5 0 0 1 5.5 13" />
        </svg>
      </button>
      {#if resizingKind}
        <span class="resize-live-badge num" aria-hidden="true">{panelW} × {panelH}</span>
      {/if}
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

  /* ---- the 68 px translucent liquid crystal orb ------------------------ */
  .ball {
    --orb-light: #34d399;
    --orb-deep: #059669;
    --orb-ink: #f8fafc;
    --orb-inset-top: rgba(255, 255, 255, 0.52);
    --orb-inset-top-hi: rgba(255, 255, 255, 0.7);
    --orb-inset-bottom: color-mix(in srgb, var(--orb-deep) 44%, transparent);
    --orb-inset-bottom-hi: color-mix(in srgb, var(--orb-deep) 58%, transparent);
    --level: 46%;
    width: 68px;
    height: 68px;
    padding: 0;
    margin: 0;
    border: 1px solid rgba(255, 255, 255, 0.42);
    border-radius: 50%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 2px;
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
      inset 0 2px 5px var(--orb-inset-top),
      inset 0 -6px 11px var(--orb-inset-bottom);
    animation: orb-breathe 3.6s ease-in-out infinite;
    transition: transform 0.2s cubic-bezier(0.34, 1.56, 0.64, 1), box-shadow 0.28s ease;
  }

  @keyframes orb-breathe {
    0%, 100% {
      box-shadow:
        inset 0 2px 5px var(--orb-inset-top),
        inset 0 -6px 11px var(--orb-inset-bottom);
    }
    50% {
      box-shadow:
        inset 0 2px 6px var(--orb-inset-top-hi),
        inset 0 -6px 12px var(--orb-inset-bottom-hi);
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
    left: 12px;
    top: 5px;
    width: 32px;
    height: 15px;
    border-radius: 50%;
    background: linear-gradient(180deg, rgba(255, 255, 255, 0.72), rgba(255, 255, 255, 0.08));
    transform: rotate(-18deg);
    z-index: 3;
    pointer-events: none;
  }

  /* Tiny secondary crystal glint dot */
  .orb-glint {
    position: absolute;
    right: 15px;
    top: 14px;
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
    --orb-inset-top: rgba(255, 255, 255, 0.95);
    --orb-inset-top-hi: rgba(255, 255, 255, 1);
    --orb-inset-bottom: color-mix(in srgb, var(--orb-deep) 24%, transparent);
    --orb-inset-bottom-hi: color-mix(in srgb, var(--orb-deep) 34%, transparent);
    border: 1px solid rgba(255, 255, 255, 0.85);
    background:
      radial-gradient(circle at 34% 24%, rgba(255, 255, 255, 0.92), rgba(241, 245, 255, 0.56) 46%, rgba(226, 232, 248, 0.42) 100%);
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
    height: 15px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .ball-delay {
    font-size: 12px;
    font-weight: 750;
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

  .ball-rates {
    position: relative;
    z-index: 4;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 1.5px;
  }

  .ball-rate {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 2px;
    font-size: 9.5px;
    font-weight: 650;
    line-height: 1.08;
    opacity: 0.94;
    white-space: nowrap;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.38);
  }

  .ball-rate.up {
    font-size: 9px;
    font-weight: 600;
    opacity: 0.86;
  }

  .ball-rate :global(.icon) {
    opacity: 0.78;
    flex: none;
  }
  /* ---- expanded panel (400 × 560 node-first cockpit) ------------------- */
  .panel {
    position: relative;
    width: 100vw;
    height: 100vh;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 9px;
    padding: 13px 14px 12px;
    background:
      radial-gradient(120% 70% at 50% -10%, color-mix(in srgb, var(--primary) 12%, transparent), transparent 62%),
      color-mix(in srgb, var(--card) 94%, transparent);
    backdrop-filter: blur(18px) saturate(1.2);
    color: var(--text);
    border: 1px solid color-mix(in srgb, var(--primary-ring) 38%, var(--line-strong));
    border-radius: 20px;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.35);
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
    gap: 6px;
    min-width: 0;
    cursor: grab;
    touch-action: none;
  }

  .head .title {
    font-size: calc(13.5px * var(--ui-scale));
    color: var(--text-strong);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    min-width: 0;
  }

  .head .badge {
    padding: 1.5px 8px;
    font-size: calc(10px * var(--ui-scale));
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    min-width: 0;
  }

  .head-power {
    height: 26px;
    padding: 0 10px;
    border: none;
    border-radius: 999px;
    background: var(--primary);
    color: var(--on-primary);
    font-size: calc(11px * var(--ui-scale));
    font-weight: 650;
    gap: 4px;
    white-space: nowrap;
    flex: none;
  }

  .head-power:hover:not(:disabled) {
    filter: brightness(0.95);
    background: var(--primary);
  }

  .head-power.running {
    background: var(--bad-soft);
    color: var(--bad);
  }

  .head-power.running:hover:not(:disabled) {
    background: var(--bad-soft);
    filter: brightness(0.95);
  }

  .head-act {
    width: 26px;
    height: 26px;
    background: color-mix(in srgb, var(--card-2) 85%, transparent);
  }

  .head-act.edit-on,
  .head-act.edit-on:hover:not(:disabled) {
    background: var(--primary);
    color: var(--on-primary);
  }

  .panel.editing-size {
    border-style: dashed;
    border-color: var(--primary-ring);
  }

  .panel.resizing {
    transition: none;
  }

  .panel.compact-panel {
    padding: 10px 10px 10px;
    gap: 7px;
  }

  .panel.compact-panel .head {
    gap: 4px;
  }

  .panel.compact-panel .head .badge {
    display: none;
  }

  .panel.compact-panel .head-power {
    padding: 0 8px;
  }

  .panel.compact-panel .telemetry-strip {
    font-size: calc(10.5px * var(--ui-scale));
    gap: 5px;
  }

  .panel.wide-modes .mode-controls {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px;
  }

  .panel.two-col-nodes .nodes {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    align-content: start;
    gap: 4px 6px;
  }

  .panel.two-col-nodes .node-row {
    min-width: 0;
  }

  /* Inline custom size editor */
  .size-editor {
    display: flex;
    flex-direction: column;
    gap: 7px;
    padding: 8px 10px;
    border-radius: 13px;
    background: color-mix(in srgb, var(--primary) 8%, var(--card-2));
    border: 1px dashed color-mix(in srgb, var(--primary-ring) 65%, transparent);
  }

  .size-preset-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    row-gap: 4px;
    gap: 6px;
    min-width: 0;
  }

  .size-presets {
    display: flex;
    align-items: center;
    gap: 4px;
    flex: 1;
    min-width: 0;
  }

  .size-pill {
    flex: none;
    height: 22px;
    padding: 0 8px;
    border: 1px solid var(--line);
    border-radius: 999px;
    background: var(--card);
    color: var(--muted);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    transition: background 0.14s ease, color 0.14s ease, border-color 0.14s ease;
  }

  .size-pill:hover:not(:disabled) {
    color: var(--text-strong);
    border-color: var(--primary-ring);
  }

  .size-pill.active,
  .size-pill.active:hover:not(:disabled) {
    background: var(--primary);
    border-color: var(--primary);
    color: var(--on-primary);
  }

  .size-dim {
    flex: none;
    padding: 2px 7px;
    border-radius: 999px;
    background: var(--card);
    color: var(--text-strong);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 650;
    white-space: nowrap;
  }

  .size-reset {
    width: 22px;
    height: 22px;
    background: var(--card);
    color: var(--muted);
  }

  .size-sliders {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px 12px;
  }

  .size-slider {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-size: calc(10.5px * var(--ui-scale));
  }

  .size-lbl {
    flex: none;
    color: var(--muted);
    font-weight: 600;
  }

  .size-slider input[type='range'] {
    flex: 1;
    min-width: 0;
    height: 4px;
    padding: 0;
    accent-color: var(--primary);
    cursor: pointer;
  }

  .size-val {
    flex: none;
    width: 26px;
    text-align: right;
    color: var(--text-strong);
    font-weight: 650;
  }

  .size-hint {
    margin: 0;
    font-size: calc(10px * var(--ui-scale));
    color: var(--muted);
    text-align: center;
  }

  /* Direct drag resize grips */
  .resize-zone {
    position: absolute;
    z-index: 6;
    padding: 0;
    border: none;
    background: transparent;
    box-shadow: none;
    touch-action: none;
  }

  .resize-zone:hover:not(:disabled),
  .resize-zone:active:not(:disabled) {
    background: transparent;
    transform: none;
  }

  .resize-right {
    right: 0;
    top: 44px;
    bottom: 28px;
    width: 8px;
    cursor: ew-resize;
  }

  .resize-right::after {
    content: '';
    position: absolute;
    right: 2px;
    top: 50%;
    transform: translateY(-50%);
    width: 3px;
    height: 44px;
    border-radius: 999px;
    background: var(--primary);
    opacity: 0;
    transition: opacity 0.14s ease;
  }

  .resize-right:hover::after,
  .resize-right.active::after {
    opacity: 0.72;
  }

  .resize-bottom {
    left: 24px;
    right: 28px;
    bottom: 0;
    height: 8px;
    cursor: ns-resize;
  }

  .resize-bottom::after {
    content: '';
    position: absolute;
    bottom: 2px;
    left: 50%;
    transform: translateX(-50%);
    height: 3px;
    width: 48px;
    border-radius: 999px;
    background: var(--primary);
    opacity: 0;
    transition: opacity 0.14s ease;
  }

  .resize-bottom:hover::after,
  .resize-bottom.active::after {
    opacity: 0.72;
  }

  .resize-corner {
    right: 2px;
    bottom: 2px;
    width: 26px;
    height: 26px;
    border-radius: 0 0 18px 0;
    display: inline-flex;
    align-items: flex-end;
    justify-content: flex-end;
    padding: 0 5px 5px 0;
    color: color-mix(in srgb, var(--primary) 82%, var(--muted));
    cursor: nwse-resize;
    transition: color 0.14s ease, transform 0.14s ease;
  }

  .resize-corner:hover,
  .resize-corner.active,
  .resize-corner:active:not(:disabled) {
    color: var(--primary);
    transform: scale(1.1);
  }

  .resize-live-badge {
    position: absolute;
    right: 28px;
    bottom: 18px;
    z-index: 7;
    padding: 3px 9px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--primary) 92%, transparent);
    color: var(--on-primary);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 700;
    box-shadow: 0 6px 16px rgba(0, 0, 0, 0.24);
    pointer-events: none;
  }

  :global(html[data-motion='reduced']) .size-pill,
  :global(html[data-motion='reduced']) .resize-right::after,
  :global(html[data-motion='reduced']) .resize-bottom::after,
  :global(html[data-motion='reduced']) .resize-corner {
    transition: none;
  }

  /* Unified current-node & compact telemetry card */
  .hero-card {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px 9px;
    border-radius: 14px;
    border: 1px solid var(--line);
    background: color-mix(in srgb, var(--card-2) 76%, transparent);
  }

  .current-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .current-flag {
    flex: none;
    display: inline-flex;
    align-items: center;
  }

  .current-name {
    flex: 1;
    min-width: 0;
    font-size: calc(14px * var(--ui-scale));
    font-weight: 700;
    color: var(--text-strong);
    line-height: 1.25;
  }

  .latency-pill {
    flex: none;
    height: 24px;
    padding: 0 9px;
    gap: 4px;
    border: 1px solid var(--line);
    border-radius: 999px;
    background: var(--card);
    font-size: calc(11.5px * var(--ui-scale));
    font-weight: 700;
    white-space: nowrap;
  }

  .latency-pill:hover:not(:disabled) {
    border-color: var(--primary-ring);
    background: var(--primary-soft);
  }

  .telemetry-strip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    row-gap: 3px;
    column-gap: 8px;
    padding-top: 7px;
    border-top: 1px solid var(--line);
    font-size: calc(11px * var(--ui-scale));
    font-weight: 600;
    white-space: nowrap;
  }

  .tel {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    white-space: nowrap;
  }

  .tel.down {
    color: var(--down, var(--primary));
  }

  .tel.up {
    color: var(--up, var(--text-strong));
  }

  .mode-controls {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .panel .seg > button {
    padding: 5.5px 8px;
    font-size: calc(11.5px * var(--ui-scale));
  }

  .picker {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .picker-head {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
  }

  .picker-act {
    width: 26px;
    height: 26px;
    background: var(--card-2);
    color: var(--muted);
  }

  .picker-sort {
    flex: none;
    height: 26px;
    padding: 0 8px;
    gap: 3px;
    border: none;
    border-radius: 999px;
    background: var(--card-2);
    color: var(--muted);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    white-space: nowrap;
  }

  .picker-sort:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .picker-sort.active,
  .picker-sort.active:hover:not(:disabled) {
    background: var(--primary-soft);
    color: var(--primary);
  }

  .node-search {
    display: flex;
    align-items: center;
    gap: 7px;
    height: 32px;
    padding: 0 8px 0 10px;
    border-radius: 11px;
    border: 1px solid var(--line);
    background: color-mix(in srgb, var(--card-2) 82%, transparent);
    color: var(--muted);
    transition: border-color 0.16s ease, box-shadow 0.16s ease;
  }

  .node-search:focus-within {
    border-color: var(--primary-ring);
    box-shadow: 0 0 0 2px var(--primary-soft);
  }

  .node-search input {
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--text-strong);
    font-size: calc(12px * var(--ui-scale));
    outline: none;
    box-shadow: none;
  }

  .node-search input:focus {
    border: none;
    box-shadow: none;
  }

  .search-clear {
    width: 18px;
    height: 18px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: var(--card-hover);
    color: var(--muted);
    flex: none;
  }

  .count-badge {
    flex: none;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--card);
    color: var(--muted);
    font-size: calc(10px * var(--ui-scale));
    font-weight: 650;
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
    gap: 3px;
    padding-right: 3px;
  }

  .node-row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 6px 3px 5px;
    border-radius: 11px;
    min-height: 34px;
    flex: none;
    transition: background 0.14s var(--ease-spring);
  }

  .node-row.dim {
    opacity: 0.62;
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
    top: 8px;
    bottom: 8px;
    width: 3px;
    border-radius: 999px;
    background: var(--primary);
  }

  .node-pick {
    flex: 1;
    min-width: 0;
    justify-content: flex-start;
    gap: 8px;
    padding: 5px 6px 5px 8px;
    border: none;
    border-radius: 8px;
    background: transparent;
    color: var(--text);
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 500;
    white-space: nowrap;
    overflow: hidden;
  }

  .node-pick:hover:not(:disabled) {
    background: transparent;
    color: var(--text-strong);
  }

  .node-pick:active:not(:disabled) {
    transform: none;
    background: transparent;
  }

  .node-row:not(.current):has(.node-pick:active:not(:disabled)) {
    background: var(--card-hover);
  }

  .node-pick.current {
    color: var(--primary);
    font-weight: 650;
  }

  .delay-pill {
    flex: none;
    height: 22px;
    min-width: 32px;
    padding: 0 7px;
    border: none;
    border-radius: 999px;
    background: transparent;
    font-size: calc(11px * var(--ui-scale));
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
    padding-right: 6px;
    font-size: calc(10.5px * var(--ui-scale));
    white-space: nowrap;
  }

  .float-note {
    position: absolute;
    left: 14px;
    right: 14px;
    bottom: 14px;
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
