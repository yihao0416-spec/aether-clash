<script lang="ts">
  import { onMount } from 'svelte';
  import { store } from '../lib/store.svelte';
  import { formatBytes, formatRate, formatUnixTime, smoothTraffic } from '../lib/format';
  import Icon from '../lib/Icon.svelte';
  import Flag from '../lib/Flag.svelte';
  import { detectCountryCode, stripFlagEmoji } from '../lib/flags';
  import type { TrafficRankEntry } from '../lib/ipc';

  type Dim = 'nodes' | 'domains' | 'rules';
  const DIMS: { id: Dim; label: string; empty: string }[] = [
    { id: 'nodes', label: '节点', empty: '内核运行并产生流量后显示节点排行' },
    { id: 'domains', label: '域名', empty: '暂无域名统计' },
    { id: 'rules', label: '规则', empty: '暂无规则命中统计' },
  ];

  let dim = $state<Dim>('nodes');
  let hoverIdx = $state<number | null>(null);
  let hoverDay = $state<number | null>(null);
  let refreshing = $state(false);
  let resetting = $state(false);

  async function doRefresh(): Promise<void> {
    if (refreshing) return;
    refreshing = true;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      await Promise.all([store.refreshStats(), minSpin]);
    } finally {
      refreshing = false;
    }
  }

  async function doReset(): Promise<void> {
    const confirmed = await store.confirm({
      title: '重置流量统计',
      message: '确定清空全部历史流量统计吗？',
      detail: '今日流量、历史累计、近 7 天趋势及节点、域名、规则排行记录将被清空且无法恢复。',
      confirmText: '清空统计',
      cancelText: '取消',
      tone: 'danger',
      icon: 'trash',
    });
    if (!confirmed) return;
    resetting = true;
    setTimeout(() => (resetting = false), 420);
    await store.resetStats();
  }

  let stats = $derived(store.stats);
  let kernelUp = $derived(store.kernelIsRunning());
  let latest = $derived(store.traffic.length ? store.traffic[store.traffic.length - 1] : null);
  let peakDown = $derived(store.traffic.length ? Math.max(...store.traffic.map((p) => p.down)) : 0);

  function splitRate(bps: number): { val: string; unit: string } {
    const text = formatRate(bps);
    const idx = text.indexOf(' ');
    if (idx === -1) return { val: text, unit: '' };
    return { val: text.slice(0, idx), unit: text.slice(idx + 1) };
  }

  let upRate = $derived(splitRate(latest?.up ?? 0));
  let downRate = $derived(splitRate(latest?.down ?? 0));

  function scrubIndex(e: PointerEvent, count: number): number | null {
    if (count < 2) return null;
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    if (rect.width <= 0) return null;
    const ratio = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
    return Math.round(ratio * (count - 1));
  }

  /**
   * Catmull-Rom → cubic Bézier with control points clamped to each segment's
   * y-range: smooth curves without overshoot / phantom spikes.
   */
  function smoothPath(pts: { x: number; y: number }[]): string {
    if (pts.length < 2) return '';
    const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
    let d = `M${pts[0].x.toFixed(2)},${pts[0].y.toFixed(2)}`;
    for (let i = 0; i < pts.length - 1; i += 1) {
      const p0 = pts[i - 1] ?? pts[i];
      const p1 = pts[i];
      const p2 = pts[i + 1];
      const p3 = pts[i + 2] ?? p2;
      const lo = Math.min(p1.y, p2.y);
      const hi = Math.max(p1.y, p2.y);
      const c1x = p1.x + (p2.x - p0.x) / 6;
      const c1y = clamp(p1.y + (p2.y - p0.y) / 6, lo, hi);
      const c2x = p2.x - (p3.x - p1.x) / 6;
      const c2y = clamp(p2.y - (p3.y - p1.y) / 6, lo, hi);
      d += ` C${c1x.toFixed(2)},${c1y.toFixed(2)} ${c2x.toFixed(2)},${c2y.toFixed(2)} ${p2.x.toFixed(2)},${p2.y.toFixed(2)}`;
    }
    return d;
  }

  /** Live rate chart (same 60-point ring and smoothing as the dashboard). */
  let chart = $derived.by(() => {
    const pts = store.traffic;
    const w = 100;
    const h = 40;
    if (pts.length < 2) {
      return {
        downLine: '',
        downArea: '',
        upLine: '',
        upArea: '',
        downPts: [] as { x: number; y: number; raw: number }[],
        upPts: [] as { x: number; y: number; raw: number }[],
        maxRate: 1024,
        hasFlow: false,
      };
    }
    // 5-point binomial smoothing + 30% headroom, so a lone 12 KB/s sample is a
    // soft rounded mound rather than a needle.
    const peak = pts.reduce((m, p) => Math.max(m, p.up, p.down), 0);
    const max = Math.max(1024, peak * 1.3);
    const build = (pick: (p: (typeof pts)[number]) => number) => {
      const raws = pts.map(pick);
      const values = smoothTraffic(raws);
      const coords = values.map((v, i) => ({
        x: 1 + (i / (values.length - 1)) * 98,
        y: 34.5 - Math.min(1, v / max) * 29,
        raw: raws[i],
      }));
      const line = smoothPath(coords);
      return { line, area: `${line} L${coords[coords.length - 1].x.toFixed(2)},${h} L${coords[0].x.toFixed(2)},${h} Z`, coords };
    };
    const down = build((p) => p.down);
    const up = build((p) => p.up);
    return {
      downLine: down.line,
      downArea: down.area,
      upLine: up.line,
      upArea: up.area,
      downPts: down.coords,
      upPts: up.coords,
      maxRate: max,
      hasFlow: peak > 0,
    };
  });
  let upTip = $derived(chart.upPts.length ? chart.upPts[chart.upPts.length - 1] : null);
  let downTip = $derived(chart.downPts.length ? chart.downPts[chart.downPts.length - 1] : null);

  /** 7-day bar chart scale (bytes). */
  let dayMax = $derived(
    Math.max(1, ...(stats?.days ?? []).map((d) => Math.max(d.up, d.down))),
  );

  let ranking = $derived.by((): TrafficRankEntry[] => {
    if (!stats) return [];
    return stats[dim] ?? [];
  });
  let rankMax = $derived(Math.max(1, ...ranking.map((r) => r.up + r.down)));
  let rankTotal = $derived(ranking.reduce((a, r) => a + r.up + r.down, 0));

  function shortDate(date: string): string {
    // "2026-12-18" → "12-18"
    return date.length >= 10 ? date.slice(5) : date;
  }

  function pct(v: number): string {
    return `${Math.max(2, Math.round((v / rankMax) * 100))}%`;
  }

  onMount(() => {
    void store.refreshStats();
  });
</script>

<div class="page">
  <header class="page-head">
    <h1>流量统计</h1>
    {#if stats}
      <span class="muted small">更新于 {formatUnixTime(stats.updated_at)}</span>
    {/if}
    <span class="spacer"></span>
    <button type="button" class="round-btn" title="刷新" aria-label="刷新" onclick={() => void doRefresh()}>
      <Icon name="refresh" size={15} class={refreshing ? 'spin' : ''} />
    </button>
    <button type="button" class="round-btn" title="重置统计" aria-label="重置统计" onclick={() => void doReset()} disabled={!!store.busy}>
      <Icon name="trash" size={15} class={resetting ? 'wiggle-once' : ''} />
    </button>
  </header>

  <div class="kpis">
    <div class="kpi">
      <span class="muted small">今日流量</span>
      <strong class="num">{formatBytes((stats?.today.up ?? 0) + (stats?.today.down ?? 0))}</strong>
      <span class="kpi-sub num muted small">
        <Icon name="upload" size={11} />{formatBytes(stats?.today.up ?? 0)}
        <Icon name="download" size={11} />{formatBytes(stats?.today.down ?? 0)}
      </span>
    </div>
    <div class="kpi">
      <span class="muted small">本次会话</span>
      <strong class="num">{formatBytes((stats?.session.up ?? 0) + (stats?.session.down ?? 0))}</strong>
      <span class="kpi-sub num muted small">
        <Icon name="upload" size={11} />{formatBytes(stats?.session.up ?? 0)}
        <Icon name="download" size={11} />{formatBytes(stats?.session.down ?? 0)}
      </span>
    </div>
    <div class="kpi">
      <span class="muted small">历史累计</span>
      <strong class="num">{formatBytes((stats?.total.up ?? 0) + (stats?.total.down ?? 0))}</strong>
      <span class="kpi-sub num muted small">
        <Icon name="upload" size={11} />{formatBytes(stats?.total.up ?? 0)}
        <Icon name="download" size={11} />{formatBytes(stats?.total.down ?? 0)}
      </span>
    </div>
    <div class="kpi">
      <span class="muted small">当前速率</span>
      <strong class="num kpi-rate" title={`↑ ${formatRate(latest?.up ?? 0)} / ↓ ${formatRate(latest?.down ?? 0)}`}>
        <span class="rate-part up">{upRate.val}<span class="unit">{upRate.unit}</span></span>
        <span class="sep">/</span>
        <span class="rate-part down">{downRate.val}<span class="unit">{downRate.unit}</span></span>
      </strong>
      <span class="kpi-sub muted small">下行峰值 {formatRate(peakDown)}</span>
    </div>
  </div>

  <div class="grid2">
    <section class="panel">
      <div class="panel-title">
        <h2><Icon name="zap" size={14} />实时速率</h2>
        {#if kernelUp}
          <span class="badge soft-ok live-pill"><span class="dot ok pulse"></span>实时</span>
        {/if}
        <span class="spacer"></span>
        {#if chart.downLine}
          <span class="muted small num">量程 {formatRate(chart.maxRate)}</span>
        {/if}
      </div>
      <div
        class="chart-wrap"
        class:interactive={!!chart.downLine}
        role="presentation"
        onpointermove={(e) => (hoverIdx = scrubIndex(e, chart.downPts.length))}
        onpointerleave={() => (hoverIdx = null)}
      >
        {#if chart.downLine}
          <svg class="chart" viewBox="0 0 100 40" preserveAspectRatio="none" role="img" aria-label="实时速率趋势图">
            <defs>
              <linearGradient id="tDown" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" style="stop-color: var(--down); stop-opacity: 0.30" />
                <stop offset="100%" style="stop-color: var(--down); stop-opacity: 0" />
              </linearGradient>
              <linearGradient id="tUp" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" style="stop-color: var(--up); stop-opacity: 0.28" />
                <stop offset="100%" style="stop-color: var(--up); stop-opacity: 0" />
              </linearGradient>
            </defs>
            <line x1="0" y1="10" x2="100" y2="10" class="chart-grid" vector-effect="non-scaling-stroke" />
            <line x1="0" y1="20" x2="100" y2="20" class="chart-grid" vector-effect="non-scaling-stroke" />
            <line x1="0" y1="30" x2="100" y2="30" class="chart-grid" vector-effect="non-scaling-stroke" />
            <path d={chart.downArea} fill="url(#tDown)" />
            <path d={chart.upArea} fill="url(#tUp)" />
            <path d={chart.downLine} fill="none" style="stroke: var(--down)" stroke-width="1.4" vector-effect="non-scaling-stroke" />
            <path d={chart.upLine} fill="none" style="stroke: var(--up)" stroke-width="1.3" vector-effect="non-scaling-stroke" />
          </svg>
          {#if !chart.hasFlow}
            <div class="idle-overlay muted small">
              <span class="dot ok pulse"></span>
              <span>实时监控中 · 产生流量后自动绘制波动</span>
            </div>
          {/if}
          {#if hoverIdx !== null && chart.upPts[hoverIdx] && chart.downPts[hoverIdx]}
            {@const u = chart.upPts[hoverIdx]}
            {@const d = chart.downPts[hoverIdx]}
            {@const tipLeft = Math.min(82, Math.max(18, u.x))}
            <span class="scrub-line" style={`left:${u.x}%`}></span>
            <span class="scrub-dot up" style={`left:${u.x}%;top:${(u.y / 40) * 100}%`}></span>
            <span class="scrub-dot down" style={`left:${d.x}%;top:${(d.y / 40) * 100}%`}></span>
            <span class="scrub-tip num" style={`left:${tipLeft}%`}>↑ {formatRate(u.raw)} · ↓ {formatRate(d.raw)}</span>
          {:else if kernelUp && upTip && downTip}
            <span class="live-beacon up" style={`left:${upTip.x}%;top:${(upTip.y / 40) * 100}%`}></span>
            <span class="live-beacon down" style={`left:${downTip.x}%;top:${(downTip.y / 40) * 100}%`}></span>
          {/if}
        {:else}
          <span class="muted small">{kernelUp ? '正在采集实时速率样本…' : '启动内核后显示实时速率'}</span>
        {/if}
      </div>
      <div class="legend muted small">
        <span><i class="swatch up"></i>上行</span>
        <span><i class="swatch down"></i>下行</span>
      </div>
    </section>

    <section class="panel">
      <div class="panel-title">
        <h2><Icon name="layers" size={14} />近 7 天</h2>
        <span class="spacer"></span>
        {#if hoverDay !== null && stats?.days[hoverDay]}
          {@const d = stats.days[hoverDay]}
          <span class="day-tip num">
            {d.date} · ↑ {formatBytes(d.up)} · ↓ {formatBytes(d.down)}
          </span>
        {:else}
          <span class="muted small num">峰值 {formatBytes(dayMax)}</span>
        {/if}
      </div>
      {#if stats && stats.days.length}
        <div class="bars" role="img" aria-label="近 7 天每日流量柱状图" onpointerleave={() => (hoverDay = null)}>
          <span class="bar-grid g1" aria-hidden="true"></span>
          <span class="bar-grid g2" aria-hidden="true"></span>
          {#each stats.days as d, i (d.date)}
            <div
              class="day"
              role="presentation"
              class:hovered={hoverDay === i}
              class:dimmed={hoverDay !== null && hoverDay !== i}
              style={`--i:${i}`}
              onpointerenter={() => (hoverDay = i)}
            >
              <div class="cols">
                <span
                  class="col up"
                  style={`height:${Math.max(2, Math.round((d.up / dayMax) * 100))}%`}
                  title={`${d.date} 上行 ${formatBytes(d.up)}`}
                ></span>
                <span
                  class="col down"
                  style={`height:${Math.max(2, Math.round((d.down / dayMax) * 100))}%`}
                  title={`${d.date} 下行 ${formatBytes(d.down)}`}
                ></span>
              </div>
              <span class="day-label muted small">{shortDate(d.date)}</span>
            </div>
          {/each}
        </div>
        <p class="hint">合计 {formatBytes(stats.days.reduce((a, d) => a + d.up + d.down, 0))} · 悬停柱条查看明细</p>
      {:else}
        <p class="hint" style="margin-top:0">还没有按天累计的数据。</p>
      {/if}
    </section>
  </div>

  <section class="panel">
    <div class="panel-title">
      <h2><Icon name="sort" size={14} />排行</h2>
      <span class="spacer"></span>
      <div class="seg" role="group" aria-label="排行维度">
        {#each DIMS as d (d.id)}
          <button type="button" class={dim === d.id ? 'active' : ''} onclick={() => (dim = d.id)}>
            {d.label}
          </button>
        {/each}
      </div>
    </div>

    {#if !ranking.length}
      <p class="hint" style="margin-top:0">{DIMS.find((d) => d.id === dim)?.empty}</p>
    {:else}
      {#key dim}
        <div class="rank-list">
          {#each ranking.slice(0, 12) as r, i (r.name)}
            <div class="rank-row" style={`--i:${i}`}>
              <span class="idx num muted small">{i + 1}</span>
              <span class="name ellipsis" title={r.name}>
                {#if dim === 'nodes'}
                  {@const flagCode = detectCountryCode(r.name)}
                  {#if flagCode}<Flag code={flagCode} size={14} shape="rect" class="rank-flag" />{/if}
                  {stripFlagEmoji(r.name)}
                {:else}
                  {r.name}
                {/if}
              </span>
              <span class="muted small num count">{r.count} 次</span>
              <span class="tot num">{formatBytes(r.up + r.down)}</span>
              <div class="track" aria-hidden="true">
                <div class="fill" style={`width:${pct(r.up + r.down)}`}></div>
              </div>
              <span class="sub muted small num">
                <Icon name="upload" size={10} />{formatBytes(r.up)}
                <Icon name="download" size={10} />{formatBytes(r.down)}
                {#if rankTotal > 0}
                  · {Math.round(((r.up + r.down) / rankTotal) * 100)}%
                {/if}
              </span>
            </div>
          {/each}
        </div>
      {/key}
    {/if}
  </section>
</div>

<style>
  .kpis {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
    gap: 12px;
  }

  .kpi {
    container-type: inline-size;
    background: var(--card);
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-card);
    padding: 15px 17px;
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
    box-shadow: var(--tile-shadow);
    animation: card-enter 0.28s var(--ease-spring) backwards;
    transition: transform 0.18s var(--ease-spring), border-color 0.18s ease, box-shadow 0.18s ease;
  }

  .kpi:nth-child(2) { animation-delay: 40ms; }
  .kpi:nth-child(3) { animation-delay: 80ms; }
  .kpi:nth-child(4) { animation-delay: 120ms; }

  .kpi:hover {
    transform: translateY(-2px);
    border-color: var(--line-strong);
    box-shadow: var(--shadow-sm);
  }

  .kpi strong {
    font-size: calc(21px * var(--ui-scale));
    font-weight: 650;
    letter-spacing: -0.02em;
    color: var(--text-strong);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .kpi strong.kpi-rate {
    display: inline-flex;
    align-items: baseline;
    flex-wrap: nowrap;
    white-space: nowrap;
    font-size: clamp(13px, 9.2cqi, calc(19.5px * var(--ui-scale)));
  }

  .kpi-rate .rate-part {
    display: inline-flex;
    align-items: baseline;
    white-space: nowrap;
  }

  .kpi-rate .unit {
    font-size: 0.62em;
    font-weight: 600;
    opacity: 0.8;
    margin-left: 2px;
  }

  .kpi-rate .up { color: var(--up); }
  .kpi-rate .down { color: var(--down); }
  .kpi-rate .sep {
    color: var(--faint);
    margin: 0 4px;
    font-weight: 400;
  }

  .kpi-sub {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-width: 100%;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .kpi-sub :global(.icon) {
    flex: none;
  }

  .grid2 {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
    gap: 12px;
  }

  .live-pill {
    padding: 1px 8px;
    font-size: calc(10.5px * var(--ui-scale));
  }

  .chart-wrap {
    position: relative;
    width: 100%;
    height: 138px;
    background: var(--card-2);
    border-radius: var(--radius-inner);
    overflow: hidden;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .chart-wrap.interactive {
    cursor: crosshair;
  }

  .chart {
    width: 100%;
    height: 100%;
    display: block;
  }

  .chart-grid {
    stroke: var(--line-strong);
    stroke-opacity: 0.24;
    stroke-width: 1;
    stroke-dasharray: 2 3;
  }

  .idle-overlay {
    position: absolute;
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 5px 12px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line);
    box-shadow: var(--shadow-sm);
    pointer-events: none;
  }

  .scrub-line {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--line-strong);
    transform: translateX(-0.5px);
    pointer-events: none;
  }

  .scrub-dot {
    position: absolute;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    transform: translate(-50%, -50%);
    box-shadow: 0 0 0 2px var(--card);
    pointer-events: none;
  }

  .scrub-dot.up { background: var(--up); }
  .scrub-dot.down { background: var(--down); }

  .scrub-tip {
    position: absolute;
    top: 8px;
    transform: translateX(-50%);
    padding: 3px 9px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow-sm);
    font-size: calc(11px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
    white-space: nowrap;
    max-width: calc(100% - 16px);
    overflow: hidden;
    text-overflow: ellipsis;
    pointer-events: none;
  }

  .live-beacon {
    position: absolute;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    transform: translate(-50%, -50%);
    pointer-events: none;
  }

  .live-beacon::after {
    content: '';
    position: absolute;
    inset: -3px;
    border-radius: 50%;
    border: 1.5px solid currentColor;
    animation: beacon-ring 2s ease-out infinite;
  }

  .live-beacon.up { background: var(--up); color: var(--up); }
  .live-beacon.down { background: var(--down); color: var(--down); }

  @keyframes beacon-ring {
    0% { transform: scale(0.7); opacity: 0.75; }
    100% { transform: scale(2.2); opacity: 0; }
  }

  .legend {
    display: flex;
    gap: 14px;
    margin-top: 8px;
  }

  .legend .swatch {
    display: inline-block;
    width: 9px;
    height: 9px;
    border-radius: 3px;
    margin-right: 5px;
  }

  .swatch.up { background: var(--up); }
  .swatch.down { background: var(--down); }

  .day-tip {
    font-size: calc(11px * var(--ui-scale));
    font-weight: 600;
    color: var(--primary);
    background: var(--primary-soft);
    padding: 2px 9px;
    border-radius: 999px;
    white-space: nowrap;
    min-width: 0;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  /* ---- 7-day bars ---- */
  .bars {
    position: relative;
    display: flex;
    align-items: flex-end;
    gap: 6px;
    height: 138px;
    padding: 12px 10px 8px;
    background: var(--card-2);
    border-radius: var(--radius-inner);
  }

  .bar-grid {
    position: absolute;
    left: 10px;
    right: 10px;
    border-top: 1px dashed var(--line-strong);
    opacity: 0.35;
    pointer-events: none;
  }

  .bar-grid.g1 { top: 32%; }
  .bar-grid.g2 { top: 60%; }

  .day {
    position: relative;
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    height: 100%;
    padding: 4px 2px 2px;
    border-radius: var(--radius-xs);
    transition: background 0.14s ease, opacity 0.16s ease;
  }

  .day.hovered {
    background: var(--card-hover);
  }

  .day.dimmed {
    opacity: 0.45;
  }

  .cols {
    flex: 1;
    width: 100%;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    gap: 3px;
    min-height: 0;
  }

  .col {
    flex: 1;
    max-width: 12px;
    border-radius: 4px 4px 1px 1px;
    min-height: 2px;
    transform-origin: bottom;
    animation: bar-grow 0.48s cubic-bezier(0.2, 0.85, 0.25, 1) both;
    animation-delay: calc(var(--i, 0) * 45ms);
    transition: height 0.35s cubic-bezier(0.2, 0.8, 0.2, 1), filter 0.14s ease;
  }

  .day.hovered .col {
    filter: brightness(1.08);
  }

  @keyframes bar-grow {
    from { transform: scaleY(0.05); opacity: 0.35; }
    to { transform: scaleY(1); opacity: 1; }
  }

  .col.up { background: var(--up); }
  .col.down { background: var(--down); }

  .day-label {
    white-space: nowrap;
  }

  /* ---- rankings ---- */
  .rank-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .rank-row {
    display: grid;
    grid-template-columns: 22px minmax(80px, 1.6fr) minmax(52px, auto) minmax(68px, auto) minmax(60px, 1fr) auto;
    align-items: center;
    gap: 10px;
    padding: 7px 6px;
    border-radius: var(--radius-xs);
    font-size: calc(12px * var(--ui-scale));
    min-width: 0;
  }

  .rank-row:hover {
    background: var(--card-2);
  }

  .rank-row .idx {
    text-align: right;
  }

  .rank-row .name {
    color: var(--text);
    min-width: 0;
  }

  .rank-row .name :global(.rank-flag) {
    margin-right: 6px;
    vertical-align: -1.5px;
  }

  .rank-row .count {
    white-space: nowrap;
    text-align: right;
  }

  .rank-row .tot {
    text-align: right;
    color: var(--text-strong);
    font-weight: 600;
    white-space: nowrap;
  }

  .rank-row .track {
    height: 6px;
    border-radius: 999px;
    background: var(--card-2);
    overflow: hidden;
  }

  .rank-row .fill {
    height: 100%;
    min-width: 8px;
    background: var(--primary);
    border-radius: 999px;
    transform-origin: left;
    animation: fill-grow 0.38s cubic-bezier(0.2, 0.8, 0.2, 1) both;
    animation-delay: calc(var(--i, 0) * 28ms);
    transition: width 0.4s cubic-bezier(0.2, 0.8, 0.2, 1);
  }

  @keyframes fill-grow {
    from { transform: scaleX(0); }
    to { transform: scaleX(1); }
  }

  .rank-row .sub {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    white-space: nowrap;
  }

  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  @media (max-width: 860px) {
    .rank-row {
      grid-template-columns: 20px 1fr auto;
    }
    .rank-row .track,
    .rank-row .count,
    .rank-row .sub {
      display: none;
    }
  }
</style>
