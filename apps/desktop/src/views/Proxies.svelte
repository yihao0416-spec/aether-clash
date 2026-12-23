<script lang="ts">
  import { onMount, tick } from 'svelte';
  import * as api from '../lib/ipc';
  import { DELAY_TIMEOUT_MS } from '../lib/ipc';
  import { store } from '../lib/store.svelte';
  import { delayClass } from '../lib/format';
  import { GLOBAL_GROUP, SPECIAL_TYPES, isGroupEntry } from '../lib/outbound';
  import Icon from '../lib/Icon.svelte';
  import type { ProxyEntry, ProxyMap } from '../lib/ipc';

  const TEST_URL = 'https://www.gstatic.com/generate_204';

  let proxies = $state<ProxyMap>({});
  let loading = $state(false);
  let filter = $state('');
  let delays = $state<Record<string, number>>({});
  /** Nodes with a single-node probe in flight (several may run at once). */
  let testingNodes = $state<Record<string, boolean>>({});
  let testingGroup = $state<string | null>(null);
  let testingAll = $state(false);
  let lastError = $state<string | null>(null);
  /**
   * Groups the user opened. Everything starts **collapsed** — the page opens
   * as a tidy index of strategy groups; a jump target (or typing in the
   * filter) opens only what is relevant.
   */
  let openGroups = $state<Record<string, boolean>>({});
  /** Group card the dashboard asked to jump to (highlighted for a moment). */
  let focused = $state<string | null>(null);
  /** Node flashed for a moment after "定位当前节点". */
  let flash = $state<string | null>(null);
  let flashTimer: ReturnType<typeof setTimeout> | null = null;
  /** Independent sequence for the refresh button spinner so a `pick()` bumping
   *  `mapSeq` cannot leave `loading` stuck on `true`. */
  let reloadSeq = 0;

  let kernelUp = $derived(
    store.status?.kernel_state === 'running' || store.status?.kernel_state === 'verifying',
  );
  let query = $derived(filter.trim().toLowerCase());
  let hasFilter = $derived(query.length > 0);
  let allTesting = $derived(
    testingAll || testingGroup !== null || Object.keys(testingNodes).length > 0,
  );

  interface GroupView {
    name: string;
    entry: ProxyEntry;
  }

  let groups = $derived.by((): GroupView[] => {
    const out: GroupView[] = [];
    for (const [name, entry] of Object.entries(proxies)) {
      // Same predicate as the dashboard's resolver, so a group can never be
      // listed there but missing here (the jump target would not exist).
      // `GLOBAL` is kept: in global mode it decides the exit (and a config
      // with only GLOBAL must still show a usable group).
      if (!isGroupEntry(entry)) continue;
      out.push({ name, entry });
    }
    const globalMode = store.ruleMode === 'global';
    out.sort((a, b) => {
      const aGlobal = a.name === GLOBAL_GROUP;
      const bGlobal = b.name === GLOBAL_GROUP;
      if (aGlobal !== bGlobal) return globalMode ? (aGlobal ? -1 : 1) : aGlobal ? 1 : -1;
      if (a.name === '🚀 节点选择') return -1;
      if (b.name === '🚀 节点选择') return 1;
      return 0;
    });
    return out;
  });

  let standaloneNodes = $derived.by((): { name: string; entry: ProxyEntry }[] => {
    return Object.entries(proxies)
      .filter(([, e]) => e.type && !isGroupEntry(e) && !SPECIAL_TYPES.has(e.type))
      .filter(([n]) => !query || n.toLowerCase().includes(query))
      .map(([name, entry]) => ({ name, entry }));
  });

  /** While a filter is typed only groups with hits are listed (and shown open). */
  let visibleGroups = $derived.by((): GroupView[] => {
    if (!hasFilter) return groups;
    return groups.filter((g) =>
      (g.entry.all ?? []).some((member) => member.toLowerCase().includes(query)),
    );
  });

  function groupMembers(g: GroupView): string[] {
    return (g.entry.all ?? []).filter((m) => !query || m.toLowerCase().includes(query));
  }

  async function reload(): Promise<void> {
    if (!kernelUp) {
      reloadSeq += 1;
      store.proxySwitch.beginMapRead(); // invalidate reads belonging to the old session
      proxies = {};
      loading = false;
      lastError = null;
      return;
    }
    const rid = ++reloadSeq;
    const read = store.proxySwitch.beginMapRead();
    loading = true;
    lastError = null;
    try {
      const map = await api.listProxies();
      if (!read.isCurrent()) return;
      proxies = map;
    } catch (e) {
      if (!read.isCurrent()) return;
      lastError = e instanceof Error ? e.message : String(e);
      proxies = {};
    } finally {
      if (rid === reloadSeq) loading = false;
    }
  }

  async function pick(group: string, name: string): Promise<void> {
    // The shared coordinator serialises select calls across both the 代理 page
    // and dashboard drawer, retries failed readbacks and drops late answers.
    const result = await store.proxySwitch.pick(group, name);
    if (result.status === 'stale' || result.status === 'failed') return;
    if (result.map) {
      proxies = result.map;
      store.applyProxies(result.map);
    }
    if (result.status === 'confirmed') {
      if (result.matches) store.notify('ok', `${group} → ${name}`);
      else store.notify('err', `切换未生效：${group} 当前为「${result.actual}」`);
    } else {
      store.notify('info', '切换请求已提交，暂时无法确认结果');
    }
    void store.refreshEgress();
    if (!result.map) {
      // Unconfirmed: ask both this page and the shared store to catch up
      // (guarded by their own sequence numbers, so a newer click still wins).
      void reload();
      void store.refreshProxies();
    }
  }

  function setNodeTesting(name: string, on: boolean): void {
    const next = { ...testingNodes };
    if (on) next[name] = true;
    else delete next[name];
    testingNodes = next;
  }

  async function testOne(name: string): Promise<void> {
    if (testingNodes[name]) return;
    setNodeTesting(name, true);
    try {
      const ms = await api.proxyDelay(name, TEST_URL, DELAY_TIMEOUT_MS);
      delays = { ...delays, [name]: ms };
    } catch {
      delays = { ...delays, [name]: -1 };
    } finally {
      setNodeTesting(name, false);
    }
  }

  async function testGroup(group: string): Promise<void> {
    if (testingGroup !== null) return;
    testingGroup = group;
    try {
      const map = await api.groupDelay(group, TEST_URL, DELAY_TIMEOUT_MS);
      delays = { ...delays, ...map };
      store.notify('ok', `已测速 ${group}（${Object.keys(map).length} 个节点）`);
    } catch (e) {
      store.notify('err', `整组测速失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      testingGroup = null;
    }
  }

  async function testAll(): Promise<void> {
    if (testingAll) return;
    testingAll = true;
    try {
      const names = standaloneNodes.map((n) => n.name);
      for (const name of names.slice(0, 40)) {
        try {
          const ms = await api.proxyDelay(name, TEST_URL, DELAY_TIMEOUT_MS);
          delays = { ...delays, [name]: ms };
        } catch {
          delays = { ...delays, [name]: -1 };
        }
      }
      store.notify('ok', `已测速 ${Math.min(names.length, 40)} 个节点`);
    } finally {
      testingAll = false;
    }
  }

  function protoText(type: string | undefined): string {
    const t = (type ?? '').trim();
    return t || '节点';
  }

  function delayText(name: string): string {
    const d = delays[name];
    if (d === undefined) return '';
    if (d < 0) return '超时';
    return `${d} ms`;
  }

  function delayCls(name: string): string {
    const d = delays[name];
    if (d === undefined) return 'delay-none';
    if (d < 0) return 'delay-bad';
    return delayClass(d);
  }

  /**
   * `openGroups[name]`: `true` = explicitly opened, `false` = explicitly
   * closed, `undefined` = default. While filtering, untouched groups open
   * automatically — but a click on a header still collapses / re-opens it.
   */
  function isGroupOpen(name: string): boolean {
    return openGroups[name] === true || (hasFilter && openGroups[name] !== false);
  }

  function toggle(name: string): void {
    openGroups = { ...openGroups, [name]: !isGroupOpen(name) };
  }

  /**
   * In global mode the exit is decided by `GLOBAL` (not by the rule-mode
   * group), so surface it once when the page opens. Rule / direct mode keeps
   * every group collapsed, as before.
   */
  let globalAutoOpened = false;
  $effect(() => {
    if (globalAutoOpened) return;
    if (store.ruleMode !== 'global') return;
    if (!isGroupEntry(proxies[GLOBAL_GROUP])) return;
    globalAutoOpened = true;
    openGroups = { ...openGroups, [GLOBAL_GROUP]: true };
  });

  /** Open a group, scroll its currently selected node into view and flash it. */
  async function locate(g: GroupView): Promise<void> {
    const current = g.entry.now;
    if (!current) return;
    // A filter that hides the current node must not make 定位 silently do
    // nothing: drop the conflicting query, then reveal and flash the node.
    if (hasFilter && !current.toLowerCase().includes(query)) filter = '';
    openGroups = { ...openGroups, [g.name]: true };
    if (flashTimer) clearTimeout(flashTimer);
    flash = current;
    await tick(); // the card must exist (and be expanded) before scrolling
    const el = document.querySelector<HTMLElement>(
      `[data-group="${CSS.escape(g.name)}"] [data-member="${CSS.escape(current)}"]`,
    );
    if (el) {
      el.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    } else {
      store.notify('info', `未找到当前节点「${current}」`);
    }
    flashTimer = setTimeout(() => {
      flash = null;
      flashTimer = null;
    }, 1600);
  }

  /**
   * Apply the jump target the dashboard set (`store.go('proxies', name)`):
   * expand only that group, scroll its card to the top of the viewport and
   * flash a highlight so the user sees where they landed.
   */
  async function applyFocus(name: string): Promise<void> {
    openGroups = { ...openGroups, [name]: true };
    focused = name;
    await tick(); // the card must exist (and be expanded) before scrolling
    const el = document.querySelector<HTMLElement>(`[data-group="${CSS.escape(name)}"]`);
    el?.scrollIntoView({ block: 'start', behavior: 'smooth' });
    setTimeout(() => {
      if (focused === name) focused = null;
    }, 2400);
  }

  onMount(() => {
    // A jump target is consumed here and nowhere else, so it can never leak
    // into a later visit to this page.
    const target = store.takeFocusGroup();
    store.clearFocusGroup();
    let disposed = false;
    void (async () => {
      await reload();
      if (!target) return;
      // The kernel may not have been up yet when the page mounted: poll until
      // the group shows up in the proxy map (the 4 s reload fills it) or give
      // up after ~20 s. Nothing is left running afterwards.
      const deadline = Date.now() + 20_000;
      while (!disposed && Date.now() < deadline) {
        if (proxies[target]) {
          await applyFocus(target);
          return;
        }
        await new Promise((resolve) => setTimeout(resolve, 400));
        if (!disposed && kernelUp && !loading) await reload();
      }
    })();
    const timer = setInterval(() => {
      if (kernelUp && !loading && !allTesting && !store.proxySwitch.busy) void reload();
    }, 4000);
    return () => {
      disposed = true;
      clearInterval(timer);
      if (flashTimer) clearTimeout(flashTimer);
    };
  });
</script>

{#if !kernelUp}
  <div class="page">
    <header class="page-head"><h1>代理</h1></header>
    <div class="panel">
      <div class="blank">
        <span class="blank-icon"><Icon name="globe" size={22} /></span>
        <strong>内核未运行</strong>
        <span class="muted small">启动内核后即可查看并切换策略组与节点。</span>
        <button type="button" class="primary" onclick={() => store.go('dashboard')}>
          <Icon name="dashboard" size={14} />前往仪表盘启动内核
        </button>
      </div>
    </div>
  </div>
{:else}
  <div class="page">
    <header class="page-head">
      <h1>代理</h1>
      <span class="badge num">{groups.length} 组 · {standaloneNodes.length} 节点</span>
      <span class="spacer"></span>
      <span class="muted small">点击分组标题展开 / 收起</span>
    </header>
    <div class="panel toolbar">
      <div class="search">
        <Icon name="search" size={15} />
        <input placeholder="筛选节点名称…" bind:value={filter} aria-label="筛选节点" />
        {#if filter}
          <button type="button" class="round-btn sm" title="清空筛选" aria-label="清空筛选" onclick={() => (filter = '')}>
            <Icon name="x" size={12} />
          </button>
        {/if}
      </div>
      <span class="spacer"></span>
      <button type="button" onclick={() => reload()} disabled={loading}>
        <Icon name="refresh" size={14} class={loading ? 'spin' : ''} />{loading ? '刷新中…' : '刷新'}
      </button>
      <button type="button" class="primary" onclick={testAll} disabled={allTesting || !standaloneNodes.length}>
        <Icon name="zap" size={14} />{testingAll ? '测速中…' : '测速全部'}
      </button>
    </div>

    {#if lastError}
      <div class="panel err">读取节点失败：{lastError}</div>
    {/if}

    {#if !groups.length && !loading}
      <div class="panel">
        <div class="blank">
          <span class="blank-icon"><Icon name="layers" size={22} /></span>
          <strong>暂无策略组</strong>
          <span class="muted small">当前配置没有可展示的策略组；导入一份包含策略组的订阅后会自动出现。</span>
        </div>
      </div>
    {/if}

    {#each visibleGroups as g (g.name)}
      {@const members = groupMembers(g)}
      {@const isOpen = isGroupOpen(g.name)}
      <section class="panel group-card" class:focused={focused === g.name} data-group={g.name}>
        <div class="group-head">
          <!-- The whole title area toggles the group; the two round buttons on
               the right are independent actions (locate / test group). -->
          <button
            type="button"
            class="group-toggle"
            aria-expanded={isOpen}
            aria-label={`${isOpen ? '收起' : '展开'}策略组 ${g.name}`}
            onclick={() => toggle(g.name)}
          >
            <span class="chev" class:open={isOpen}><Icon name="chevron" size={15} /></span>
            <span class="g-name">{g.name}</span>
            <span class="badge g-type">{g.entry.type ?? 'Group'}</span>
            <span class="badge accent g-now" title={`当前节点：${g.entry.now ?? '—'}`}>
              <Icon name="check" size={11} />
              <span class="g-now-text">{g.entry.now ?? '—'}</span>
            </span>
          </button>
          <div class="group-actions">
            <button
              type="button"
              class="round-btn sm"
              title="定位当前节点"
              aria-label={`定位 ${g.name} 的当前节点`}
              disabled={!g.entry.now}
              onclick={() => locate(g)}
            >
              <Icon name="target" size={14} />
            </button>
            <button
              type="button"
              class="round-btn sm"
              title={testingGroup === g.name ? '测速中…' : '整组测速'}
              aria-label={`整组测速 ${g.name}`}
              disabled={testingGroup !== null || testingAll}
              onclick={() => testGroup(g.name)}
            >
              <Icon name="zap" size={13} class={testingGroup === g.name ? 'spin' : ''} />
            </button>
          </div>
        </div>

        {#if isOpen}
          <div class="nodes">
            {#each members as member, idx (idx)}
              {@const entry = proxies[member]}
              {@const isSpecial = SPECIAL_TYPES.has(entry?.type ?? '')}
              {@const isGroup = isGroupEntry(entry)}
              {@const selected = g.entry.now === member}
              {@const ms = delays[member]}
              {@const testingThis = testingNodes[member] === true}
              <div class="node" class:selected class:flash={flash === member} data-member={member}>
                <button
                  type="button"
                  class="node-pick"
                  onclick={() => pick(g.name, member)}
                  title={`${member}${selected ? '（当前）' : ''}`}
                >
                  <span class="node-top">
                    <span class="node-name">{member}</span>
                    {#if selected}<span class="tick"><Icon name="check" size={12} /></span>{/if}
                  </span>
                  <span class="node-meta">
                    <span class="node-proto">{protoText(entry?.type)}</span>
                  </span>
                </button>
                {#if !isSpecial && !isGroup}
                  <button
                    type="button"
                    class="node-test {delayCls(member)}"
                    title={ms === undefined ? '单节点测速' : `${delayText(member)} · 点击重新测速`}
                    aria-label={ms === undefined ? `测速 ${member}` : `${member} 延迟 ${delayText(member)}，点击重新测速`}
                    disabled={testingThis || testingAll}
                    onclick={() => testOne(member)}
                  >
                    {#if testingThis}
                      <Icon name="refresh" size={12} class="spin" />
                    {:else if ms === undefined}
                      <Icon name="zap" size={13} />
                    {:else}
                      <span class="num">{delayText(member)}</span>
                    {/if}
                  </button>
                {:else}
                  <span class="node-kind">{isGroup ? '策略组' : (entry?.type ?? '')}</span>
                {/if}
              </div>
            {:else}
              <p class="hint" style="margin:4px 0 0; grid-column: 1 / -1">该策略组没有匹配的节点。</p>
            {/each}
          </div>
        {/if}
      </section>
    {/each}

    <section class="panel">
      <div class="panel-title">
        <h2><Icon name="globe" size={15} />全部节点</h2>
        <span class="badge">{standaloneNodes.length}</span>
      </div>
      {#if !standaloneNodes.length}
        <p class="empty">没有匹配的节点。</p>
      {:else}
        <div class="nodes all-nodes">
          {#each standaloneNodes as n, idx (idx)}
            {@const ms = delays[n.name]}
            {@const testingThis = testingNodes[n.name] === true}
            <div class="node static">
              <div class="node-pick static">
                <span class="node-top">
                  <span class="node-name">{n.name}</span>
                </span>
                <span class="node-meta">
                  <span class="node-proto">{protoText(n.entry.type)}</span>
                </span>
              </div>
              <button
                type="button"
                class="node-test {delayCls(n.name)}"
                title={ms === undefined ? '单节点测速' : `${delayText(n.name)} · 点击重新测速`}
                aria-label={ms === undefined ? `测速 ${n.name}` : `${n.name} 延迟 ${delayText(n.name)}，点击重新测速`}
                disabled={testingThis || testingAll}
                onclick={() => testOne(n.name)}
              >
                {#if testingThis}
                  <Icon name="refresh" size={12} class="spin" />
                {:else if ms === undefined}
                  <Icon name="zap" size={13} />
                {:else}
                  <span class="num">{delayText(n.name)}</span>
                {/if}
              </button>
            </div>
          {/each}
        </div>
      {/if}
    </section>
  </div>
{/if}
<style>
  .toolbar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 9px 12px;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    background: var(--card-2);
    border: 1px solid transparent;
    border-radius: 999px;
    padding: 0 8px 0 12px;
    flex: 1;
    min-width: 160px;
    max-width: 420px;
    color: var(--muted);
    transition: border-color 0.14s ease, box-shadow 0.14s ease;
  }

  .search input {
    border: none;
    background: transparent;
    padding: 8px 0;
    flex: 1;
    min-width: 0;
    box-shadow: none;
  }

  .search:focus-within {
    border-color: var(--primary-ring);
    box-shadow: 0 0 0 3px var(--primary-soft);
  }

  .err {
    color: var(--bad);
  }

  /* ---- centered empty states ---- */
  .blank {
    flex: 1;
    min-height: 150px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 7px;
    text-align: center;
    padding: 18px 12px;
    color: var(--text);
  }

  .blank strong {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .blank .muted {
    max-width: 340px;
  }

  .blank-icon {
    width: 46px;
    height: 46px;
    border-radius: 50%;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--card-2);
    color: var(--muted);
  }

  /* ---- strategy-group card ---- */
  .group-card {
    padding: 7px 9px;
    /* Anchor for the dashboard's "jump to group" scroll. */
    scroll-margin-top: 12px;
    transition: box-shadow 0.2s ease, border-color 0.2s ease;
  }

  .group-card.focused {
    border-color: var(--primary-ring);
    box-shadow: var(--glow);
  }

  /* The whole row is the click target (hover feedback across its full width);
     the two round buttons live outside the toggle so neither nests in it. */
  .group-head {
    display: flex;
    align-items: center;
    gap: 4px;
    border-radius: var(--radius-inner);
    transition: background 0.14s ease;
  }

  .group-head:hover {
    background: var(--card-2);
  }

  .group-toggle {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 8px;
    padding: 7px 8px;
    border: none;
    border-radius: var(--radius-inner);
    background: transparent;
    color: var(--text);
    text-align: left;
    cursor: pointer;
    white-space: nowrap;
  }

  .group-toggle:hover:not(:disabled) {
    background: transparent;
  }

  .chev {
    display: inline-flex;
    flex: none;
    color: var(--muted);
    transition: transform 0.18s cubic-bezier(0.2, 0, 0, 1);
  }

  .chev.open {
    transform: rotate(180deg);
  }

  .g-name {
    font-size: calc(13.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
    overflow: hidden;
    text-overflow: ellipsis;
    min-width: 0;
  }

  .g-type {
    flex: none;
  }

  .g-now {
    flex: 0 1 auto;
    min-width: 0;
    max-width: 42%;
  }

  .g-now-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }

  .group-actions {
    display: flex;
    align-items: center;
    gap: 2px;
    flex: none;
  }

  .group-actions .round-btn {
    width: 30px;
    height: 30px;
    background: transparent;
  }

  .group-actions .round-btn:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  /* ---- node cards (p6 style: name, quiet protocol label, coloured latency) ---- */
  .nodes {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(178px, 1fr));
    gap: 8px;
    margin-top: 9px;
    max-height: 356px;
    overflow-y: auto;
    padding: 1px 3px 2px 1px;
  }

  .all-nodes {
    max-height: 420px;
  }

  .node {
    position: relative;
    display: flex;
    min-width: 0;
    background: var(--card-2);
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-inner);
    overflow: hidden;
    transition: background 0.14s ease, border-color 0.14s ease, box-shadow 0.16s ease;
  }

  .node:hover {
    background: var(--card-hover);
  }

  .node.static:hover {
    background: var(--card-2);
  }

  .node.selected {
    background: var(--primary-soft);
    border-color: var(--primary-ring);
    box-shadow: var(--glow);
  }

  .node.selected::before {
    content: '';
    position: absolute;
    left: 0;
    top: 10px;
    bottom: 10px;
    width: 3px;
    border-radius: 0 3px 3px 0;
    background: var(--primary);
    z-index: 1;
  }

  .node.flash {
    animation: node-flash 1.4s ease;
  }

  @keyframes node-flash {
    0%,
    55% {
      box-shadow: 0 0 0 2px var(--primary);
    }
    100% {
      box-shadow: none;
    }
  }

  .node-pick {
    flex: 1;
    min-width: 0;
    width: 100%;
    display: flex;
    flex-direction: column;
    align-items: stretch;
    justify-content: space-between;
    gap: 9px;
    padding: 10px 11px 9px;
    border: none;
    border-radius: 0;
    background: transparent;
    color: var(--text);
    text-align: left;
    white-space: normal;
    cursor: pointer;
  }

  .node-pick:hover:not(:disabled) {
    background: transparent;
  }

  .node-pick.static {
    cursor: default;
  }

  .node:not(.static):hover .node-name {
    color: var(--text-strong);
  }

  .node-top {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    min-width: 0;
  }

  .node-name {
    flex: 1;
    min-width: 0;
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 550;
    line-height: 1.38;
    color: var(--text);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
    word-break: break-word;
  }

  .node.selected .node-name {
    color: var(--text-strong);
    font-weight: 600;
  }

  .tick {
    color: var(--primary);
    display: inline-flex;
    flex: none;
    margin-top: 2px;
  }

  .node-meta {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    /* Room for the latency / bolt button pinned to the bottom-right corner. */
    padding-right: 46px;
    min-height: 20px;
  }

  .node-proto {
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 500;
    color: var(--muted);
    letter-spacing: 0.01em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  /* Latency read-out doubles as the single-node speed-test button: the quiet
     bolt when untested, the coloured ms once measured. */
  .node-test {
    position: absolute;
    right: 5px;
    bottom: 5px;
    height: 24px;
    min-width: 26px;
    padding: 0 5px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 2px;
    border: none;
    border-radius: 999px;
    background: transparent;
    font-size: calc(11px * var(--ui-scale));
    font-weight: 650;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    cursor: pointer;
    z-index: 1;
  }

  .node-test:hover:not(:disabled) {
    background: var(--card-hover);
  }

  .node-test:disabled {
    opacity: 0.6;
    cursor: default;
  }

  .node-test.delay-none {
    color: var(--muted);
  }

  .node-test.delay-none:hover:not(:disabled) {
    color: var(--primary);
    background: var(--primary-soft);
  }

  .node-test.delay-good { color: var(--ok); }
  .node-test.delay-mid { color: var(--warn); }
  .node-test.delay-bad { color: var(--bad); }

  .node-kind {
    position: absolute;
    right: 9px;
    bottom: 8px;
    font-size: calc(10.5px * var(--ui-scale));
    color: var(--faint);
    white-space: nowrap;
  }

  @media (max-width: 900px) {
    .g-type {
      display: none;
    }

    .toolbar {
      flex-wrap: wrap;
    }

    .toolbar .search {
      max-width: none;
      flex-basis: 100%;
    }
  }
</style>
