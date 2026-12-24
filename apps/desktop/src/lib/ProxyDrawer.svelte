<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import * as api from './ipc';
  import { DELAY_TIMEOUT_MS } from './ipc';
  import { store } from './store.svelte';
  import { delayClass, initialOf } from './format';
  import { GLOBAL_GROUP, SPECIAL_TYPES, isGroupEntry, orderedProxyGroups, selectedProxyMember, sortProxyMembers } from './outbound';
  import Icon from './Icon.svelte';
  import Flag from './Flag.svelte';
  import Drawer from './Drawer.svelte';
  import Select from './Select.svelte';
  import { detectCountryCode, stripFlagEmoji } from './flags';
  import type { ProxyEntry } from './ipc';

  interface Props {
    focusGroup?: string | null;
    onclose: () => void;
  }
  let { focusGroup = null, onclose }: Props = $props();

  const TEST_URL = 'https://www.gstatic.com/generate_204';

  let proxies = $derived(store.proxyCatalog);
  let kernelUp = $derived(
    store.status?.kernel_state === 'running' || store.status?.kernel_state === 'verifying',
  );

  let delays = $derived(store.proxyDelays);
  let testingNodes = $state<Record<string, boolean>>({});
  let refreshing = $state(false);
  let locating = $state(false);
  let chosenGroup = $state<string | null>(null);
  let flash = $state<string | null>(null);
  let flashTimer: ReturnType<typeof setTimeout> | null = null;
  let searchOpen = $state(false);
  let filter = $state('');
  let searchEl = $state<HTMLInputElement | undefined>(undefined);

  let query = $derived(filter.trim().toLowerCase());
  let hasFilter = $derived(query.length > 0);

  interface GroupView {
    name: string;
    entry: ProxyEntry;
  }

  let groups = $derived(orderedProxyGroups(proxies));
  let groupOptions = $derived(
    groups.map((group) => ({
      value: group.name,
      label: group.name === GLOBAL_GROUP ? 'GLOBAL · 通用' : group.name,
      meta: `${group.entry.all?.length ?? 0} 项`,
    })),
  );
  const SORT_OPTIONS = [
    { value: 'default', label: '默认排序' },
    { value: 'delay', label: '延迟优先' },
    { value: 'region', label: '地区 A-Z' },
  ];
  let activeGroup = $derived(groups.find((group) => group.name === (chosenGroup ?? focusGroup))
    ?? groups[0]);

  let nodeCount = $derived(
    Object.values(proxies).filter((e) => e.type && !isGroupEntry(e) && !SPECIAL_TYPES.has(e.type))
      .length,
  );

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

  async function toggleSearch(): Promise<void> {
    searchOpen = !searchOpen;
    if (!searchOpen) {
      filter = '';
      return;
    }
    await tick();
    searchEl?.focus();
  }

  function setNodeTesting(name: string, on: boolean): void {
    const next = { ...testingNodes };
    if (on) next[name] = true;
    else delete next[name];
    testingNodes = next;
  }

  async function pick(group: string, name: string): Promise<void> {
    // Readback is retried on transient failure and guarded by sequence +
    // session, so a late answer can never overwrite a newer choice or toast.
    const result = await store.proxySwitch.pick(group, name);
    if (result.status === 'stale' || result.status === 'failed') return;
    if (result.map) store.applyProxies(result.map);
    if (result.status === 'confirmed') {
      if (result.matches && group === GLOBAL_GROUP && store.ruleMode !== 'global') {
        await store.setRuleMode('global');
      } else if (result.matches) store.notify('ok', `${group} → ${name}`);
      else store.notify('err', `切换未生效：${group} 当前为「${result.actual}」`);
    } else {
      store.notify('info', '切换请求已提交，暂时无法确认结果');
    }
    void store.refreshEgress();
    if (!result.map) void store.refreshProxies();
  }

  $effect(() => {
    const up = kernelUp;
    const sortMode = store.nodeSortMode;
    const groupName = activeGroup?.name;
    if (!up || sortMode !== 'delay' || !groupName) return;
    untrack(() => store.ensureGroupDelaysForSort(groupName));
  });

  async function refreshList(): Promise<void> {
    if (refreshing) return;
    refreshing = true;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      await Promise.all([store.refreshProxies(), minSpin]);
    } finally {
      refreshing = false;
    }
  }

  async function testOne(name: string): Promise<void> {
    if (testingNodes[name]) return;
    setNodeTesting(name, true);
    try {
      const ms = await api.proxyDelay(name, TEST_URL, DELAY_TIMEOUT_MS);
      store.setProxyDelay(name, ms);
    } catch {
      store.setProxyDelay(name, -1);
    } finally {
      setNodeTesting(name, false);
    }
  }

  async function testGroup(group: string): Promise<void> {
    await store.testProxyGroup(group);
  }

  /** Open the group, scroll its selected node into view and flash it. */
  async function locate(g: GroupView): Promise<void> {
    const current = g.entry.now;
    if (!current) return;
    locating = true;
    setTimeout(() => (locating = false), 360);
    // A filter that hides the current node must not make 定位 silently do
    // nothing: drop the conflicting query, then reveal and flash the node.
    if (hasFilter && !current.toLowerCase().includes(query)) filter = '';
    if (flashTimer) clearTimeout(flashTimer);
    flash = current;
    await tick();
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

  onMount(() => {
    void store.refreshProxies();
    return () => {
      if (flashTimer) clearTimeout(flashTimer);
    };
  });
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
      onclick={() => void refreshList()}
    >
      <Icon name="refresh" size={15} class={refreshing ? 'spin' : ''} />
    </button>
  {/snippet}

  {#if searchOpen}
    <div class="search-row">
      <Icon name="search" size={14} />
      <input
        bind:this={searchEl}
        placeholder="输入关键词即时筛选节点…"
        aria-label="筛选节点"
        bind:value={filter}
      />
      {#if filter}
        <button type="button" class="clear-btn" title="清空筛选" aria-label="清空筛选" onclick={() => (filter = '')}>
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
            filter = '';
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
      <p class="hint">{store.proxyPreview?.missing_providers ? '订阅预览 · 部分远程节点暂无本地缓存' : '订阅预览'}</p>
    {:else if activeGroup.name === GLOBAL_GROUP && store.ruleMode !== 'global'}
      <p class="hint">选择节点后切换为全局模式。</p>
    {/if}
    {#each [activeGroup] as g (g.name)}
      {@const members = groupMembers(g)}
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
              disabled={!kernelUp || !!store.testingProxyGroups[g.name]}
              onclick={() => testGroup(g.name)}
            >
              <Icon name="zap" size={14} class={store.testingProxyGroups[g.name] ? 'spin' : ''} />
            </button>
          </div>
        </div>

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
                  onclick={() => void pick(g.name, member)}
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
                    onclick={() => void pick(g.name, member)}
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
                      disabled={!kernelUp || testingThis}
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
    box-shadow: var(--glow);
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

  /* ---- 2-column node cards (p6) ---- */
  .nodes {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    grid-auto-rows: max-content;
    gap: 7px;
    align-content: start;
    margin-top: 10px;
    padding: 1px 2px 2px 1px;
    overflow-y: scroll;
    scrollbar-gutter: stable;
    overscroll-behavior: contain;
  }

  .node {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 68px;
    background: var(--card);
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-inner);
    overflow: hidden;
    transition: background 0.14s ease, border-color 0.14s ease, box-shadow 0.16s ease;
  }

  .node:hover {
    background: var(--card-hover);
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

  .node.selected-glow {
    border-color: var(--primary);
    box-shadow: 0 0 0 1px var(--primary-ring);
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

  .node:not(.selected):hover .node-name {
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

  .node-proto {
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 500;
    color: var(--muted);
    letter-spacing: 0.01em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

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

  @media (max-width: 420px) {
    .nodes {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
