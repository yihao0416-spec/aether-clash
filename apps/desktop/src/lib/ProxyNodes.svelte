<script lang="ts">
  import { delayClass } from './format';
  import { detectCountryCode, stripFlagEmoji } from './flags';
  import {
    GLOBAL_GROUP, SPECIAL_TYPES, isGroupEntry, selectedProxyMember, sortProxyMembers,
    visibleMember, type GroupView,
  } from './outbound';
  import type { ProxyList } from './proxy-list.svelte';
  import { store } from './store.svelte';
  import { gridWindow, WINDOW_THRESHOLD } from './visible-rows';
  import Flag from './Flag.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    list: ProxyList;
    group?: GroupView;
    standalone?: string[];
    drawer?: boolean;
  }

  let { list, group, standalone = [], drawer = false }: Props = $props();
  let proxies = $derived(store.proxyCatalog);
  let running = $derived(store.kernelIsRunning());
  let active = $derived(running && (group?.name !== GLOBAL_GROUP || store.ruleMode === 'global'));
  let selectedName = $derived(group ? group.entry.now : running ? store.outbound.node : null);
  let members = $derived.by(() => {
    if (!group) return standalone;
    const { name, entry } = group;
    const map = proxies;
    const query = list.query;
    const names = (entry.all ?? []).filter((member) => visibleMember(map, name, member, query));
    const selected = active ? selectedProxyMember(map, name) : null;
    const mode = store.nodeSortMode;
    return sortProxyMembers(names, mode, mode === 'delay' ? store.proxyDelays : undefined, selected);
  });

  // A fixed two-line track lets CSS reserve the entire scroll range without
  // mounting every card. Small groups keep their natural row heights.
  const rowHeight = 84;
  let grid: HTMLDivElement;
  let columns = $state(1);
  let height = $state(420);
  let top = $state(0);
  let focused = $state<number | null>(null);
  let windowed = $derived(members.length > WINDOW_THRESHOLD);
  let gap = $derived(drawer ? 7 : 8);
  let layout = $derived(gridWindow(members.length, columns, top, height, rowHeight, gap, focused));

  $effect(() => {
    void list.query;
    grid.scrollTop = 0;
    top = 0;
  });

  $effect(() => {
    if (!windowed) return;
    function measure() {
      columns = getComputedStyle(grid).gridTemplateColumns.split(' ').length;
      height = grid.clientHeight;
      top = grid.scrollTop;
    }
    const observer = new ResizeObserver(measure);
    observer.observe(grid);
    measure();
    return () => observer.disconnect();
  });

  $effect(() => {
    if (!group || !windowed) return;
    const name = group.name;
    list.reveal.set(name, (member) => {
      const index = members.indexOf(member);
      if (index < 0) return;
      const offset = Math.floor(index / columns) * (rowHeight + gap);
      if (offset >= top && offset + rowHeight <= top + height) return;
      grid.scrollTop = offset;
      top = grid.scrollTop;
    });
    return () => { list.reveal.delete(name); };
  });

  async function pick(name: string): Promise<void> {
    if (!group || !running) return;
    const result = await store.pickAndRouteProxy(group.name, name);
    if (result.status === 'confirmed') {
      store.notify(result.matches ? 'ok' : 'err', result.message ?? `${group.name} → ${name}`);
    } else if (result.status === 'unconfirmed') {
      store.notify('info', result.message ?? '切换请求已提交，暂时无法确认结果');
    }
  }
</script>

<div
  class="nodes"
  class:drawer
  class:all-nodes={!group}
  role="list"
  bind:this={grid}
  style:grid-template-rows={layout.template}
  onscroll={() => (top = grid.scrollTop)}
  onfocusout={(event) => {
    if (!(event.relatedTarget instanceof Node && grid.contains(event.relatedTarget))) focused = null;
  }}
>
  {#each layout.cells as { index, row, column } (index)}
    {@const member = members[index]}
    {@const entry = proxies[member]}
    {@const isGroup = isGroupEntry(entry)}
    {@const real = !isGroup && !SPECIAL_TYPES.has(entry?.type ?? '')}
    {@const selected = selectedName === member}
    {@const title = member + (selected ? '（当前）' : '')}
    {@const proto = entry?.type?.trim() || '节点'}
    {@const code = real ? detectCountryCode(member) : null}
    <div
      class="node"
      role="listitem"
      aria-posinset={index + 1}
      aria-setsize={members.length}
      style:grid-row={row}
      style:grid-column={column}
      onfocusin={() => (focused = index)}
      class:static={!group}
      class:selected
      class:selected-glow={active && selected}
      class:flash={group && list.flash === member}
      data-member={group ? member : undefined}
    >
      {#snippet label()}
        <span class="node-top">
          <span class="node-name">
            {#if code}<Flag {code} size={15} shape="rect" class="node-flag" />{/if}
            {real ? stripFlagEmoji(member) : member}
          </span>
          {#if group && selected}<span class="tick"><Icon name="check" size={12} /></span>{/if}
        </span>
      {/snippet}
      {#if group}
        <button type="button" class="node-pick" disabled={!running} onclick={() => pick(member)} {title}>
          {@render label()}
        </button>
      {:else}
        <div class="node-pick static">{@render label()}</div>
      {/if}
      <div class="node-foot">
        {#if group}
          <button type="button" class="node-proto-btn" disabled={!running} onclick={() => pick(member)} {title}>
            <span class="node-proto">{proto}</span>
          </button>
        {:else}
          <span class="node-proto">{proto}</span>
        {/if}
        {#if real}
          {@const ms = store.proxyDelays[member]}
          {@const testing = list.testing.has(member)}
          {@const delay = ms < 0 ? '超时' : `${ms} ms`}
          <span class="node-actions">
            <button
              type="button"
              class="node-bw"
              title="独立通道带宽测速（不切换当前节点）"
              aria-label={`带宽测速 ${member}`}
              onclick={() =>
                store.openDrawer({
                  kind: 'speedtest',
                  targetKind: 'node',
                  nodeName: member,
                  profileId: running ? null : store.proxyPreviewId,
                })}
            >
              <Icon name="gauge" size={12} />
            </button>
            <button
              type="button"
              class="node-test {ms < 0 ? 'delay-bad' : delayClass(ms)}"
              title={ms === undefined ? '单节点测速' : `${delay} · 点击重新测速`}
              aria-label={ms === undefined ? `测速 ${member}` : `${member} 延迟 ${delay}，点击重新测速`}
              disabled={testing || list.testingAll}
              onclick={() => list.test([member])}
            >
              {#if testing}
                <Icon name="refresh" size={12} class="spin" />
              {:else if ms === undefined}
                <Icon name="zap" size={13} />
              {:else}
                <span class="num">{delay}</span>
              {/if}
            </button>
          </span>
        {:else if isGroup}
          <span class="node-kind">策略组</span>
        {/if}
      </div>
    </div>
  {:else}
    <p class="hint" style="margin:4px 0 0; grid-column: 1 / -1">该策略组没有匹配的节点。</p>
  {/each}
</div>

<style>
  .nodes {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(178px, 1fr));
    grid-auto-rows: max-content;
    gap: 8px;
    margin-top: 9px;
    max-height: 356px;
    overflow-y: auto;
    overflow-anchor: none;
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

  .nodes.drawer {
    max-height: none;
    animation: none;
    flex: 1;
    min-height: 0;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 7px;
    align-content: start;
    margin-top: 10px;
    overflow-y: scroll;
    overscroll-behavior: contain;
  }

  .drawer .node:not(.selected):not(:hover) {
    background: var(--card);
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

  .node-actions {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 1px;
  }

  .node-bw {
    flex: none;
    width: 22px;
    height: 22px;
    padding: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--muted);
    opacity: 0.72;
    cursor: pointer;
    transition: opacity 0.14s ease, color 0.14s ease, background 0.14s ease;
  }

  .node:hover .node-bw,
  .node-bw:focus-visible {
    opacity: 1;
  }

  .node-bw:hover:not(:disabled) {
    color: var(--primary);
    background: var(--primary-soft);
    opacity: 1;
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

  @media (max-width: 420px) {
    .nodes.drawer {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
