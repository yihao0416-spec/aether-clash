<script lang="ts">
  import { onMount } from 'svelte';
  import * as api from '../lib/ipc';
  import { store } from '../lib/store.svelte';
  import { formatBytes, formatDuration } from '../lib/format';
  import Icon from '../lib/Icon.svelte';
  import type { ConnectionEntry } from '../lib/ipc';

  let sub = $state<'conns' | 'logs'>('conns');
  let connFilter = $state('');
  let logPaused = $state(false);
  let logLevel = $state<'all' | 'error' | 'warning' | 'info'>('all');
  let logBox = $state<HTMLDivElement | undefined>(undefined);

  let kernelUp = $derived(
    store.status?.kernel_state === 'running' || store.status?.kernel_state === 'verifying',
  );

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
    if (!kernelUp) {
      store.connections = [];
      return;
    }
    await store.refreshConnections();
  }

  async function refreshLogs(): Promise<void> {
    if (!kernelUp) {
      store.logs = [];
      return;
    }
    await store.refreshLogs(200);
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

  onMount(() => {
    void refreshConnections();
    void refreshLogs();
    const connTimer = setInterval(() => {
      if (kernelUp) void refreshConnections();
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
    <div class="pills" role="tablist" aria-label="连接与日志">
      <button type="button" role="tab" aria-selected={sub === 'conns'} class={sub === 'conns' ? 'active' : ''} onclick={() => (sub = 'conns')}>
        活跃连接
        <span class="badge small">{store.connections.length}</span>
      </button>
      <button type="button" role="tab" aria-selected={sub === 'logs'} class={sub === 'logs' ? 'active' : ''} onclick={() => (sub = 'logs')}>
        内核日志
        <span class="badge small">{store.logs.length}</span>
        {#if errorCount}<span class="badge small bad">{errorCount}</span>{/if}
      </button>
    </div>
    <span class="spacer"></span>
    {#if !kernelUp}
      <span class="badge warn"><Icon name="alert" size={11} />内核未运行</span>
    {/if}
  </header>

  {#if sub === 'conns'}
    <section class="panel">
      <div class="row wrap">
        <div class="stats">
          <span class="badge"><Icon name="plug" size={11} />{store.connections.length} 条</span>
          <span class="badge accent"><Icon name="upload" size={11} />{formatBytes(totalUp)}</span>
          <span class="badge ok"><Icon name="download" size={11} />{formatBytes(totalDown)}</span>
        </div>
        <span class="spacer"></span>
        <div class="search">
          <Icon name="search" size={14} />
          <input placeholder="搜索主机 / IP / 规则…" bind:value={connFilter} aria-label="搜索连接" />
        </div>
        <button type="button" onclick={refreshConnections} disabled={!kernelUp}>
          <Icon name="refresh" size={14} />刷新
        </button>
        <button type="button" class="danger" onclick={disconnectAll} disabled={!kernelUp || !store.connections.length}>
          <Icon name="x" size={14} />断开全部
        </button>
      </div>

      {#if !kernelUp}
        <p class="empty">内核未运行。</p>
      {:else if !filteredConns.length}
        <p class="empty">{store.connections.length ? '没有匹配的连接。' : '当前没有活动连接。'}</p>
      {:else}
        <div class="scroll table-wrap">
          <table>
            <thead>
              <tr>
                <th>主机</th>
                <th>规则</th>
                <th>链路</th>
                <th>上行</th>
                <th>下行</th>
                <th>时长</th>
              </tr>
            </thead>
            <tbody>
              {#each filteredConns as c (c.id)}
                <tr>
                  <td class="host" title={c.metadata?.destinationIP ?? ''}>
                    <span class="host-name">{c.metadata?.host || c.metadata?.destinationIP || '—'}</span>
                    <span class="muted mono">:{c.metadata?.destinationPort ?? ''}</span>
                  </td>
                  <td>
                    {#if c.rule}<span class="badge small">{c.rule}</span>{/if}
                    {#if c.rulePayload}<span class="muted small"> {c.rulePayload}</span>{/if}
                  </td>
                  <td class="chain mono">{(c.chains ?? []).join(' ← ') || '—'}</td>
                  <td class="num">{formatBytes(c.upload ?? 0)}</td>
                  <td class="num">{formatBytes(c.download ?? 0)}</td>
                  <td class="num">{connAge(c)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
    </section>
  {:else}
    <section class="panel">
      <div class="row wrap">
        <span class="muted small">已脱敏 · 最近 {filteredLogs.length} 条</span>
        <span class="spacer"></span>
        <select bind:value={logLevel} aria-label="日志级别">
          <option value="all">全部级别</option>
          <option value="error">error</option>
          <option value="warning">warning</option>
          <option value="info">info</option>
        </select>
        <button type="button" class:active={logPaused} onclick={() => (logPaused = !logPaused)}>
          <Icon name={logPaused ? 'play' : 'pause'} size={13} />{logPaused ? '继续滚动' : '暂停滚动'}
        </button>
        <button type="button" onclick={refreshLogs} disabled={!kernelUp}>
          <Icon name="refresh" size={14} />刷新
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
    </section>
  {/if}
</div>

<style>
  .stats {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 7px;
    background: var(--panel-2);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    padding: 0 10px;
    min-width: 200px;
    color: var(--muted);
  }

  .search input {
    border: none;
    background: transparent;
    padding: 7px 0;
    flex: 1;
    box-shadow: none;
    min-width: 0;
  }

  .search:focus-within {
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-soft);
  }

  .table-wrap {
    max-height: 440px;
    margin-top: 12px;
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-sm);
  }

  .host {
    max-width: 240px;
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
    margin-top: 12px;
    height: 460px;
    background: #05080f;
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-sm);
    padding: 10px 12px;
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.75;
    overflow-y: auto;
    color: #e2e8f0;
  }

  .logline {
    display: flex;
    align-items: flex-start;
    gap: 8px;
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
