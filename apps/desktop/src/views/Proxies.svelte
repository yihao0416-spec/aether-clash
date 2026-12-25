<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import * as api from '../lib/ipc';
  import { DELAY_TIMEOUT_MS } from '../lib/ipc';
  import { store } from '../lib/store.svelte';
  import { delayClass } from '../lib/format';
  import { GLOBAL_GROUP, SPECIAL_TYPES, isGroupEntry, orderedProxyGroups, resolveOutbound, selectedProxyMember, sortProxyMembers } from '../lib/outbound';
  import Icon from '../lib/Icon.svelte';
  import Flag from '../lib/Flag.svelte';
  import Select from '../lib/Select.svelte';
  import { detectCountryCode, stripFlagEmoji } from '../lib/flags';
  import type { ProxyEntry } from '../lib/ipc';

  const TEST_URL = 'https://www.gstatic.com/generate_204';
  const SORT_OPTIONS = [
    { value: 'default', label: '默认排序' },
    { value: 'delay', label: '延迟优先' },
    { value: 'region', label: '地区 A-Z' },
  ];

  let proxies = $derived(store.proxyCatalog);
  let loading = $state(false);
  let filter = $state('');
  let delays = $derived(store.proxyDelays);
  /** Nodes with a single-node probe in flight (several may run at once). */
  let testingNodes = $state<Record<string, boolean>>({});
  let testingAll = $state(false);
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

  let kernelUp = $derived(store.kernelIsRunning());
  let query = $derived(filter.trim().toLowerCase());
  let hasFilter = $derived(query.length > 0);
  let allTesting = $derived(
    testingAll ||
      Object.keys(store.testingProxyGroups).length > 0 ||
      Object.keys(testingNodes).length > 0,
  );

  interface GroupView {
    name: string;
    entry: ProxyEntry;
  }

  let groups = $derived(orderedProxyGroups(proxies));
  let previewProfiles = $derived(store.profiles.filter((profile) => profile.versions.length > 0));
  let previewOptions = $derived(
    previewProfiles.map((profile) => ({
      value: profile.meta.id,
      label: profile.meta.name,
    })),
  );
  let currentOutbound = $derived(resolveOutbound(proxies, store.ruleMode).node);

  let standaloneNodes = $derived.by((): { name: string; entry: ProxyEntry }[] => {
    const nodes = Object.entries(proxies)
      .filter(([, e]) => e.type && !isGroupEntry(e) && !SPECIAL_TYPES.has(e.type))
      .filter(([n]) => !query || n.toLowerCase().includes(query))
      .map(([name, entry]) => ({ name, entry }));
    return sortProxyMembers(nodes.map((node) => node.name), store.nodeSortMode, delays, kernelUp ? currentOutbound : null)
      .map((name) => nodes.find((node) => node.name === name)!);
  });

  /** While a filter is typed only groups with hits are listed (and shown open). */
  let visibleGroups = $derived.by((): GroupView[] => {
    if (!hasFilter) return groups;
    return groups.filter((g) =>
      (g.entry.all ?? []).some((member) => member.toLowerCase().includes(query)),
    );
  });

  function groupMembers(g: GroupView): string[] {
    const members = (g.entry.all ?? []).filter((m) => {
      if (g.name === GLOBAL_GROUP && isGroupEntry(proxies[m])) return false;
      return !query || m.toLowerCase().includes(query);
    });
    const selected = kernelUp && (g.name !== GLOBAL_GROUP || store.ruleMode === 'global')
      ? selectedProxyMember(proxies, g.name)
      : null;
    return sortProxyMembers(members, store.nodeSortMode, delays, selected);
  }

  async function reload(): Promise<void> {
    if (loading) return;
    loading = true;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      await Promise.all([
        store.refreshProxies().then(() => (!kernelUp ? store.refreshProxyPreview(store.proxyPreviewId, true) : undefined)),
        minSpin,
      ]);
    } finally {
      loading = false;
    }
  }

  async function pick(group: string, name: string): Promise<void> {
    const result = await store.pickAndRouteProxy(group, name);
    if (result.status === 'stale' || result.status === 'failed') return;
    if (result.status === 'confirmed') {
      if (result.matches) store.notify('ok', result.message ?? `${group} → ${name}`);
      else store.notify('err', result.message ?? `切换未生效：${group} 当前为「${result.actual}」`);
    } else {
      store.notify('info', result.message ?? '切换请求已提交，暂时无法确认结果');
    }
    if (!result.hasMap) {
      void reload();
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
    const session = store.sessionId;
    setNodeTesting(name, true);
    try {
      const ms = await api.proxyDelay(name, TEST_URL, DELAY_TIMEOUT_MS);
      if (session === store.sessionId && store.kernelIsRunning()) store.setProxyDelay(name, ms);
    } catch {
      if (session === store.sessionId && store.kernelIsRunning()) store.setProxyDelay(name, -1);
    } finally {
      setNodeTesting(name, false);
    }
  }

  async function testGroup(group: string): Promise<void> {
    await store.testProxyGroup(group);
  }

  let disposed = false;
  onDestroy(() => {
    disposed = true;
  });

  async function testAll(): Promise<void> {
    if (testingAll) return;
    const names = standaloneNodes.map((n) => n.name);
    if (!names.length) return;
    const session = store.sessionId;
    testingAll = true;
    const CONCURRENCY = 8;
    let nextIdx = 0;
    const runWorker = async (): Promise<void> => {
      while (!disposed && session === store.sessionId) {
        const idx = nextIdx++;
        if (idx >= names.length) break;
        const name = names[idx];
        setNodeTesting(name, true);
        try {
          const ms = await api.proxyDelay(name, TEST_URL, DELAY_TIMEOUT_MS);
          if (!disposed && session === store.sessionId) {
            store.setProxyDelay(name, ms);
          }
        } catch {
          if (!disposed && session === store.sessionId) {
            store.setProxyDelay(name, -1);
          }
        } finally {
          if (!disposed) setNodeTesting(name, false);
        }
      }
    };
    try {
      const workerCount = Math.min(CONCURRENCY, names.length);
      await Promise.all(Array.from({ length: workerCount }, () => runWorker()));
      if (!disposed && session === store.sessionId) {
        store.notify('ok', `已测速 ${names.length} 个节点`);
      }
    } finally {
      if (!disposed) testingAll = false;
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
    if (!isGroupEntry(proxies[GLOBAL_GROUP])) return;
    globalAutoOpened = true;
    openGroups = { ...openGroups, [GLOBAL_GROUP]: true };
  });

  $effect(() => {
    const up = kernelUp;
    const sortMode = store.nodeSortMode;
    if (!up || sortMode !== 'delay') return;
    const opened = visibleGroups.filter((g) => isGroupOpen(g.name));
    const target = opened.length ? opened : visibleGroups.slice(0, 1);
    untrack(() => {
      for (const g of target) store.ensureGroupDelaysForSort(g.name);
    });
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
      }
    })();
    return () => {
      disposed = true;
      if (flashTimer) clearTimeout(flashTimer);
    };
  });
</script>

  <div class="page">
    <header class="page-head">
      <h1>代理</h1>
      <span class="badge num">{groups.length} 组 · {standaloneNodes.length} 节点</span>
      <span class="spacer"></span>
      <div class="sort-control">
        <span>排序</span>
        <div class="sort-select">
          <Select
            size="sm"
            ariaLabel="节点排序"
            value={store.nodeSortMode}
            options={SORT_OPTIONS}
            onchange={(next) => store.setNodeSortMode(next as typeof store.nodeSortMode)}
          />
        </div>
      </div>
      {#if !kernelUp && groups.length}<span class="badge">订阅预览</span>{/if}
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
      {#if !kernelUp && previewOptions.length}
        <div class="preview-select">
          <Select
            ariaLabel="预览订阅"
            value={store.proxyPreviewId ?? ''}
            options={previewOptions}
            onchange={(next) => void store.refreshProxyPreview(next)}
          />
        </div>
      {/if}
      <button type="button" onclick={() => reload()} disabled={loading}>
        <Icon name="refresh" size={14} class={loading ? 'spin' : ''} />{loading ? '刷新中…' : '刷新'}
      </button>
      <button type="button" class="primary" onclick={testAll} disabled={!kernelUp || allTesting || !standaloneNodes.length}>
        <Icon name="zap" size={14} class={testingAll ? 'spin' : ''} />{testingAll ? '测速中…' : '测速全部'}
      </button>
    </div>

    {#if !kernelUp && store.proxyPreviewError}
      <div class="panel err">{store.proxyPreviewError}</div>
    {:else if !kernelUp && store.proxyPreview?.missing_providers}
      <p class="hint">部分节点由远程提供者下发，本地暂无对应缓存。</p>
    {/if}

    {#if !groups.length && !loading}
      <div class="panel">
        <div class="blank">
          <span class="blank-icon"><Icon name="layers" size={22} /></span>
          <strong>暂无策略组</strong>
          <span class="muted small">导入订阅后可查看策略组和节点。</span>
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
              {#if g.entry.now}
                {@const nowCode = detectCountryCode(g.entry.now)}
                {#if nowCode}<Flag code={nowCode} size={12} shape="rect" />{:else}<Icon name="check" size={11} />{/if}
                <span class="g-now-text">{stripFlagEmoji(g.entry.now)}</span>
              {:else}
                <Icon name="check" size={11} />
                <span class="g-now-text">{(g.entry.all?.length ?? 0) + ' 个成员'}</span>
              {/if}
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
              title={store.testingProxyGroups[g.name] ? '测速中…' : '整组测速'}
              aria-label={`整组测速 ${g.name}`}
              disabled={!kernelUp || !!store.testingProxyGroups[g.name] || testingAll}
              onclick={() => testGroup(g.name)}
            >
              <Icon name="zap" size={13} class={store.testingProxyGroups[g.name] ? 'spin' : ''} />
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
              <div class="node" class:selected class:selected-glow={kernelUp && selected && (g.name !== GLOBAL_GROUP || store.ruleMode === 'global')} class:flash={flash === member} data-member={member}>
                <button
                  type="button"
                  class="node-pick"
                  disabled={!kernelUp}
                  onclick={() => pick(g.name, member)}
                  title={`${member}${selected ? '（当前）' : ''}`}
                >
                  <span class="node-top">
                    <span class="node-name">
                      {#if !isSpecial && !isGroup}
                        {@const flagCode = detectCountryCode(member)}
                        {#if flagCode}<Flag code={flagCode} size={15} shape="rect" class="node-flag" />{/if}
                      {/if}
                      {!isSpecial && !isGroup ? stripFlagEmoji(member) : member}
                    </span>
                    {#if selected}<span class="tick"><Icon name="check" size={12} /></span>{/if}
                  </span>
                </button>
                <div class="node-foot">
                  <button
                    type="button"
                    class="node-proto-btn"
                    disabled={!kernelUp}
                    onclick={() => pick(g.name, member)}
                    title={`${member}${selected ? '（当前）' : ''}`}
                  >
                    <span class="node-proto">{protoText(entry?.type)}</span>
                  </button>
                  {#if !isSpecial && !isGroup}
                    <button
                      type="button"
                      class="node-test {delayCls(member)}"
                      title={ms === undefined ? '单节点测速' : `${delayText(member)} · 点击重新测速`}
                      aria-label={ms === undefined ? `测速 ${member}` : `${member} 延迟 ${delayText(member)}，点击重新测速`}
                      disabled={!kernelUp || testingThis || testingAll}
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
                  {:else if isGroup}
                    <span class="node-kind">策略组</span>
                  {/if}
                </div>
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
            <div class="node static" class:selected={kernelUp && currentOutbound === n.name} class:selected-glow={kernelUp && currentOutbound === n.name}>
              <div class="node-pick static">
                <span class="node-top">
                  <span class="node-name">
                    {#if detectCountryCode(n.name)}
                      <Flag code={detectCountryCode(n.name)} size={15} shape="rect" class="node-flag" />
                    {/if}
                    {stripFlagEmoji(n.name)}
                  </span>
                </span>
              </div>
              <div class="node-foot">
                <span class="node-proto">{protoText(n.entry.type)}</span>
                <button
                  type="button"
                  class="node-test {delayCls(n.name)}"
                  title={ms === undefined ? '单节点测速' : `${delayText(n.name)} · 点击重新测速`}
                  aria-label={ms === undefined ? `测速 ${n.name}` : `${n.name} 延迟 ${delayText(n.name)}，点击重新测速`}
                  disabled={!kernelUp || testingThis || testingAll}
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
            </div>
          {/each}
        </div>
      {/if}
    </section>
  </div>
<style>
  .toolbar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
  }

  .toolbar > button {
    min-height: 32px;
    border-radius: 999px;
  }

  .preview-select {
    min-width: 150px;
    max-width: 240px;
    flex: 0 1 200px;
  }

  .sort-control {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--muted);
    font-size: calc(11.5px * var(--ui-scale));
  }

  .sort-select {
    width: 112px;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 34px;
    background: var(--card-2);
    border: 1px solid var(--line);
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
    padding: 6px 0;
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
    box-shadow: 0 0 0 1px var(--primary-soft);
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

  .group-toggle:active:not(:disabled) {
    transform: none;
    background: transparent;
  }

  .group-head:has(.group-toggle:active:not(:disabled)) {
    background: var(--card-hover);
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
    grid-auto-rows: max-content;
    gap: 8px;
    margin-top: 9px;
    max-height: 356px;
    overflow-y: auto;
    scrollbar-gutter: stable;
    padding: 3px 3px 4px 1px;
    animation: panel-reveal 0.18s var(--ease-spring) both;
  }

  @keyframes panel-reveal {
    from { opacity: 0; transform: translateY(-4px); }
    to { opacity: 1; transform: none; }
  }

  .all-nodes {
    max-height: 420px;
  }

  .node {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 68px;
    background: var(--card-2);
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-inner);
    overflow: hidden;
    transition: background 0.16s ease, border-color 0.16s ease, transform 0.18s var(--ease-spring), box-shadow 0.18s ease;
  }

  .node:hover {
    background: var(--card-hover);
    transform: translateY(-1.5px);
    box-shadow: var(--shadow-sm);
  }

  .node.static:hover {
    background: var(--card-2);
  }

  .node.selected {
    background: color-mix(in srgb, var(--primary-soft) 62%, var(--card));
    border-color: var(--primary-ring);
  }

  .node.selected-glow {
    border-color: var(--primary);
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
    justify-content: flex-start;
    padding: 9px 11px 4px;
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

  .node-name :global(.node-flag) {
    margin-right: 5px;
    vertical-align: -1.5px;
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
    animation: pop-once 0.34s var(--ease-bounce);
  }

  .node-foot {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding: 0 6px 6px 11px;
    min-height: 26px;
    min-width: 0;
  }

  .node-proto-btn {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    justify-content: flex-start;
    padding: 2px 0;
    border: none;
    border-radius: 0;
    background: transparent;
    text-align: left;
    cursor: pointer;
  }

  .node-proto-btn:hover:not(:disabled) {
    background: transparent;
  }

  .node-pick:active:not(:disabled),
  .node-proto-btn:active:not(:disabled) {
    transform: none;
    background: transparent;
  }

  .node:not(.static):has(.node-pick:active:not(:disabled), .node-proto-btn:active:not(:disabled)) {
    transform: scale(0.985);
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
    flex: none;
    height: 22px;
    min-width: 24px;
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
    flex: none;
    padding-right: 4px;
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
