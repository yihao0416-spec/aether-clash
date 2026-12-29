<script lang="ts">
  import { onMount, tick } from 'svelte';
  import * as api from '../lib/ipc';
  import { store } from '../lib/store.svelte';
  import { formatBytes, formatDuration } from '../lib/format';
  import Icon from '../lib/Icon.svelte';
  import Flag from '../lib/Flag.svelte';
  import Select from '../lib/Select.svelte';
  import { detectCountryCode, stripFlagEmoji } from '../lib/flags';
  import { connectionMatcher, exitNodeName, formatChainText } from '../lib/outbound-chain';
  import { visibleRows, WINDOW_THRESHOLD } from '../lib/visible-rows';
  import type { ConnectionEntry, SystemConnection } from '../lib/ipc';

  const LOG_LEVEL_OPTIONS = [
    { value: 'all', label: '全部级别' },
    { value: 'error', label: 'Error' },
    { value: 'warning', label: 'Warning' },
    { value: 'info', label: 'Info' },
  ];

  let view = $state<'system' | 'kernel' | 'logs'>('system');
  let connFilter = $state('');
  let systemConnections = $state.raw<SystemConnection[]>([]);
  let systemConnectionError = $state<string | null>(null);
  let systemConnectionsLoading = $state(false);
  let refreshing = $state(false);
  let logPaused = $state(false);
  let logLevel = $state<'all' | 'error' | 'warning' | 'info'>('all');
  let logBox = $state<HTMLDivElement | undefined>(undefined);

  let kernelUp = $derived(store.kernelIsRunning());

  let filteredConns = $derived.by(() => {
    const q = connFilter.trim().toLowerCase();
    if (!q) return store.connections;
    return store.connections.filter((c) => {
      const m = c.metadata ?? {};
      return (
        (m.host ?? '').toLowerCase().includes(q) ||
        (m.destinationIP ?? '').toLowerCase().includes(q) ||
        (c.chains ?? []).join(' ').toLowerCase().includes(q) ||
        (c.rule ?? '').toLowerCase().includes(q)
      );
    });
  });

  let filteredLogs = $derived.by(() => {
    if (logLevel === 'all') return store.logs;
    return store.logs.filter((l) => l.level.toLowerCase().includes(logLevel));
  });

  let filteredSystemConnections = $derived.by(() => {
    const q = connFilter.trim().toLowerCase();
    if (!q) return systemConnections;
    return systemConnections.filter((c) =>
      [c.localIp, c.localPort, c.remoteIp, c.remotePort, c.processId, c.processName ?? '']
        .some((value) => String(value).toLowerCase().includes(q)),
    );
  });

  let kernelMatch = $derived(connectionMatcher(store.connections));

  let table = $state<HTMLDivElement>();
  let tableHeight = $state(600);
  let scrollTop = $state(0);
  let rowCount = $derived(view === 'system' ? filteredSystemConnections.length : filteredConns.length);
  let rowHeight = $derived(view === 'system' ? 60 : 46);
  let windowed = $derived(rowCount > WINDOW_THRESHOLD);
  let range = $derived(windowed ? visibleRows(rowCount, scrollTop, tableHeight, rowHeight) : { start: 0, end: rowCount });

  $effect(() => {
    // Both the query and the active tab start a new result set. Periodic
    // snapshots keep the same scroll position.
    void connFilter;
    if (table) table.scrollTop = 0;
    scrollTop = 0;
  });

  function endpoint(ip: string, port: number): string {
    return (ip.includes(':') ? '[' + ip + ']' : ip) + ':' + port;
  }

  let totalUp = $derived(store.connections.reduce((a, c) => a + (c.upload ?? 0), 0));
  let totalDown = $derived(store.connections.reduce((a, c) => a + (c.download ?? 0), 0));
  let errorCount = $derived(store.logs.filter((l) => l.level.toLowerCase().includes('error')).length);

  function connAge(c: ConnectionEntry): string {
    if (!c.start) return '—';
    const ms = Date.parse(c.start);
    if (Number.isNaN(ms)) return '—';
    return formatDuration((Date.now() - ms) / 1000);
  }

  function levelClass(level: string): string {
    const l = level.toLowerCase();
    if (l.includes('error')) return 'level-error';
    if (l.includes('warn')) return 'level-warning';
    if (l.includes('info')) return 'level-info';
    return 'level-debug';
  }

  function levelBadge(level: string): string {
    const l = level.toLowerCase();
    if (l.includes('error')) return 'bad';
    if (l.includes('warn')) return 'warn';
    if (l.includes('info')) return 'accent';
    return '';
  }

  async function refreshConnections(): Promise<void> {
    if (view === 'system') {
      if (systemConnectionsLoading) return;
      systemConnectionsLoading = true;
      try {
        [systemConnections] = await Promise.all([api.systemConnections(), store.refreshConnections()]);
        systemConnectionError = null;
      } catch (e) {
        systemConnectionError = e instanceof Error ? e.message : String(e);
        systemConnections = [];
      } finally {
        systemConnectionsLoading = false;
      }
      return;
    }
    if (view === 'kernel') await store.refreshConnections();
  }

  async function refreshLogs(): Promise<void> {
    await store.refreshLogs(200);
    await tick();
    if (!logPaused && logBox) {
      logBox.scrollTop = logBox.scrollHeight;
    }
  }

  async function disconnectAll(): Promise<void> {
    const ok = await store.runVoid('断开全部连接', () => api.closeConnections());
    if (ok) {
      store.notify('ok', '已断开全部连接');
      await refreshConnections();
    }
  }

  async function manualRefresh(): Promise<void> {
    if (refreshing) return;
    refreshing = true;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      await Promise.all([view === 'logs' ? refreshLogs() : refreshConnections(), minSpin]);
    } finally {
      refreshing = false;
    }
  }

  function switchView(next: 'system' | 'kernel' | 'logs'): void {
    view = next;
    if (next === 'logs') void refreshLogs();
    else void refreshConnections();
  }

  onMount(() => {
    void refreshConnections();
    void refreshLogs();
    const connTimer = setInterval(() => {
      if (view !== 'logs') void refreshConnections();
    }, 2000);
    const logTimer = setInterval(() => {
      if (kernelUp && !logPaused) void refreshLogs();
    }, 1500);
    return () => {
      clearInterval(connTimer);
      clearInterval(logTimer);
    };
  });
</script>

<div class="page">
  <header class="page-head">
    <h1>请求</h1>
    <div class="pills" role="tablist" aria-label="请求视图">
      <button
        type="button"
        role="tab"
        aria-selected={view === 'system'}
        class={view === 'system' ? 'active' : ''}
        onclick={() => switchView('system')}
      >
        本机 TCP
        <span class="badge small num">{systemConnections.length}</span>
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={view === 'kernel'}
        class={view === 'kernel' ? 'active' : ''}
        disabled={!kernelUp}
        onclick={() => switchView('kernel')}
      >
        内核连接
        <span class="badge small num">{store.connections.length}</span>
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={view === 'logs'}
        class={view === 'logs' ? 'active' : ''}
        onclick={() => switchView('logs')}
      >
        内核日志
        <span class="badge small num">{store.logs.length}</span>
        {#if errorCount}<span class="badge small bad num">{errorCount}</span>{/if}
      </button>
    </div>
    <span class="spacer"></span>
    {#if view === 'logs' && !kernelUp}
      <span class="badge soft-warn"><Icon name="alert" size={11} />内核未运行</span>
    {/if}
  </header>

  <section class="panel view-card">
    {#key view}
    <div class="view-pane">
    {#if view !== 'logs'}
      <div class="toolbar row wrap">
        <div class="stats">
          <span class="badge num">
            {#if kernelUp && view === 'kernel'}<span class="dot ok pulse"></span>{/if}
            <Icon name="plug" size={11} />{view === 'system' ? systemConnections.length : store.connections.length} 条
          </span>
          {#if view === 'kernel'}
            <span class="badge soft-accent num"><Icon name="upload" size={11} />{formatBytes(totalUp)}</span>
            <span class="badge soft-ok num"><Icon name="download" size={11} />{formatBytes(totalDown)}</span>
          {/if}
        </div>
        <span class="spacer"></span>
        <div class="search">
          <Icon name="search" size={14} />
          <input
            placeholder={view === 'system' ? '搜索进程 / IP / PID…' : '搜索主机 / IP / 规则…'}
            bind:value={connFilter}
            aria-label="搜索连接"
          />
          {#if connFilter}
            <button type="button" class="round-btn sm" title="清空搜索" aria-label="清空搜索" onclick={() => (connFilter = '')}>
              <Icon name="x" size={12} />
            </button>
          {/if}
        </div>
        <button
          type="button"
          class="sm"
          onclick={manualRefresh}
          disabled={systemConnectionsLoading || refreshing || (view === 'kernel' && !kernelUp)}
        >
          <Icon name="refresh" size={13} class={systemConnectionsLoading || refreshing ? 'spin' : ''} />刷新
        </button>
        {#if view === 'kernel'}
          <button type="button" class="danger sm" onclick={disconnectAll} disabled={!kernelUp || !store.connections.length}>
            <Icon name="x" size={13} />断开全部
          </button>
        {/if}
      </div>

      {#if view === 'system' && systemConnectionError}
        <p class="empty err">读取本机 TCP 连接失败：{systemConnectionError}</p>
      {:else if view === 'system' && !filteredSystemConnections.length}
        <p class="empty">{systemConnectionsLoading ? '正在读取本机 TCP 连接…' : systemConnections.length ? '没有匹配的 TCP 连接。' : '当前没有已建立的 TCP 连接。'}</p>
      {:else if view === 'kernel' && !kernelUp}
        <p class="empty">内核未运行。</p>
      {:else if !rowCount}
        <p class="empty">{store.connections.length ? '没有匹配的连接。' : '当前没有活动连接。'}</p>
      {:else}
        <div class="table-wrap scroll" bind:this={table} bind:clientHeight={tableHeight}
          onscroll={(event) => (scrollTop = event.currentTarget.scrollTop)}>
          <table class:windowed class:system={view === 'system'} aria-rowcount={rowCount + 1}
            style:--row-height={rowHeight + 'px'}>
            <thead>
              <tr>
                {#each view === 'system' ? ['进程', '目标', '协议', '本机端点', '规则 / 出口', '流量', '来源'] : ['主机', '规则', '链路', '上行', '下行', '时长'] as heading}
                  <th>{heading}</th>
                {/each}
              </tr>
            </thead>
            <tbody>
              {#if range.start}
                <tr aria-hidden="true" style:height={range.start * rowHeight + 'px'}></tr>
              {/if}
              {#if view === 'system'}
                {#each filteredSystemConnections.slice(range.start, range.end) as connection, index (range.start + index)}
                  {@const matched = kernelMatch(connection)}
                  {@const route = formatChainText(matched?.chains) || (matched ? '内核连接' : '未进入内核')}
                  {@const remote = endpoint(connection.remoteIp, connection.remotePort)}
                  {@const local = endpoint(connection.localIp, connection.localPort)}
                  <tr aria-rowindex={range.start + index + 2}>
                    <td title={connection.processName}>
                      <div class="proc-cell">
                        <strong>{connection.processName ?? 'PID ' + connection.processId}</strong>
                        <span class="muted small num">PID {connection.processId}</span>
                      </div>
                    </td>
                    <td class="host mono" title={remote}>{remote}</td>
                    <td><span class="badge small">{connection.protocol ?? 'TCP'}</span></td>
                    <td class="host mono" title={local}>{local}</td>
                    <td class="rule-cell">
                      {#if matched?.rule}<span class="badge small">{matched.rule}</span>{/if}
                      <span class="muted small ellipsis" title={route}>{route}</span>
                    </td>
                    <td class="num">{matched ? formatBytes((matched.upload ?? 0) + (matched.download ?? 0)) : '—'}</td>
                    <td class="muted small source-cell">{matched ? 'mihomo / Windows TCP' : (connection.source ?? 'Windows TCP')}</td>
                  </tr>
                {/each}
              {:else}
                {#each filteredConns.slice(range.start, range.end) as c, index (range.start + index)}
                  <tr aria-rowindex={range.start + index + 2}>
                    <td class="host" title={c.metadata?.destinationIP ?? ''}>
                      <span class="host-name">{c.metadata?.host || c.metadata?.destinationIP || '—'}</span>
                      <span class="muted mono">:{c.metadata?.destinationPort ?? ''}</span>
                    </td>
                    <td class="rule-cell" title={`${c.rule ?? ''}${c.rulePayload ? ' ' + c.rulePayload : ''}`}>
                      {#if c.rule}<span class="badge small">{c.rule}</span>{/if}
                      {#if c.rulePayload}<span class="muted small ellipsis">{c.rulePayload}</span>{/if}
                    </td>
                    <td class="chain mono">
                      {#if c.chains?.length}
                        {@const leaf = exitNodeName(c.chains) ?? ''}
                        {@const flagCode = detectCountryCode(leaf)}
                        <span class="exit-chain">
                          {#if flagCode}<Flag code={flagCode} size={13} shape="rect" />{/if}
                          <span class="ellipsis" title={formatChainText(c.chains)}>{[...c.chains].reverse().map((ch) => stripFlagEmoji(ch)).join(' → ')}</span>
                        </span>
                      {:else}
                        —
                      {/if}
                    </td>
                    <td class="num">{formatBytes(c.upload ?? 0)}</td>
                    <td class="num">{formatBytes(c.download ?? 0)}</td>
                    <td class="num">{connAge(c)}</td>
                  </tr>
                {/each}
              {/if}
              {#if range.end < rowCount}
                <tr aria-hidden="true" style:height={(rowCount - range.end) * rowHeight + 'px'}></tr>
              {/if}
            </tbody>
          </table>
        </div>
      {/if}
    {:else}
      <div class="toolbar row wrap">
        <span class="muted small">已脱敏 · 最近 {filteredLogs.length} 条</span>
        <span class="spacer"></span>
        <div class="level-select">
          <Select
            ariaLabel="日志级别"
            size="sm"
            value={logLevel}
            options={LOG_LEVEL_OPTIONS}
            onchange={(next) => (logLevel = next as typeof logLevel)}
          />
        </div>
        <button type="button" class="sm" class:active={logPaused} onclick={() => (logPaused = !logPaused)}>
          <Icon name={logPaused ? 'play' : 'pause'} size={13} />{logPaused ? '继续滚动' : '暂停滚动'}
        </button>
        <button type="button" class="sm" onclick={manualRefresh} disabled={!kernelUp || refreshing}>
          <Icon name="refresh" size={13} class={refreshing ? 'spin' : ''} />刷新
        </button>
      </div>

      {#if !kernelUp}
        <p class="empty">内核未运行。</p>
      {:else if !filteredLogs.length}
        <p class="empty">暂无日志。</p>
      {:else}
        <div class="logbox scroll mono" bind:this={logBox}>
          {#each filteredLogs as l, i (i)}
            <div class="logline {levelClass(l.level)}">
              <span class="badge small {levelBadge(l.level)}">{l.level || 'log'}</span>
              <span class="payload">{l.payload}</span>
            </div>
          {/each}
        </div>
      {/if}
    {/if}
    </div>
    {/key}
  </section>
</div>

<style>
  .view-card {
    display: flex;
    flex-direction: column;
    gap: 12px;
    flex: 1 1 auto;
    min-height: 0;
    padding: 14px 16px 16px;
  }

  .view-pane {
    display: flex;
    flex-direction: column;
    gap: 12px;
    flex: 1 1 auto;
    min-height: 0;
    animation: card-enter 0.2s var(--ease-spring) backwards;
  }

  .toolbar {
    gap: 8px;
  }

  .toolbar > :global(button.sm) {
    height: 32px;
  }

  .stats {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 32px;
    background: var(--card-2);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 0 8px 0 12px;
    min-width: 220px;
    color: var(--muted);
    transition: border-color 0.14s ease, box-shadow 0.14s ease;
  }

  .search input {
    border: none;
    background: transparent;
    padding: 0;
    height: 100%;
    flex: 1;
    box-shadow: none;
    min-width: 0;
    font-size: calc(12px * var(--ui-scale));
  }

  .search:focus-within {
    border-color: var(--primary-ring);
    box-shadow: 0 0 0 3px var(--primary-soft);
  }

  .level-select {
    width: 118px;
  }

  .proc-cell {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .proc-cell strong {
    font-weight: 600;
    color: var(--text-strong);
    max-width: 180px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .table-wrap {
    max-height: calc(100vh - 210px);
    min-height: 340px;
    border: none;
    border-radius: var(--radius-inner);
    overflow-y: scroll;
    overflow-anchor: none;
    scrollbar-gutter: stable;
  }

  .windowed {
    table-layout: fixed;
    min-width: 760px;
  }

  .windowed.system { min-width: 1020px; }
  .windowed.system th:nth-child(3) { width: 76px; }
  .windowed.system th:nth-child(6) { width: 112px; }
  .windowed:not(.system) th:nth-child(n + 4) { width: 108px; }
  .windowed tbody tr[aria-rowindex] { height: var(--row-height); }
  .windowed td {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .table-wrap :global(th),
  .table-wrap :global(td) {
    padding: 9px 12px;
  }

  .table-wrap :global(th),
  .table-wrap :global(td.num),
  .source-cell {
    white-space: nowrap;
  }

  .rule-cell {
    max-width: 220px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .rule-cell .badge {
    margin-right: 4px;
    vertical-align: middle;
  }

  .rule-cell .ellipsis {
    display: inline-block;
    max-width: 150px;
    vertical-align: middle;
  }

  .exit-chain {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    max-width: 100%;
    min-width: 0;
  }

  .host {
    max-width: 240px;
    white-space: nowrap;
  }

  .host-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 170px;
    display: inline-block;
    vertical-align: bottom;
  }

  .chain {
    max-width: 260px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted);
  }

  /* Terminal surface stays dark in both schemes on purpose (log level colours
     are tuned for it); only the border follows the theme border setting. */
  .logbox {
    height: calc(100vh - 210px);
    min-height: 360px;
    background: #12141b;
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-inner);
    padding: 12px 14px;
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.75;
    overflow-y: scroll;
    scrollbar-gutter: stable;
    color: #e2e8f0;
  }

  :global(html[data-theme='light']) .logbox {
    background: #181b24;
  }

  .logline {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 2px 0;
    white-space: pre-wrap;
    word-break: break-all;
  }

  .logline .badge {
    flex: none;
    margin-top: 1px;
    text-transform: uppercase;
    font-size: calc(10px * var(--ui-scale));
    letter-spacing: 0.03em;
  }

  .payload {
    min-width: 0;
  }

  /* The terminal panel is always dark, so pin its level colours. */
  .logbox .level-error { color: #fda4af; }
  .logbox .level-warning { color: #fcd34d; }
  .logbox .level-info { color: #93c5fd; }
  .logbox .level-debug { color: #94a3b8; }
</style>
