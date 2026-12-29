<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { store } from '../lib/store.svelte';
  import { GLOBAL_GROUP, SORT_OPTIONS, isGroupEntry, sortProxyMembers, standaloneNodeNames, visibleMember, type GroupView } from '../lib/outbound';
  import { ProxyList } from '../lib/proxy-list.svelte';
  import ProxyNodes from '../lib/ProxyNodes.svelte';
  import Icon from '../lib/Icon.svelte';
  import Flag from '../lib/Flag.svelte';
  import Select from '../lib/Select.svelte';
  import { detectCountryCode, stripFlagEmoji } from '../lib/flags';

  const list = new ProxyList();
  let proxies = $derived(store.proxyCatalog);
  let openGroups = $state.raw<Record<string, boolean>>({ [GLOBAL_GROUP]: true });
  /** Group card the dashboard asked to jump to (highlighted for a moment). */
  let focused = $state<string | null>(null);
  let kernelUp = $derived(store.kernelIsRunning());
  let query = $derived(list.query);
  let hasFilter = $derived(query.length > 0);
  let allTesting = $derived(list.testing.size > 0 || Object.keys(store.testingProxyGroups).length > 0);
  let groups = $derived(store.proxyGroups);
  let previewProfiles = $derived(store.profiles.filter((profile) => profile.versions.length > 0));
  let previewOptions = $derived(
    previewProfiles.map((profile) => ({
      value: profile.meta.id,
      label: profile.meta.name,
    })),
  );
  let names = $derived(standaloneNodeNames(proxies, query));
  let standaloneNodes = $derived.by(() => {
    const mode = store.nodeSortMode;
    const selected = kernelUp ? store.outbound.node : null;
    return sortProxyMembers(names, mode, mode === 'delay' ? store.proxyDelays : undefined, selected);
  });

  /** While a filter is typed only groups with hits are listed (and shown open). */
  let visibleGroups = $derived.by((): GroupView[] => {
    if (!hasFilter) return groups;
    const map = proxies;
    const filter = query;
    return groups.filter((g) =>
      (g.entry.all ?? []).some((member) => visibleMember(map, g.name, member, filter)),
    );
  });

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

  $effect(() => {
    const ready = kernelUp || !!store.proxyPreview?.version;
    const sortMode = store.nodeSortMode;
    if (!ready || sortMode !== 'delay') return;
    const opened = visibleGroups.filter((g) => isGroupOpen(g.name));
    const target = opened.length ? opened : visibleGroups.slice(0, 1);
    untrack(() => {
      for (const g of target) store.ensureGroupDelaysForSort(g.name);
    });
  });

  /** Open a group, scroll its currently selected node into view and flash it. */
  function locate(g: GroupView): void {
    openGroups = { ...openGroups, [g.name]: true };
    void list.locate(g);
  }

  // A dashboard jump can arrive before the kernel publishes its first map.
  $effect(() => {
    if (!store.focusGroup) return;
    const timeout = setTimeout(() => (store.focusGroup = null), 20_000);
    return () => clearTimeout(timeout);
  });

  $effect(() => {
    const name = store.focusGroup;
    if (!name || !isGroupEntry(proxies[name])) return;
    store.focusGroup = null;
    openGroups = { ...openGroups, [name]: true };
    focused = name;
  });

  $effect(() => {
    const name = focused;
    if (!name) return;
    void tick().then(() => {
      const el = document.querySelector<HTMLElement>(`[data-group="${CSS.escape(name)}"]`);
      el?.scrollIntoView({ block: 'start', behavior: 'smooth' });
    });
    const timeout = setTimeout(() => (focused = null), 2400);
    return () => clearTimeout(timeout);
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
      {#if !kernelUp && groups.length}<span class="badge">订阅预览 · 可直接测速</span>{/if}
    </header>
    <div class="panel toolbar">
      <div class="search">
        <Icon name="search" size={15} />
        <input placeholder="筛选节点名称…" bind:value={list.filter} aria-label="筛选节点" />
        {#if list.filter}
          <button type="button" class="round-btn sm" title="清空筛选" aria-label="清空筛选" onclick={() => (list.filter = '')}>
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
      <button type="button" onclick={() => list.reload()} disabled={list.loading}>
        <Icon name="refresh" size={14} class={list.loading ? 'spin' : ''} />{list.loading ? '刷新中…' : '刷新'}
      </button>
      <button type="button" class="primary" onclick={() => list.test(standaloneNodes, true)} disabled={allTesting || !standaloneNodes.length}>
        <Icon name="zap" size={14} class={list.testingAll ? 'spin' : ''} />{list.testingAll ? '测速中…' : '测速全部'}
      </button>
    </div>

    {#if !kernelUp && store.proxyPreviewError}
      <div class="panel err">{store.proxyPreviewError}</div>
    {:else if !kernelUp && store.proxyPreview?.missing_providers}
      <p class="hint">部分节点由远程提供者下发，本地暂无对应缓存。</p>
    {/if}

    {#if !groups.length && !list.loading}
      <div class="panel">
        <div class="blank">
          <span class="blank-icon"><Icon name="layers" size={22} /></span>
          <strong>暂无策略组</strong>
          <span class="muted small">导入订阅后可查看策略组和节点。</span>
        </div>
      </div>
    {/if}

    {#each visibleGroups as g (g.name)}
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
              disabled={!!store.testingProxyGroups[g.name] || list.testingAll}
              onclick={() => store.testProxyGroup(g.name)}
            >
              <Icon name="zap" size={13} class={store.testingProxyGroups[g.name] ? 'spin' : ''} />
            </button>
          </div>
        </div>

        {#if isOpen}
          <ProxyNodes {list} group={g} />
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
        <ProxyNodes {list} standalone={standaloneNodes} />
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
    white-space: nowrap;
    flex: none;
  }

  .sort-control > span {
    white-space: nowrap;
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
