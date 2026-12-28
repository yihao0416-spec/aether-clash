<script lang="ts">
  import { onMount } from 'svelte';
  import Drawer from './Drawer.svelte';
  import Icon from './Icon.svelte';
  import { store } from './store.svelte';
  import * as api from './ipc';
  import { formatBytes, formatDuration, splitBytes } from './format';

  interface Props {
    onclose: () => void;
  }

  let { onclose }: Props = $props();

  let diagOpen = $state(false);
  let cleaning = $state(false);
  let hoverIdx = $state<number | null>(null);

  let kernelRunning = $derived(store.kernelIsRunning());
  let appMem = $derived(store.metrics?.app_memory_bytes ?? 0);
  let kernelMem = $derived(kernelRunning ? (store.metrics?.kernel_memory_bytes ?? 0) : 0);
  let totalMem = $derived(appMem + kernelMem);
  let totalParts = $derived(totalMem > 0 ? splitBytes(totalMem) : { value: '—', unit: '' });
  let appPct = $derived(totalMem > 0 ? Math.round((appMem / totalMem) * 100) : 0);
  let kernelPct = $derived(totalMem > 0 ? Math.max(0, 100 - appPct) : 0);

  let history = $derived(store.memoryHistory);
  let peakMem = $derived(
    history.length ? Math.max(...history.map((s) => s.total), totalMem, 1) : Math.max(totalMem, 1),
  );
  let minMem = $derived(
    history.length ? Math.min(...history.map((s) => s.total)) : totalMem,
  );
  let ceilingMem = $derived(Math.max(peakMem * 1.16, 64 * 1024 * 1024));

  const W = 400;
  const H = 104;
  const PAD_TOP = 14;
  const PAD_BOT = 10;

  let points = $derived.by(() => {
    const src = history.length
      ? history
      : [{ ts: Date.now(), app: appMem, kernel: kernelMem, total: totalMem }];
    const n = src.length;
    const spanY = H - PAD_TOP - PAD_BOT;
    return src.map((sample, i) => {
      const x = n <= 1 ? W : (i / (n - 1)) * W;
      const ratio = ceilingMem > 0 ? Math.min(1, Math.max(0, sample.total / ceilingMem)) : 0;
      const y = H - PAD_BOT - ratio * spanY;
      return { x, y, sample };
    });
  });

  function smoothPath(pts: { x: number; y: number }[]): string {
    if (!pts.length) return '';
    if (pts.length === 1) {
      return `M0,${pts[0].y.toFixed(1)} L${W},${pts[0].y.toFixed(1)}`;
    }
    let d = `M${pts[0].x.toFixed(1)},${pts[0].y.toFixed(1)}`;
    for (let i = 1; i < pts.length; i += 1) {
      const prev = pts[i - 1];
      const cur = pts[i];
      const cx = (prev.x + cur.x) / 2;
      d += ` C${cx.toFixed(1)},${prev.y.toFixed(1)} ${cx.toFixed(1)},${cur.y.toFixed(1)} ${cur.x.toFixed(1)},${cur.y.toFixed(1)}`;
    }
    return d;
  }

  let linePath = $derived(smoothPath(points));
  let areaPath = $derived.by(() => {
    if (!linePath || !points.length) return '';
    const startX = points.length === 1 ? 0 : points[0].x;
    const endX = points[points.length - 1].x;
    return `${linePath} L${endX.toFixed(1)},${H} L${startX.toFixed(1)},${H} Z`;
  });
  let lastPt = $derived(points[points.length - 1] ?? null);
  let activeHover = $derived(
    hoverIdx !== null && points[hoverIdx] ? points[hoverIdx] : null,
  );
  let peakY = $derived.by(() => {
    const spanY = H - PAD_TOP - PAD_BOT;
    const ratio = ceilingMem > 0 ? Math.min(1, Math.max(0, peakMem / ceilingMem)) : 0;
    return H - PAD_BOT - ratio * spanY;
  });

  let spanLabel = $derived.by(() => {
    if (history.length < 2) return '刚刚';
    const secs = Math.max(1, Math.round((history[history.length - 1].ts - history[0].ts) / 1000));
    if (secs >= 60) {
      const mins = Math.round(secs / 60);
      return `${mins} 分钟前`;
    }
    return `约 ${secs} 秒前`;
  });

  let conns = $derived(store.connections);
  let tcpCount = $derived(conns.filter((c) => (c.metadata?.network ?? '').toLowerCase() === 'tcp').length);
  let udpCount = $derived(conns.length - tcpCount);
  let groupCount = $derived(
    Object.values(store.proxyCatalog).filter((p) => Array.isArray(p.all) && p.all.length > 0).length,
  );
  let kernelVer = $derived(store.kernelInfo?.current_version ?? store.info?.kernel_version ?? '—');

  function onChartMove(e: PointerEvent): void {
    if (points.length < 2) {
      hoverIdx = null;
      return;
    }
    const target = e.currentTarget as HTMLElement;
    const rect = target.getBoundingClientRect();
    const ratio = Math.min(1, Math.max(0, (e.clientX - rect.left) / Math.max(1, rect.width)));
    hoverIdx = Math.round(ratio * (points.length - 1));
  }

  function timeAgoLabel(ts: number): string {
    const secs = Math.max(0, Math.round((Date.now() - ts) / 1000));
    if (secs < 2) return '现在';
    return `${secs} 秒前`;
  }

  async function cleanupMemory(): Promise<void> {
    if (cleaning) return;
    cleaning = true;
    try {
      await store.trimUiCaches();
      store.notify('ok', `已刷新内存采样（当前 ${formatBytes(totalMem)}）`);
    } finally {
      setTimeout(() => (cleaning = false), 420);
    }
  }

  async function closeAllConnections(): Promise<void> {
    if (!kernelRunning || !conns.length) return;
    try {
      await api.closeConnections();
      await Promise.all([store.refreshConnections(), store.refreshMetrics()]);
      store.notify('ok', '已断开全部活动连接');
    } catch (e) {
      store.notify('err', `断开连接失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }

  onMount(() => {
    void store.refreshMetrics();
  });
</script>

<Drawer title="内存信息" {onclose}>
  {#snippet actions()}
    <button
      type="button"
      class="round-btn clean-btn"
      title="清理界面缓存并重新采样"
      aria-label="清理界面缓存并重新采样"
      disabled={cleaning}
      onclick={() => void cleanupMemory()}
    >
      <Icon name="broom" size={16} class={cleaning ? 'wiggle-once' : ''} />
    </button>
  {/snippet}

  <div class="mem-drawer">
    <section class="hero-panel">
      <span class="hero-label">总计</span>
      <div class="hero-figure num">
        <strong>{totalParts.value}</strong>
        {#if totalParts.unit}
          <span class="unit">{totalParts.unit}</span>
        {/if}
      </div>

      <div
        class="chart-wrap"
        role="img"
        aria-label="实时内存趋势图"
        onpointermove={onChartMove}
        onpointerleave={() => (hoverIdx = null)}
      >
        <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" class="chart-svg">
          <defs>
            <linearGradient id="mem-area-grad" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" style="stop-color: var(--primary); stop-opacity: 0.28" />
              <stop offset="100%" style="stop-color: var(--primary); stop-opacity: 0.02" />
            </linearGradient>
          </defs>
          <line
            x1="0"
            y1={peakY}
            x2={W}
            y2={peakY}
            class="peak-line"
            vector-effect="non-scaling-stroke"
          />
          {#if areaPath}
            <path d={areaPath} fill="url(#mem-area-grad)" />
          {/if}
          {#if linePath}
            <path d={linePath} fill="none" class="line-stroke" vector-effect="non-scaling-stroke" />
          {/if}
        </svg>

        {#if activeHover}
          {@const hoverPct = (activeHover.x / W) * 100}
          {@const tipStyle =
            hoverPct < 30
              ? 'left:0;transform:none;'
              : hoverPct > 70
                ? 'right:0;transform:none;'
                : `left:${hoverPct}%;transform:translateX(-50%);`}
          <div class="scrub-line" style={`left:${hoverPct}%`}></div>
          <div
            class="scrub-dot"
            style={`left:${hoverPct}%;top:${(activeHover.y / H) * 100}%`}
          ></div>
          <div class="scrub-tip num" style={tipStyle}>
            {formatBytes(activeHover.sample.total)} · 应用 {formatBytes(activeHover.sample.app)} · 内核 {formatBytes(activeHover.sample.kernel)} · {timeAgoLabel(activeHover.sample.ts)}
          </div>
        {:else if lastPt}
          <span
            class="live-dot"
            style={`left:${(lastPt.x / W) * 100}%;top:${(lastPt.y / H) * 100}%`}
            aria-hidden="true"
          ></span>
        {/if}
      </div>

      <div class="axis-row muted small">
        <span>{spanLabel}</span>
        <span>现在</span>
      </div>

      <div class="stack-bar" aria-hidden="true">
        {#if appPct > 0}
          <span class="seg-app" style={`width:${appPct}%`}></span>
        {/if}
        {#if kernelPct > 0}
          <span class="seg-kernel" style={`width:${kernelPct}%`}></span>
        {/if}
      </div>

      <div class="legend-row muted small num">
        <span><i class="sw app"></i>应用 {formatBytes(appMem)}{totalMem > 0 ? ` · ${appPct}%` : ''}</span>
        <span><i class="sw kernel"></i>内核 {formatBytes(kernelMem)}{totalMem > 0 ? ` · ${kernelPct}%` : ''}</span>
      </div>

      <p class="hero-note muted small">
        基于进程常驻内存（Working Set）估算，可能与系统任务管理器显示的数值略有差异。
      </p>
    </section>

    <section class="info-list">
      <div class="info-row">
        <span class="info-ico app"><Icon name="monitor" size={16} /></span>
        <div class="info-text">
          <strong>应用进程（Aether Clash）</strong>
          <span class="muted small">主窗口与 WebView 运行时</span>
        </div>
        <strong class="info-val num">{formatBytes(appMem)}</strong>
      </div>

      <div class="info-row">
        <span class="info-ico kernel"><Icon name="chip" size={16} /></span>
        <div class="info-text">
          <strong>代理内核（mihomo）</strong>
          <span class="muted small">{kernelVer} · {kernelRunning ? '运行中' : '未运行'}</span>
        </div>
        <strong class="info-val num">{formatBytes(kernelMem)}</strong>
      </div>

      <div class="info-row">
        <span class="info-ico"><Icon name="plug" size={16} /></span>
        <div class="info-text">
          <strong>活动连接与会话</strong>
          <span class="muted small">TCP {tcpCount} · UDP {udpCount} · 策略组 {groupCount}</span>
        </div>
        <strong class="info-val num">{conns.length} 条</strong>
      </div>
    </section>

    <section class="diag-card" class:open={diagOpen}>
      <button
        type="button"
        class="diag-head"
        aria-expanded={diagOpen}
        onclick={() => (diagOpen = !diagOpen)}
      >
        <Icon name="chip" size={16} />
        <strong>诊断</strong>
        <span class="spacer"></span>
        <span class="chev" class:open={diagOpen}><Icon name="chevron" size={15} /></span>
      </button>

      {#if diagOpen}
        <div class="diag-body">
          <div class="kv diag-kv">
            <span class="muted">窗口峰值</span>
            <span class="num">{formatBytes(peakMem)}</span>
            <span class="muted">窗口最低</span>
            <span class="num">{formatBytes(minMem)}</span>
            <span class="muted">采样点数</span>
            <span class="num">{history.length} 次</span>
            <span class="muted">运行时长</span>
            <span class="num">{kernelRunning ? formatDuration(store.metrics?.uptime_secs ?? 0) : '—'}</span>
            <span class="muted">混合端口</span>
            <span class="mono">{store.metrics?.mixed_port ?? '—'}</span>
            <span class="muted">内网 IP</span>
            <span class="mono">{store.metrics?.local_ip ?? '—'}</span>
          </div>
          <div class="diag-actions">
            <button
              type="button"
              class="sm"
              disabled={!kernelRunning || !conns.length}
              onclick={() => void closeAllConnections()}
            >
              断开全部连接
            </button>
            <button
              type="button"
              class="ghost sm"
              onclick={() => {
                onclose();
                store.go('settings');
              }}
            >
              前往诊断与排障
            </button>
          </div>
        </div>
      {/if}
    </section>
  </div>
</Drawer>

<style>
  .clean-btn {
    width: 34px;
    height: 34px;
    background: var(--card-2);
    color: var(--text);
  }

  .mem-drawer {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .hero-panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 4px 2px 6px;
  }

  .hero-label {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--muted);
  }

  .hero-figure {
    display: flex;
    align-items: baseline;
    gap: 5px;
    color: var(--text-strong);
    line-height: 1;
  }

  .hero-figure strong {
    font-size: calc(32px * var(--ui-scale));
    font-weight: 700;
    letter-spacing: -0.025em;
  }

  .hero-figure .unit {
    font-size: calc(15px * var(--ui-scale));
    font-weight: 600;
    color: var(--muted);
  }

  .chart-wrap {
    position: relative;
    height: 104px;
    margin-top: 2px;
    cursor: crosshair;
  }

  .chart-svg {
    width: 100%;
    height: 100%;
    display: block;
    overflow: visible;
  }

  .peak-line {
    stroke: var(--line-strong);
    stroke-width: 1;
    stroke-dasharray: 4 4;
    opacity: 0.72;
  }

  .line-stroke {
    stroke: var(--primary);
    stroke-width: 2.2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .live-dot {
    position: absolute;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--primary);
    transform: translate(-50%, -50%);
    box-shadow: 0 0 0 3px var(--card);
    pointer-events: none;
  }

  .live-dot::after {
    content: '';
    position: absolute;
    inset: -4px;
    border-radius: 50%;
    border: 1.5px solid var(--primary);
    animation: beacon-ring 2s ease-out infinite;
  }

  @keyframes beacon-ring {
    0% { transform: scale(0.75); opacity: 0.78; }
    100% { transform: scale(2.1); opacity: 0; }
  }

  .scrub-line {
    position: absolute;
    top: 4px;
    bottom: 0;
    width: 1px;
    background: var(--line-strong);
    pointer-events: none;
  }

  .scrub-dot {
    position: absolute;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--primary);
    transform: translate(-50%, -50%);
    box-shadow: 0 0 0 2px var(--card);
    pointer-events: none;
  }

  .scrub-tip {
    position: absolute;
    top: 2px;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    padding: 3px 8px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow-sm);
    font-size: calc(10px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
    white-space: nowrap;
    pointer-events: none;
    z-index: 2;
  }

  .axis-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .stack-bar {
    height: 8px;
    border-radius: 999px;
    background: var(--well);
    overflow: hidden;
    display: flex;
    gap: 2px;
  }

  .seg-app {
    height: 100%;
    background: var(--mem-app);
    border-radius: 999px;
    transition: width 0.35s var(--ease-spring);
  }

  .seg-kernel {
    height: 100%;
    background: var(--mem-kernel);
    border-radius: 999px;
    transition: width 0.35s var(--ease-spring);
  }

  .legend-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 14px;
  }

  .sw {
    display: inline-block;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    margin-right: 5px;
  }

  .sw.app {
    background: var(--mem-app);
  }

  .sw.kernel {
    background: var(--mem-kernel);
  }

  .hero-note {
    margin: 0;
    line-height: 1.45;
  }

  .info-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .info-row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 13px 14px;
    border-radius: 16px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .info-ico {
    width: 32px;
    height: 32px;
    border-radius: 10px;
    background: var(--card);
    color: var(--muted);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .info-ico.app {
    color: var(--mem-app);
  }

  .info-ico.kernel {
    color: var(--mem-kernel);
  }

  .info-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .info-text strong {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .info-val {
    flex: none;
    font-size: calc(13px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    white-space: nowrap;
  }

  .diag-card {
    border-radius: 16px;
    background: var(--card-2);
    border: 1px solid var(--line);
    overflow: hidden;
  }

  .diag-head {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 13px 14px;
    border: none;
    border-radius: 0;
    background: transparent;
    color: var(--text-strong);
    font-size: calc(13px * var(--ui-scale));
    text-align: left;
    transition: background 0.14s ease;
  }

  .diag-head:hover:not(:disabled) {
    background: var(--card-hover);
  }

  .diag-head:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
  }

  .chev {
    display: inline-flex;
    color: var(--muted);
    transition: transform 0.18s var(--ease-spring);
  }

  .chev.open {
    transform: rotate(180deg);
  }

  .diag-body {
    padding: 12px 14px 14px;
    border-top: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .diag-kv {
    grid-template-columns: 72px minmax(0, 1fr);
    gap: 6px 10px;
  }

  .diag-kv > span:nth-child(even) {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    min-width: 0;
  }

  .diag-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
  }

  :global(html[data-motion='reduced']) .live-dot::after {
    animation: none;
  }
</style>
