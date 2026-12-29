<script lang="ts">
  import { clamp, formatRate, scrubIndex, type trafficChart } from './format';

  type Direction = 'up' | 'down';
  interface Props {
    chart: ReturnType<typeof trafficChart>;
    running: boolean;
    mode: Direction | 'both' | 'detail';
  }

  let { chart, running, mode }: Props = $props();
  const id = $props.id();
  const labels = { up: '上传速率趋势', down: '下载速率趋势', both: '实时上下行趋势', detail: '实时速率趋势图' };
  const tracks = {
    up: [{ key: 'up', opacity: 0.28, width: 1.4 }],
    down: [{ key: 'down', opacity: 0.30, width: 1.5 }],
    both: [{ key: 'up', opacity: 0.26, width: 1.2 }, { key: 'down', opacity: 0.34, width: 1.5 }],
    detail: [{ key: 'down', opacity: 0.30, width: 1.4 }, { key: 'up', opacity: 0.28, width: 1.3 }],
  } as const;

  let detail = $derived(mode === 'detail');
  let edge = $derived(detail ? 18 : mode === 'both' ? 30 : 24);
  let hover = $state<number | null>(null);
  let point = $derived(hover === null ? null : chart.up.coords[hover]);
</script>

<div
  class={detail ? 'chart-wrap' : 'spark-wrap'}
  class:interactive={!!chart.up.line}
  role="presentation"
  onpointermove={(e) => (hover = scrubIndex(e, chart.up.coords.length))}
  onpointerleave={() => (hover = null)}
>
  {#if chart.up.line}
    <svg viewBox="0 0 100 40" preserveAspectRatio="none" role="img" aria-label={labels[mode]}>
      <defs>
        {#each tracks[mode] as track}
          <linearGradient id={id + track.key} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color={'var(--' + track.key + ')'} stop-opacity={track.opacity} />
            <stop offset="100%" stop-color={'var(--' + track.key + ')'} stop-opacity="0" />
          </linearGradient>
        {/each}
      </defs>
      {#each detail ? [10, 20, 30] : [13, 26] as y}
        <line x1="0" y1={y} x2="100" y2={y} vector-effect="non-scaling-stroke" />
      {/each}
      {#each tracks[mode] as track}
        <path d={chart[track.key].area} fill={'url(#' + id + track.key + ')'} />
      {/each}
      {#each tracks[mode] as track}
        <path d={chart[track.key].line} fill="none" stroke={'var(--' + track.key + ')'}
          stroke-width={track.width} stroke-linecap={detail ? 'butt' : 'round'} vector-effect="non-scaling-stroke" />
      {/each}
    </svg>
    {#if detail && !chart.hasFlow}
      <div class="idle-overlay muted small">
        <span class="dot ok pulse"></span>
        <span>实时监控中 · 产生流量后自动绘制波动</span>
      </div>
    {/if}
    {#if point && hover !== null}
      <span class="scrub-line" style:left={point.x + '%'}></span>
      <span class="scrub-tip num" style:left={clamp(point.x, edge, 100 - edge) + '%'}>
        {#if mode !== 'down'}↑ {formatRate(point.raw)}{/if}
        {#if detail || mode === 'both'} · {/if}
        {#if mode !== 'up'}↓ {formatRate(chart.down.coords[hover].raw)}{/if}
      </span>
    {/if}
    {#each tracks[mode] as track}
      {@const series = chart[track.key]}
      {@const dot = point && hover !== null ? series.coords[hover] : running && series.tip}
      {#if dot}
        <span class="{point ? 'scrub-dot' : 'live-beacon'} {track.key}"
          style:left={dot.x + '%'} style:top={dot.y / 40 * 100 + '%'}></span>
      {/if}
    {/each}
  {:else if detail}
    <span class="muted small">{running ? '正在采集实时速率样本…' : '启动内核后显示实时速率'}</span>
  {:else}
    <div class="spark-empty muted small"><span>{mode === 'both' ? '启动内核后显示实时速率' : '等待流量'}</span></div>
  {/if}
</div>

<style>
  .chart-wrap {
    position: relative;
    width: 100%;
    height: 138px;
    --pulse-scale: 2.2;
    background: var(--card-2);
    border-radius: var(--radius-inner);
    overflow: hidden;
    display: flex;
    align-items: center;
    justify-content: center;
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

  /* Wide chart pinned to the card's bottom edge (normal flow, so it can never
     paint over the figures); negative margins bleed it to the edges. */
  .spark-wrap {
    position: relative;
    flex: 1;
    min-height: 76px;
    width: calc(100% + 2 * var(--pad-x));
    margin: auto calc(-1 * var(--pad-x)) calc(-1 * var(--pad-y));
    display: flex;
    align-items: stretch;
  }

  .interactive {
    cursor: crosshair;
  }

  svg {
    display: block;
    width: 100%;
    height: 100%;
  }

  line {
    stroke: var(--line-strong);
    stroke-opacity: 0.24;
    stroke-width: 1;
    stroke-dasharray: 2 3;
  }

  .scrub-line {
    position: absolute;
    top: 4px;
    bottom: 0;
    width: 1px;
    background: var(--line-strong);
    pointer-events: none;
    transform: translateX(-0.5px);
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
    top: 4px;
    transform: translateX(-50%);
    padding: 2px 7px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow-sm);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
    white-space: nowrap;
    pointer-events: none;
    z-index: 2;
  }

  .chart-wrap .scrub-line {
    top: 0;
  }

  .chart-wrap .scrub-tip {
    top: 8px;
    padding: 3px 9px;
    font-size: calc(11px * var(--ui-scale));
    max-width: calc(100% - 16px);
    overflow: hidden;
    text-overflow: ellipsis;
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
    100% { transform: scale(var(--pulse-scale, 2.1)); opacity: 0; }
  }

  .spark-empty {
    position: relative;
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0 var(--pad-x) 8px;
  }

  .spark-empty::before {
    content: '';
    position: absolute;
    left: var(--pad-x);
    right: var(--pad-x);
    top: 50%;
    border-top: 1px dashed var(--line-strong);
    opacity: 0.35;
  }

  .spark-empty span {
    position: relative;
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--card);
    color: var(--faint);
    font-size: calc(11px * var(--ui-scale));
  }
</style>
