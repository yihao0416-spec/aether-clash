<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { store } from './store.svelte';
  import { initialOf } from './format';
  import { GLOBAL_GROUP, SORT_OPTIONS, standaloneNodeNames, type GroupView } from './outbound';
  import { ProxyList } from './proxy-list.svelte';
  import ProxyNodes from './ProxyNodes.svelte';
  import Icon from './Icon.svelte';
  import Flag from './Flag.svelte';
  import Drawer from './Drawer.svelte';
  import Select from './Select.svelte';
  import { detectCountryCode, stripFlagEmoji } from './flags';

  interface Props {
    focusGroup?: string | null;
    onclose: () => void;
  }
  let { focusGroup = null, onclose }: Props = $props();

  const list = new ProxyList();
  let kernelUp = $derived(store.kernelIsRunning());
  let locating = $state(false);
  let chosenGroup = $state<string | null>(null);
  let searchOpen = $state(false);
  let searchEl = $state<HTMLInputElement | undefined>(undefined);

  let groups = $derived(store.proxyGroups);
  let groupOptions = $derived(
    groups.map((group) => ({
      value: group.name,
      label: group.name === GLOBAL_GROUP ? 'GLOBAL · 通用' : group.name,
      meta: `${group.entry.all?.length ?? 0} 项`,
    })),
  );
  let activeGroup = $derived(groups.find((group) => group.name === (chosenGroup ?? focusGroup))
    ?? groups[0]);

  let nodeCount = $derived(standaloneNodeNames(store.proxyCatalog).length);

  async function toggleSearch(): Promise<void> {
    searchOpen = !searchOpen;
    if (!searchOpen) {
      list.filter = '';
      return;
    }
    await tick();
    searchEl?.focus();
  }

  $effect(() => {
    const ready = kernelUp || !!store.proxyPreview?.version;
    const sortMode = store.nodeSortMode;
    const groupName = activeGroup?.name;
    if (!ready || sortMode !== 'delay' || !groupName) return;
    untrack(() => store.ensureGroupDelaysForSort(groupName));
  });

  function locate(g: GroupView): void {
    locating = true;
    setTimeout(() => (locating = false), 360);
    void list.locate(g);
  }

</script>

<Drawer
  title="代理"
  subtitle={groups.length ? `${groups.length} 组 · ${nodeCount} 节点` : '策略组与节点'}
  scrollable={false}
  {onclose}
>
  {#snippet actions()}
    <button
      type="button"
      class={searchOpen ? 'on' : ''}
      title={searchOpen ? '收起搜索' : '搜索节点'}
      aria-label="搜索节点"
      aria-expanded={searchOpen}
      onclick={() => void toggleSearch()}
    >
      <Icon name={searchOpen ? 'x' : 'search'} size={15} />
    </button>
    <button
      type="button"
      title="刷新节点列表"
      aria-label="刷新节点列表"
      onclick={() => void list.reload()}
    >
      <Icon name="refresh" size={15} class={list.loading ? 'spin' : ''} />
    </button>
  {/snippet}

  {#if searchOpen}
    <div class="search-row">
      <Icon name="search" size={14} />
      <input
        bind:this={searchEl}
        placeholder="输入关键词即时筛选节点…"
        aria-label="筛选节点"
        bind:value={list.filter}
      />
      {#if list.filter}
        <button type="button" class="clear-btn" title="清空筛选" aria-label="清空筛选" onclick={() => (list.filter = '')}>
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>
  {/if}

  {#if !activeGroup}
    <div class="empty-card">
      <span class="empty-icon"><Icon name="layers" size={22} /></span>
      <strong>暂无策略组</strong>
      <span class="muted small">{store.proxyPreviewError ?? '导入订阅后可查看策略组和节点。'}</span>
    </div>
  {:else}
    <div class="controls-bar">
      <div class="control-field">
        <span class="control-label">策略组</span>
        <Select
          ariaLabel="选择策略组"
          value={activeGroup.name}
          options={groupOptions}
          onchange={(next) => {
            chosenGroup = next;
            list.filter = '';
          }}
        />
      </div>
      <div class="control-field">
        <span class="control-label">节点排序</span>
        <Select
          ariaLabel="节点排序"
          value={store.nodeSortMode}
          options={SORT_OPTIONS}
          onchange={(next) => store.setNodeSortMode(next as typeof store.nodeSortMode)}
        />
      </div>
    </div>
    {#if !kernelUp}
      <p class="hint">{store.proxyPreview?.missing_providers ? '订阅预览 · 部分远程节点暂无本地缓存' : '订阅预览 · 可直接测速，无需连接'}</p>
    {:else if activeGroup.name === GLOBAL_GROUP && store.ruleMode !== 'global'}
      <p class="hint">GLOBAL 的选择在全局模式下生效，出站模式可单独切换。</p>
    {/if}
    {#each [activeGroup] as g (g.name)}
      <section class="grp" class:focused={focusGroup === g.name} data-group={g.name}>
        <div class="grp-head">
          <div class="grp-toggle">
            <span class="g-badge" aria-hidden="true">{initialOf(g.name)}</span>
            <span class="g-text">
              <span class="g-line">
                <strong class="g-name ellipsis" title={g.name}>{g.name}</strong>
                <span class="badge g-type">{g.entry.type ?? 'Group'}</span>
              </span>
              <span class="muted small g-now ellipsis" title={`当前：${g.entry.now ?? '—'}`}>
                {#if g.entry.now}
                  {@const nowCode = detectCountryCode(g.entry.now)}
                  {#if nowCode}<Flag code={nowCode} size={13} shape="rect" />{/if}
                  <span class="ellipsis">当前：{stripFlagEmoji(g.entry.now)}</span>
                {:else}
                  {(g.entry.all?.length ?? 0) + ' 个成员'}
                {/if}
              </span>
            </span>
          </div>
          <div class="g-actions">
            <button
              type="button"
              class="round-btn"
              title="定位当前节点"
              aria-label={`定位 ${g.name} 的当前节点`}
              disabled={!g.entry.now}
              onclick={() => locate(g)}
            >
              <Icon name="target" size={15} class={locating ? 'pop-once' : ''} />
            </button>
            <button
              type="button"
              class="round-btn"
              title={store.testingProxyGroups[g.name] ? '测速中…' : '整组测速'}
              aria-label={`整组测速 ${g.name}`}
              disabled={!!store.testingProxyGroups[g.name]}
              onclick={() => store.testProxyGroup(g.name)}
            >
              <Icon name="zap" size={14} class={store.testingProxyGroups[g.name] ? 'spin' : ''} />
            </button>
          </div>
        </div>

        <ProxyNodes {list} group={g} drawer />
      </section>
    {/each}
  {/if}
</Drawer>
<style>
  .controls-bar {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 138px;
    gap: 10px;
    flex: none;
  }

  .control-field {
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
  }

  .control-label {
    font-size: calc(11px * var(--ui-scale));
    font-weight: 500;
    color: var(--muted);
    padding-left: 2px;
  }

  .search-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: none;
    min-height: 38px;
    padding: 0 8px 0 12px;
    background: var(--card-2);
    border: 1px solid transparent;
    border-radius: 999px;
    color: var(--muted);
    transition: border-color 0.14s ease, box-shadow 0.14s ease;
  }

  .search-row:focus-within {
    border-color: var(--primary-ring);
    box-shadow: 0 0 0 3px var(--primary-soft);
  }

  .search-row input {
    flex: 1;
    min-width: 0;
    border: none;
    background: transparent;
    padding: 8px 0;
    box-shadow: none;
  }

  .clear-btn {
    width: 24px;
    height: 24px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--muted);
    flex: none;
  }

  .clear-btn:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .empty-card {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    text-align: center;
    padding: 36px 16px;
    background: var(--card-2);
    border-radius: var(--radius-card);
  }

  .empty-card strong {
    font-size: calc(13px * var(--ui-scale));
    color: var(--text-strong);
  }

  .empty-icon {
    width: 46px;
    height: 46px;
    border-radius: 50%;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--card);
    color: var(--muted);
    margin-bottom: 2px;
  }

  /* ---- group card inside the drawer ---- */
  .grp {
    flex: 1;
    min-height: 0;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    background: var(--card-2);
    border: 1px solid var(--line);
    border-radius: var(--radius-card);
    padding: 10px;
    transition: border-color 0.18s ease, box-shadow 0.18s ease;
  }

  .grp.focused {
    border-color: var(--primary-ring);
    box-shadow: 0 0 0 1px var(--primary-soft);
  }

  .grp-head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    padding-bottom: 8px;
    border-bottom: 1px solid var(--line);
  }

  .grp-toggle {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 10px;
    padding: 2px 4px 2px 0;
    color: var(--text);
    text-align: left;
  }

  .g-badge {
    width: 34px;
    height: 34px;
    border-radius: 10px;
    background: var(--card);
    color: var(--text);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    font-size: calc(13px * var(--ui-scale));
    font-weight: 700;
    flex: none;
  }

  .g-text {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
    flex: 1;
  }

  .g-line {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .g-name {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    min-width: 0;
  }

  .g-type {
    flex: none;
    padding: 1px 7px;
    font-size: calc(10px * var(--ui-scale));
  }

  .g-now {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }

  .g-actions {
    display: flex;
    align-items: center;
    gap: 3px;
    flex: none;
  }

  .g-actions .round-btn {
    width: 30px;
    height: 30px;
    background: var(--card);
  }

  .g-actions .round-btn:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

</style>
