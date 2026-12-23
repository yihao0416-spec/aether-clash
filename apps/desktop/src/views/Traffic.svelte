<script lang="ts">
  import { onMount } from 'svelte';
  import { store } from '../lib/store.svelte';
  import { formatBytes, formatRate, formatUnixTime, smoothTraffic } from '../lib/format';
  import Icon from '../lib/Icon.svelte';
  import type { TrafficRankEntry } from '../lib/ipc';

  type Dim = 'nodes' | 'domains' | 'rules';
  const DIMS: { id: Dim; label: string; empty: string }[] = [
    { id: 'nodes', label: '节点', empty: '内核运行并产生流量后显示节点排行' },
    { id: 'domains', label: '域名', empty: '暂无域名统计' },
    { id: 'rules', label: '规则', empty: '暂无规则命中统计' },
  ];

  let dim = $state<Dim>('nodes');

  let stats = $derived(store.stats);
  let latest = $derived(store.traffic.length ? store.traffic[store.traffic.length - 1] : null);
  let peakDown = $derived(store.traffic.length ? Math.max(...store.traffic.map((p) => p.down)) : 0);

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
    if (pts.length < 2) return { downLine: '', downArea: '', upLine: '', upArea: '' };
    // 5-point binomial smoothing + 30% headroom, so a lone 12 KB/s sample is a
    // soft rounded mound rather than a needle.
    const peak = pts.reduce((m, p) => Math.max(m, p.up, p.down), 0);
    const max = Math.max(1024, peak * 1.3);
    const step = w / (pts.length - 1);
    const line = (pick: (p: (typeof pts)[number]) => number) => {
      const values = smoothTraffic(pts.map(pick));
      return smoothPath(
        values.map((v, i) => ({
          x: i * step,
          y: h - 1.5 - Math.min(1, v / max) * (h - 9),
        })),
      );
    };
    const area = (l: string) => `${l} L${w},${h} L0,${h} Z`;
    const downLine = line((p) => p.down);
    const upLine = line((p) => p.up);
    return { downLine, downArea: area(downLine), upLine, upArea: area(upLine) };
  });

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
    <button type="button" class="round-btn" title="刷新" aria-label="刷新" onclick={() => store.refreshStats()}>
      <Icon name="refresh" size={15} />
    </button>
    <button type="button" class="round-btn" title="重置统计" aria-label="重置统计" onclick={() => store.resetStats()} disabled={!!store.busy}>
      <Icon name="trash" size={15} />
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
      <strong class="num">
        <span class="up">{formatRate(latest?.up ?? 0)}</span>
        <span class="sep">/</span>
        <span class="down">{formatRate(latest?.down ?? 0)}</span>
      </strong>
      <span class="kpi-sub muted small">下行峰值 {formatRate(peakDown)}</span>
    </div>
  </div>

  <div class="grid2">
    <section class="panel">
      <div class="panel-title">
        <h2><Icon name="zap" size={14} />实时速率</h2>
      </div>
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
        {#if chart.downLine}
          <path d={chart.downArea} fill="url(#tDown)" />
          <path d={chart.upArea} fill="url(#tUp)" />
          <path d={chart.downLine} fill="none" style="stroke: var(--down)" stroke-width="0.9" vector-effect="non-scaling-stroke" />
          <path d={chart.upLine} fill="none" style="stroke: var(--up)" stroke-width="0.9" vector-effect="non-scaling-stroke" />
        {:else}
          <text x="50" y="22" text-anchor="middle" style="fill: var(--faint)" font-size="3.2">启动内核后显示实时速率</text>
        {/if}
      </svg>
      <div class="legend muted small">
        <span><i class="swatch up"></i>上行</span>
        <span><i class="swatch down"></i>下行</span>
      </div>
    </section>

    <section class="panel">
      <div class="panel-title">
        <h2><Icon name="layers" size={14} />近 7 天</h2>
        <span class="spacer"></span>
        <span class="muted small">每日上行 / 下行</span>
      </div>
      {#if stats && stats.days.length}
        <div class="bars" role="img" aria-label="近 7 天每日流量柱状图">
          {#each stats.days as d (d.date)}
            <div class="day">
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
        <p class="hint">合计 {formatBytes(stats.days.reduce((a, d) => a + d.up + d.down, 0))}</p>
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
      <div class="rank-list">
        {#each ranking.slice(0, 12) as r, i (r.name)}
          <div class="rank-row">
            <span class="idx num muted small">{i + 1}</span>
            <span class="name ellipsis" title={r.name}>{r.name}</span>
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
    background: var(--card);
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-card);
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }

  .kpi strong {
    font-size: calc(20px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .kpi strong .up { color: var(--up); }
  .kpi strong .down { color: var(--down); }
  .kpi strong .sep { color: var(--faint); margin: 0 2px; }

  .kpi-sub {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }

  .grid2 {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
    gap: 12px;
  }

  .chart {
    width: 100%;
    height: 132px;
    background: var(--card-2);
    border-radius: var(--radius-inner);
    display: block;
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

  /* ---- 7-day bars ---- */
  .bars {
    display: flex;
    align-items: flex-end;
    gap: 8px;
    height: 132px;
    padding-top: 6px;
  }

  .day {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    height: 100%;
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
    border-radius: 3px 3px 0 0;
    min-height: 2px;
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
    grid-template-columns: 22px minmax(80px, 1.6fr) 56px 76px minmax(60px, 1fr) auto;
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

  .rank-row .tot {
    text-align: right;
    color: var(--text-strong);
    font-weight: 600;
  }

  .rank-row .track {
    height: 6px;
    border-radius: 999px;
    background: var(--card-2);
    overflow: hidden;
  }

  .rank-row .fill {
    height: 100%;
    background: var(--primary);
    border-radius: 999px;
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
