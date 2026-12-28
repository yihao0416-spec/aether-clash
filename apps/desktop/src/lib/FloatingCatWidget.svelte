<script lang="ts">
  // Horizontal glowing glass cat-ear dual-speed floating monitor (146×80).
  //
  // All neon rim layers live INSIDE the SVG viewBox with ≥ 3.5 px transparent
  // padding around the silhouette (including halo stroke + hover scale), and
  // the host button carries zero CSS box-shadow / drop-shadow so nothing can
  // ever clip against the transparent window rectangle.

  import { splitCompactRate } from './format';

  let {
    ringCls,
    kernelRunning,
    dragging,
    upBytes,
    downBytes,
    shownDelay,
    delayTesting,
    title,
    onpointerdown,
    onpointermove,
    onpointerup,
    onpointercancel,
    onclick,
  }: {
    ringCls: 'ok' | 'warn' | 'bad' | 'idle';
    kernelRunning: boolean;
    dragging: boolean;
    upBytes: number;
    downBytes: number;
    shownDelay: number | null;
    delayTesting: boolean;
    title: string;
    onpointerdown: (e: PointerEvent) => void;
    onpointermove: (e: PointerEvent) => void;
    onpointerup: (e: PointerEvent) => void;
    onpointercancel: () => void;
    onclick: () => void;
  } = $props();

  const svgUid = `cat-${Math.random().toString(36).slice(2, 8)}`;
  const clipId = `${svgUid}-clip`;
  const glassBgId = `${svgUid}-bg`;
  const earGradLId = `${svgUid}-ear-l`;
  const earGradRId = `${svgUid}-ear-r`;
  const rimGradId = `${svgUid}-rim`;
  const topGlintId = `${svgUid}-top-glint`;
  const cheekGlintId = `${svgUid}-cheek`;
  const sheenId = `${svgUid}-sheen`;
  const causticId = `${svgUid}-caustic`;
  const fadeLId = `${svgUid}-fade-l`;
  const fadeRId = `${svgUid}-fade-r`;

  const bodyPath =
    'M 43 18.8 C 58 15.8 86 15.8 101 18.8 C 107 12 113.5 6.2 118.5 6.6 C 123.5 7 125.6 15 127 25 C 135.5 30.5 138 39 138 47.5 C 138 61.2 126.5 70.4 104 71.6 C 84 72.4 60 72.4 40 71.6 C 17.5 70.4 6 61.2 6 47.5 C 6 39 8.5 30.5 17 25 C 18.4 15 20.5 7 25.5 6.6 C 30.5 6.2 37 12 43 18.8 Z';
  const waveLeft = 'M 1 6 H 9 L 12.5 8.8 L 16.5 1.8 L 20 10.2 L 23.5 4.8 L 26 6 H 32.5';
  const waveRight = 'M 3.5 6 H 10 L 12.5 4.8 L 16 10.2 L 19.5 1.8 L 23.5 8.8 L 27 6 H 35';

  let upParts = $derived(splitCompactRate(upBytes));
  let downParts = $derived(splitCompactRate(downBytes));
  let upActive = $derived(kernelRunning && upBytes > 0);
  let downActive = $derived(kernelRunning && downBytes > 0);
  let trafficActive = $derived(upActive || downActive);
</script>

<button
  type="button"
  class="cat-widget {ringCls}"
  class:dragging
  class:running={kernelRunning}
  aria-label={title}
  {title}
  {onpointerdown}
  {onpointermove}
  {onpointerup}
  {onpointercancel}
  {onclick}
>
  <svg
    class="cat-svg"
    viewBox="0 0 144 78"
    width="146"
    height="80"
    preserveAspectRatio="xMidYMid meet"
    fill="none"
    aria-hidden="true"
  >
    <defs>
      <clipPath id={clipId}>
        <path d={bodyPath} />
      </clipPath>

      <radialGradient id={glassBgId} cx="50%" cy="22%" r="78%" fx="50%" fy="14%">
        <stop offset="0%" stop-color="var(--cat-glass-top)" />
        <stop offset="52%" stop-color="var(--cat-glass-mid)" />
        <stop offset="100%" stop-color="var(--cat-glass-bot)" />
      </radialGradient>

      <linearGradient id={earGradLId} x1="21" y1="10" x2="38" y2="24" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="var(--cat-ear-hi)" />
        <stop offset="100%" stop-color="var(--cat-ear-lo)" />
      </linearGradient>

      <linearGradient id={earGradRId} x1="123" y1="10" x2="106" y2="24" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="var(--cat-ear-hi)" />
        <stop offset="100%" stop-color="var(--cat-ear-lo)" />
      </linearGradient>

      <linearGradient id={rimGradId} x1="0" y1="6.6" x2="0" y2="72" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="var(--cat-rim-core)" />
        <stop offset="48%" stop-color="var(--cat-rim)" />
        <stop offset="100%" stop-color="var(--cat-rim-core)" />
      </linearGradient>

      <linearGradient id={topGlintId} x1="72" y1="16" x2="72" y2="33" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="#ffffff" stop-opacity="0.46" />
        <stop offset="65%" stop-color="#cfefff" stop-opacity="0.08" />
        <stop offset="100%" stop-color="#ffffff" stop-opacity="0" />
      </linearGradient>

      <linearGradient id={cheekGlintId} x1="0" y1="25" x2="0" y2="58" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="#ffffff" stop-opacity="0.28" />
        <stop offset="55%" stop-color="#a8e8ff" stop-opacity="0.06" />
        <stop offset="100%" stop-color="#ffffff" stop-opacity="0" />
      </linearGradient>

      <radialGradient id={causticId} cx="50%" cy="50%" r="50%">
        <stop offset="0%" stop-color="var(--cat-rim-core)" stop-opacity="0.42" />
        <stop offset="65%" stop-color="var(--cat-rim)" stop-opacity="0.1" />
        <stop offset="100%" stop-color="var(--cat-rim)" stop-opacity="0" />
      </radialGradient>

      <linearGradient id={sheenId} x1="0" y1="0" x2="1" y2="0">
        <stop offset="0%" stop-color="#ffffff" stop-opacity="0" />
        <stop offset="50%" stop-color="#e0f7ff" stop-opacity="0.22" />
        <stop offset="100%" stop-color="#ffffff" stop-opacity="0" />
      </linearGradient>
    </defs>

    <!-- Interior layers clipped cleanly inside the cat-head glass silhouette -->
    <g clip-path={`url(#${clipId})`}>
      <path d={bodyPath} fill={`url(#${glassBgId})`} />

      <!-- Glowing inner cat-ear pockets -->
      <path
        class="ear-glow"
        d="M 21 23.8 C 22.3 16.2 24.4 10.8 27.3 10.8 C 30.2 10.8 35.1 15 39 19.6 C 32.7 20.6 26.5 22 21 23.8 Z"
        fill={`url(#${earGradLId})`}
      />
      <path
        class="ear-glow"
        d="M 123 23.8 C 121.7 16.2 119.6 10.8 116.7 10.8 C 113.8 10.8 108.9 15 105 19.6 C 111.3 20.6 117.5 22 123 23.8 Z"
        fill={`url(#${earGradRId})`}
      />

      <!-- Subtle forehead glass bridge separating ears from the dome -->
      <path
        d="M 17 25.4 C 38 17.5 106 17.5 127 25.4"
        stroke="var(--cat-rim-core)"
        stroke-opacity="0.26"
        stroke-width="0.9"
        stroke-linecap="round"
      />

      <!-- Curved dome & cheek glass specular highlights -->
      <ellipse cx="72" cy="23" rx="36" ry="7.8" fill={`url(#${topGlintId})`} />
      <path
        d="M 19 30 C 12 36.5 10.5 45.5 13 55.5 C 14.2 45.5 17.5 36.5 25 29 Z"
        fill={`url(#${cheekGlintId})`}
      />
      <path
        d="M 125 30 C 132 36.5 133.5 45.5 131 55.5 C 129.8 45.5 126.5 36.5 119 29 Z"
        fill={`url(#${cheekGlintId})`}
      />

      <!-- Soft bottom caustic pool inside the glass rim -->
      <ellipse cx="72" cy="69.5" rx="43" ry="5.5" fill={`url(#${causticId})`} />

      <!-- Hover glass sheen sweep -->
      <rect
        class="cat-sheen"
        x="-40"
        y="-12"
        width="30"
        height="108"
        transform="rotate(-18 0 0)"
        fill={`url(#${sheenId})`}
      />
    </g>

    <!-- Layered concentric neon rim (zero CSS outer shadow = zero clipping) -->
    <path
      class="rim-halo"
      d={bodyPath}
      stroke="var(--cat-rim)"
      stroke-width="4.2"
      stroke-linejoin="round"
    />
    <path
      class="rim-mid"
      d={bodyPath}
      stroke={`url(#${rimGradId})`}
      stroke-width="2.2"
      stroke-linejoin="round"
    />
    <path
      class="rim-core"
      d={bodyPath}
      stroke="var(--cat-rim-core)"
      stroke-width="1.1"
      stroke-linejoin="round"
    />

    <!-- Tiny crown & chin specular gleams echoing liquid glass -->
    <path
      d="M 61 17.2 C 67 16.6 77 16.6 83 17.2"
      stroke="#ffffff"
      stroke-opacity="0.78"
      stroke-width="1.2"
      stroke-linecap="round"
    />
    <path
      d="M 56 71.8 C 65 72.2 79 72.2 88 71.8"
      stroke="#ffffff"
      stroke-opacity="0.58"
      stroke-width="1.05"
      stroke-linecap="round"
    />
  </svg>

  <!-- Crisp foreground telemetry overlay aligned inside the glass dome -->
  <div class="cat-face" aria-hidden="true">
    <div class="cat-speeds">
      <div class="speed-col up" class:active={upActive}>
        <svg class="dir-icon" viewBox="0 0 12 12" fill="none">
          <path d="M6 1.5L9.4 5.2H7.3V8.4H4.7V5.2H2.6L6 1.5Z" fill="currentColor" />
          <path d="M2.5 10.3H9.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
        </svg>
        <div class="speed-readout num">
          <strong class="speed-num">{upParts.value}</strong>
          <span class="speed-unit">{upParts.unit}</span>
        </div>
      </div>

      <span class="cat-divider" class:flowing={trafficActive}></span>

      <div class="speed-col down" class:active={downActive}>
        <svg class="dir-icon" viewBox="0 0 12 12" fill="none">
          <path d="M6 8.5L2.6 4.8H4.7V1.6H7.3V4.8H9.4L6 8.5Z" fill="currentColor" />
          <path d="M2.5 10.3H9.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
        </svg>
        <div class="speed-readout num">
          <strong class="speed-num">{downParts.value}</strong>
          <span class="speed-unit">{downParts.unit}</span>
        </div>
      </div>
    </div>

    <div class="cat-bottom">
      <div class="ecg-wing left">
        <svg viewBox="0 0 36 12" preserveAspectRatio="xMaxYMid meet" fill="none">
          <defs>
            <linearGradient id={fadeLId} x1="0" y1="6" x2="36" y2="6" gradientUnits="userSpaceOnUse">
              {#if kernelRunning}
                <stop offset="0%" stop-color="var(--cat-ecg)" stop-opacity="0" />
                <stop offset="32%" stop-color="var(--cat-ecg)" stop-opacity="0.32" />
                <stop offset="100%" stop-color="var(--cat-ecg)" stop-opacity="0.95" />
              {:else}
                <stop offset="0%" stop-color="var(--cat-ecg)" stop-opacity="0" />
                <stop offset="100%" stop-color="var(--cat-ecg)" stop-opacity="0.55" />
              {/if}
            </linearGradient>
          </defs>
          {#if kernelRunning}
            <path
              d={waveLeft}
              stroke={`url(#${fadeLId})`}
              stroke-width="1.25"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
            <path
              class="ecg-pulse-l"
              d={waveLeft}
              stroke="var(--cat-ecg)"
              stroke-width="1.45"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
            <circle class="ecg-dot-l" cx="33.8" cy="6" r="1.35" fill="var(--cat-ecg)" />
          {:else}
            <path
              d="M 1 6 H 32.5"
              stroke={`url(#${fadeLId})`}
              stroke-width="1.15"
              stroke-linecap="round"
            />
            <circle cx="33.8" cy="6" r="1.15" fill="var(--cat-ecg)" opacity="0.6" />
          {/if}
        </svg>
      </div>

      <div class="cat-latency num">
        {#if kernelRunning && shownDelay !== null}
          {#if shownDelay < 0}
            <span class="lat-status bad">超时</span>
          {:else}
            <strong class="lat-val">{shownDelay}</strong>
            <span class="lat-unit">ms</span>
          {/if}
        {:else if kernelRunning && delayTesting}
          <span class="lat-status">测速中</span>
        {:else if kernelRunning}
          <span class="lat-status">— ms</span>
        {:else}
          <span class="lat-status idle">待机</span>
        {/if}
      </div>

      <div class="ecg-wing right">
        <svg viewBox="0 0 36 12" preserveAspectRatio="xMinYMid meet" fill="none">
          <defs>
            <linearGradient id={fadeRId} x1="0" y1="6" x2="36" y2="6" gradientUnits="userSpaceOnUse">
              {#if kernelRunning}
                <stop offset="0%" stop-color="var(--cat-ecg)" stop-opacity="0.95" />
                <stop offset="68%" stop-color="var(--cat-ecg)" stop-opacity="0.32" />
                <stop offset="100%" stop-color="var(--cat-ecg)" stop-opacity="0" />
              {:else}
                <stop offset="0%" stop-color="var(--cat-ecg)" stop-opacity="0.55" />
                <stop offset="100%" stop-color="var(--cat-ecg)" stop-opacity="0" />
              {/if}
            </linearGradient>
          </defs>
          {#if kernelRunning}
            <path
              d={waveRight}
              stroke={`url(#${fadeRId})`}
              stroke-width="1.25"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
            <path
              class="ecg-pulse-r"
              d={waveRight}
              stroke="var(--cat-ecg)"
              stroke-width="1.45"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
            <circle class="ecg-dot-r" cx="2.2" cy="6" r="1.35" fill="var(--cat-ecg)" />
          {:else}
            <path
              d="M 3.5 6 H 35"
              stroke={`url(#${fadeRId})`}
              stroke-width="1.15"
              stroke-linecap="round"
            />
            <circle cx="2.2" cy="6" r="1.15" fill="var(--cat-ecg)" opacity="0.6" />
          {/if}
        </svg>
      </div>
    </div>
  </div>
</button>

<style>
  .cat-widget {
    --cat-rim: #18b8ff;
    --cat-rim-core: #7ce8ff;
    --cat-ear-hi: #42ceff;
    --cat-ear-lo: #0a63cc;
    --cat-glass-top: #0d3272;
    --cat-glass-mid: #04163b;
    --cat-glass-bot: #020818;
    --cat-icon: #38e0ff;
    --cat-ecg: #3be8ff;
    --cat-ink: #f8fbff;
    --cat-lat: #e0f7ff;

    position: relative;
    width: 146px;
    height: 80px;
    padding: 0;
    margin: 0;
    border: none;
    background: transparent;
    box-shadow: none;
    overflow: visible;
    cursor: grab;
    touch-action: none;
    user-select: none;
    color: var(--cat-ink);
    transform-origin: center center;
    transition: transform 0.2s cubic-bezier(0.34, 1.56, 0.64, 1);
  }

  .cat-widget.ok {
    --cat-rim: #18b8ff;
    --cat-rim-core: #7ce8ff;
    --cat-ear-hi: #42ceff;
    --cat-ear-lo: #0a63cc;
    --cat-glass-top: #0d3272;
    --cat-glass-mid: #04163b;
    --cat-glass-bot: #020818;
    --cat-icon: #38e0ff;
    --cat-ecg: #3be8ff;
    --cat-ink: #f8fbff;
    --cat-lat: #e0f7ff;
  }

  .cat-widget.warn {
    --cat-rim: #f59e0b;
    --cat-rim-core: #fde68a;
    --cat-ear-hi: #fbbf24;
    --cat-ear-lo: #b45309;
    --cat-glass-top: #3a2912;
    --cat-glass-mid: #1d150b;
    --cat-glass-bot: #0c0804;
    --cat-icon: #fbbf24;
    --cat-ecg: #fcd34d;
    --cat-ink: #fffbeb;
    --cat-lat: #fde68a;
  }

  .cat-widget.bad {
    --cat-rim: #f43f5e;
    --cat-rim-core: #fda4af;
    --cat-ear-hi: #fb7185;
    --cat-ear-lo: #9f1239;
    --cat-glass-top: #3f1224;
    --cat-glass-mid: #200913;
    --cat-glass-bot: #0f0409;
    --cat-icon: #fb7185;
    --cat-ecg: #fda4af;
    --cat-ink: #fff1f2;
    --cat-lat: #fda4af;
  }

  .cat-widget.idle {
    --cat-rim: #64748b;
    --cat-rim-core: #cbd5e1;
    --cat-ear-hi: #64748b;
    --cat-ear-lo: #334155;
    --cat-glass-top: #1e293b;
    --cat-glass-mid: #0f172a;
    --cat-glass-bot: #070b14;
    --cat-icon: #94a3b8;
    --cat-ecg: #64748b;
    --cat-ink: #e2e8f0;
    --cat-lat: #94a3b8;
  }

  .cat-widget:hover:not(:disabled) {
    background: transparent;
    transform: scale(1.025);
  }

  .cat-widget.dragging,
  .cat-widget:active:not(:disabled) {
    background: transparent;
    cursor: grabbing;
    transform: scale(0.95);
  }

  .cat-svg {
    display: block;
    width: 146px;
    height: 80px;
    overflow: visible;
    pointer-events: none;
  }

  .rim-halo {
    opacity: 0.16;
  }

  .rim-mid {
    opacity: 0.45;
  }

  .rim-core {
    opacity: 0.96;
  }

  .cat-widget.running .rim-halo {
    animation: cat-halo-breathe 3.4s ease-in-out infinite;
  }

  .cat-widget.running .ear-glow {
    animation: cat-ear-breathe 3.4s ease-in-out infinite;
  }

  .cat-widget:hover:not(:disabled) .ear-glow {
    filter: brightness(1.16);
  }

  .cat-sheen {
    opacity: 0;
    transform: rotate(-18deg) translateX(0);
    transition: opacity 0.2s ease, transform 0.65s cubic-bezier(0.22, 1, 0.36, 1);
  }

  .cat-widget:hover:not(:disabled):not(.dragging) .cat-sheen {
    opacity: 1;
    transform: rotate(-18deg) translateX(215px);
  }

  @keyframes cat-halo-breathe {
    0%, 100% { opacity: 0.14; }
    50% { opacity: 0.26; }
  }

  @keyframes cat-ear-breathe {
    0%, 100% { opacity: 0.84; }
    50% { opacity: 1; }
  }

  /* ---- Foreground telemetry overlay ------------------------------------ */
  .cat-face {
    position: absolute;
    left: 12px;
    right: 12px;
    top: 21px;
    bottom: 8px;
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 5px;
    pointer-events: none;
  }

  .cat-speeds {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 1px minmax(0, 1fr);
    align-items: center;
    gap: 5px;
  }

  .speed-col {
    display: inline-flex;
    flex-direction: row;
    align-items: center;
    gap: 2px;
    min-width: 0;
    width: 100%;
  }

  .speed-col.up {
    justify-content: flex-end;
  }

  .speed-col.down {
    justify-content: flex-start;
  }

  .dir-icon {
    flex: none;
    width: 7.5px;
    height: 7.5px;
    color: var(--cat-icon);
    opacity: 0.86;
    transition: transform 0.2s ease, opacity 0.2s ease;
  }

  .speed-col.up.active .dir-icon {
    opacity: 1;
    animation: cat-nudge-up 1.5s ease-in-out infinite;
  }

  .speed-col.down.active .dir-icon {
    opacity: 1;
    animation: cat-nudge-down 1.5s ease-in-out infinite;
  }

  @keyframes cat-nudge-up {
    0%, 100% { transform: translateY(0); }
    50% { transform: translateY(-1.1px); }
  }

  @keyframes cat-nudge-down {
    0%, 100% { transform: translateY(0); }
    50% { transform: translateY(1.1px); }
  }

  .speed-readout {
    display: inline-flex;
    align-items: baseline;
    justify-content: center;
    gap: 1.5px;
    min-width: 0;
    white-space: nowrap;
    line-height: 1;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.55);
  }

  .speed-num {
    font-size: 13.5px;
    font-weight: 750;
    letter-spacing: -0.028em;
    color: var(--cat-ink);
  }

  .speed-unit {
    font-size: 7px;
    font-weight: 650;
    color: var(--cat-lat);
    opacity: 0.82;
  }

  .cat-divider {
    position: relative;
    width: 1px;
    height: 18px;
    background: linear-gradient(
      180deg,
      transparent 0%,
      color-mix(in srgb, var(--cat-rim-core) 78%, transparent) 50%,
      transparent 100%
    );
  }

  .cat-divider::after {
    content: '';
    position: absolute;
    left: 50%;
    top: 50%;
    width: 2.5px;
    height: 6px;
    border-radius: 999px;
    background: var(--cat-rim-core);
    transform: translate(-50%, -50%);
    opacity: 0.55;
  }

  .cat-divider.flowing::after {
    animation: cat-divider-pulse 1.8s ease-in-out infinite;
  }

  @keyframes cat-divider-pulse {
    0%, 100% {
      opacity: 0.42;
      transform: translate(-50%, -50%) scaleY(0.75);
    }
    50% {
      opacity: 1;
      transform: translate(-50%, -50%) scaleY(1.3);
    }
  }

  /* ---- Bottom centered latency flanked by symmetric zigzag pulse wings - */
  .cat-bottom {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
    align-items: center;
    gap: 4px;
    height: 13px;
    padding: 0 8px;
  }

  .ecg-wing {
    display: flex;
    align-items: center;
    min-width: 0;
    width: 100%;
  }

  .ecg-wing.left {
    justify-content: flex-end;
  }

  .ecg-wing.right {
    justify-content: flex-start;
  }

  .ecg-wing svg {
    display: block;
    width: 100%;
    max-width: 29px;
    height: 10px;
    overflow: visible;
  }

  .ecg-pulse-l {
    stroke-dasharray: 16 44;
    stroke-dashoffset: 60;
    animation: cat-ecg-sweep 2.4s linear infinite;
  }

  .ecg-pulse-r {
    stroke-dasharray: 16 44;
    stroke-dashoffset: 60;
    animation: cat-ecg-sweep 2.4s linear infinite;
    animation-delay: 0.72s;
  }

  .ecg-dot-l {
    animation: cat-dot-blink 2.4s ease-in-out infinite;
  }

  .ecg-dot-r {
    animation: cat-dot-blink 2.4s ease-in-out infinite;
    animation-delay: 0.72s;
  }

  @keyframes cat-ecg-sweep {
    from { stroke-dashoffset: 60; }
    to { stroke-dashoffset: 0; }
  }

  @keyframes cat-dot-blink {
    0%, 100% { opacity: 0.42; }
    50% { opacity: 1; }
  }

  .cat-latency {
    display: inline-flex;
    align-items: baseline;
    justify-content: center;
    gap: 1.5px;
    min-width: 0;
    line-height: 1;
    white-space: nowrap;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.5);
  }

  .lat-val {
    font-size: 11px;
    font-weight: 700;
    color: var(--cat-ink);
  }

  .lat-unit {
    font-size: 7.5px;
    font-weight: 600;
    color: var(--cat-lat);
    opacity: 0.82;
  }

  .lat-status {
    font-size: 9px;
    font-weight: 650;
    color: var(--cat-lat);
    opacity: 0.88;
  }

  .lat-status.bad {
    color: #fda4af;
  }

  .lat-status.idle {
    color: #cbd5e1;
    opacity: 0.78;
  }

  /* Pause continuous animations while dragging so movement stays silky */
  .cat-widget.dragging .rim-halo,
  .cat-widget.dragging .ear-glow,
  .cat-widget.dragging .speed-col.active .dir-icon,
  .cat-widget.dragging .cat-divider.flowing::after,
  .cat-widget.dragging .ecg-pulse-l,
  .cat-widget.dragging .ecg-pulse-r,
  .cat-widget.dragging .ecg-dot-l,
  .cat-widget.dragging .ecg-dot-r {
    animation-play-state: paused;
  }

  /* Honor reduced motion preference cleanly */
  :global(html[data-motion='reduced']) .cat-widget,
  :global(html[data-motion='reduced']) .cat-sheen,
  :global(html[data-motion='reduced']) .dir-icon {
    transition: none;
  }

  :global(html[data-motion='reduced']) .rim-halo,
  :global(html[data-motion='reduced']) .ear-glow,
  :global(html[data-motion='reduced']) .speed-col.active .dir-icon,
  :global(html[data-motion='reduced']) .cat-divider.flowing::after,
  :global(html[data-motion='reduced']) .ecg-pulse-l,
  :global(html[data-motion='reduced']) .ecg-pulse-r,
  :global(html[data-motion='reduced']) .ecg-dot-l,
  :global(html[data-motion='reduced']) .ecg-dot-r {
    animation: none;
  }

  :global(html[data-motion='reduced']) .ecg-pulse-l,
  :global(html[data-motion='reduced']) .ecg-pulse-r {
    stroke-dasharray: none;
    stroke-dashoffset: 0;
  }
</style>
