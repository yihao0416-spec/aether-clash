<script lang="ts">
  // Horizontal glowing glass cat-ear dual-speed floating monitor (174×94).
  //
  // All neon rim layers live INSIDE the SVG viewBox with ≥ 4 px transparent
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
  const bodyPath =
    'M 52 22.5 C 71 19 103 19 122 22.5 C 129 14.5 137 7.5 143 8 C 149 8.5 151.5 18 153 30 C 163.5 36.5 167 47 167 57 C 167 73.5 153 84.8 126 86.2 C 102 87.2 72 87.2 48 86.2 C 21 84.8 7 73.5 7 57 C 7 47 10.5 36.5 21 30 C 22.5 18 25 8.5 31 8 C 37 7.5 45 14.5 52 22.5 Z';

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
    viewBox="0 0 174 94"
    width="174"
    height="94"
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

      <linearGradient id={earGradLId} x1="25" y1="12" x2="46" y2="29" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="var(--cat-ear-hi)" />
        <stop offset="100%" stop-color="var(--cat-ear-lo)" />
      </linearGradient>

      <linearGradient id={earGradRId} x1="149" y1="12" x2="128" y2="29" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="var(--cat-ear-hi)" />
        <stop offset="100%" stop-color="var(--cat-ear-lo)" />
      </linearGradient>

      <linearGradient id={rimGradId} x1="0" y1="8" x2="0" y2="87" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="var(--cat-rim-core)" />
        <stop offset="48%" stop-color="var(--cat-rim)" />
        <stop offset="100%" stop-color="var(--cat-rim-core)" />
      </linearGradient>

      <linearGradient id={topGlintId} x1="87" y1="19" x2="87" y2="39" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="#ffffff" stop-opacity="0.46" />
        <stop offset="65%" stop-color="#cfefff" stop-opacity="0.08" />
        <stop offset="100%" stop-color="#ffffff" stop-opacity="0" />
      </linearGradient>

      <linearGradient id={cheekGlintId} x1="0" y1="30" x2="0" y2="70" gradientUnits="userSpaceOnUse">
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
        d="M 25.5 28.5 C 27 19.5 29.5 13 33 13 C 36.5 13 42.5 18 47 23.5 C 39.5 24.8 32 26.5 25.5 28.5 Z"
        fill={`url(#${earGradLId})`}
      />
      <path
        class="ear-glow"
        d="M 148.5 28.5 C 147 19.5 144.5 13 141 13 C 137.5 13 131.5 18 127 23.5 C 134.5 24.8 142 26.5 148.5 28.5 Z"
        fill={`url(#${earGradRId})`}
      />

      <!-- Subtle forehead glass bridge separating ears from the dome -->
      <path
        d="M 21 30.5 C 46 21 128 21 153 30.5"
        stroke="var(--cat-rim-core)"
        stroke-opacity="0.26"
        stroke-width="1"
        stroke-linecap="round"
      />

      <!-- Curved dome & cheek glass specular highlights -->
      <ellipse cx="87" cy="27.5" rx="44" ry="9.5" fill={`url(#${topGlintId})`} />
      <path
        d="M 23 36 C 14.5 44 12.5 55 15.5 67 C 17 55 21 44 30 35 Z"
        fill={`url(#${cheekGlintId})`}
      />
      <path
        d="M 151 36 C 159.5 44 161.5 55 158.5 67 C 157 55 153 44 144 35 Z"
        fill={`url(#${cheekGlintId})`}
      />

      <!-- Soft bottom caustic pool inside the glass rim -->
      <ellipse cx="87" cy="84" rx="52" ry="6.5" fill={`url(#${causticId})`} />

      <!-- Hover glass sheen sweep -->
      <rect
        class="cat-sheen"
        x="-48"
        y="-14"
        width="36"
        height="128"
        transform="rotate(-18 0 0)"
        fill={`url(#${sheenId})`}
      />
    </g>

    <!-- Layered concentric neon rim (zero CSS outer shadow = zero clipping) -->
    <path
      class="rim-halo"
      d={bodyPath}
      stroke="var(--cat-rim)"
      stroke-width="5.2"
      stroke-linejoin="round"
    />
    <path
      class="rim-mid"
      d={bodyPath}
      stroke={`url(#${rimGradId})`}
      stroke-width="2.6"
      stroke-linejoin="round"
    />
    <path
      class="rim-core"
      d={bodyPath}
      stroke="var(--cat-rim-core)"
      stroke-width="1.25"
      stroke-linejoin="round"
    />

    <!-- Tiny crown & chin specular gleams echoing liquid glass -->
    <path
      d="M 74 20.6 C 81 19.9 93 19.9 100 20.6"
      stroke="#ffffff"
      stroke-opacity="0.78"
      stroke-width="1.35"
      stroke-linecap="round"
    />
    <path
      d="M 68 86.4 C 79 86.9 95 86.9 106 86.4"
      stroke="#ffffff"
      stroke-opacity="0.58"
      stroke-width="1.15"
      stroke-linecap="round"
    />
  </svg>

  <!-- Crisp foreground telemetry overlay aligned inside the glass dome -->
  <div class="cat-face" aria-hidden="true">
    <div class="cat-speeds">
      <div class="speed-col up" class:active={upActive}>
        <svg class="dir-icon" viewBox="0 0 12 12" width="11" height="11" fill="none">
          <path d="M6 1.6L9.2 5H7.2V8.2H4.8V5H2.8L6 1.6Z" fill="currentColor" />
          <path d="M2.6 10.1H9.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
        </svg>
        <div class="speed-readout num">
          <strong class="speed-num">{upParts.value}</strong>
          <span class="speed-unit">{upParts.unit}</span>
        </div>
      </div>

      <span class="cat-divider" class:flowing={trafficActive}></span>

      <div class="speed-col down" class:active={downActive}>
        <svg class="dir-icon" viewBox="0 0 12 12" width="11" height="11" fill="none">
          <path d="M6 8.3L2.8 4.9H4.8V1.7H7.2V4.9H9.2L6 8.3Z" fill="currentColor" />
          <path d="M2.6 10.1H9.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
        </svg>
        <div class="speed-readout num">
          <strong class="speed-num">{downParts.value}</strong>
          <span class="speed-unit">{downParts.unit}</span>
        </div>
      </div>
    </div>

    <div class="cat-bottom">
      <div class="ecg-wrap">
        <span class="ecg-hairline"></span>
        <svg class="ecg-svg" viewBox="0 0 44 14" width="42" height="13" fill="none">
          {#if kernelRunning}
            <path
              class="ecg-track"
              d="M 2 7 H 13 L 16 9.5 L 20.5 2 L 24.5 12 L 28 6 L 31 7 H 39"
              stroke="var(--cat-ecg)"
              stroke-opacity="0.28"
              stroke-width="1.3"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
            <path
              class="ecg-pulse"
              d="M 2 7 H 13 L 16 9.5 L 20.5 2 L 24.5 12 L 28 6 L 31 7 H 39"
              stroke="var(--cat-ecg)"
              stroke-width="1.5"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
            <circle class="ecg-dot" cx="40.5" cy="7" r="1.5" fill="var(--cat-ecg)" />
          {:else}
            <path
              d="M 3 7 H 38"
              stroke="var(--cat-ecg)"
              stroke-opacity="0.45"
              stroke-width="1.2"
              stroke-linecap="round"
            />
            <circle cx="40.5" cy="7" r="1.3" fill="var(--cat-ecg)" opacity="0.55" />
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
        <span class="ecg-hairline right"></span>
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
    width: 174px;
    height: 94px;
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
    width: 174px;
    height: 94px;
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
    transform: rotate(-18deg) translateX(250px);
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
    left: 16px;
    right: 16px;
    top: 24px;
    bottom: 9px;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    pointer-events: none;
  }

  .cat-speeds {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 1px minmax(0, 1fr);
    align-items: center;
    gap: 6px;
    padding-top: 3px;
  }

  .speed-col {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    min-width: 0;
  }

  .dir-icon {
    color: var(--cat-icon);
    opacity: 0.78;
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
    50% { transform: translateY(-1.5px); }
  }

  @keyframes cat-nudge-down {
    0%, 100% { transform: translateY(0); }
    50% { transform: translateY(1.5px); }
  }

  .speed-readout {
    display: inline-flex;
    align-items: baseline;
    justify-content: center;
    gap: 2px;
    min-width: 0;
    max-width: 100%;
    white-space: nowrap;
    line-height: 1;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.55);
  }

  .speed-num {
    font-size: 16.5px;
    font-weight: 750;
    letter-spacing: -0.02em;
    color: var(--cat-ink);
  }

  .speed-unit {
    font-size: 7.5px;
    font-weight: 650;
    color: var(--cat-lat);
    opacity: 0.8;
  }

  .cat-divider {
    position: relative;
    width: 1px;
    height: 32px;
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
    width: 3px;
    height: 8px;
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

  /* ---- Bottom ECG & latency row ---------------------------------------- */
  .cat-bottom {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    align-items: center;
    gap: 6px;
    height: 17px;
    padding: 0 3px 1px;
  }

  .ecg-wrap {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 4px;
    min-width: 0;
  }

  .ecg-hairline {
    flex: 1;
    min-width: 6px;
    height: 1px;
    background: linear-gradient(
      90deg,
      transparent,
      color-mix(in srgb, var(--cat-ecg) 58%, transparent)
    );
    opacity: 0.65;
  }

  .ecg-hairline.right {
    background: linear-gradient(
      90deg,
      color-mix(in srgb, var(--cat-ecg) 58%, transparent),
      transparent
    );
  }

  .ecg-svg {
    flex: none;
    display: block;
    overflow: visible;
  }

  .ecg-pulse {
    stroke-dasharray: 22 42;
    stroke-dashoffset: 64;
    animation: cat-ecg-flow 2.2s linear infinite;
  }

  .ecg-dot {
    animation: cat-dot-blink 2.2s ease-in-out infinite;
  }

  @keyframes cat-ecg-flow {
    from { stroke-dashoffset: 64; }
    to { stroke-dashoffset: 0; }
  }

  @keyframes cat-dot-blink {
    0%, 100% { opacity: 0.45; }
    55% { opacity: 1; }
  }

  .cat-latency {
    display: flex;
    align-items: baseline;
    justify-content: center;
    gap: 2px;
    min-width: 0;
    line-height: 1;
    white-space: nowrap;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.5);
  }

  .lat-val {
    font-size: 11.5px;
    font-weight: 700;
    color: var(--cat-ink);
  }

  .lat-unit {
    font-size: 8.5px;
    font-weight: 600;
    color: var(--cat-lat);
    opacity: 0.8;
    margin-right: 4px;
  }

  .lat-status {
    font-size: 9.5px;
    font-weight: 650;
    color: var(--cat-lat);
    opacity: 0.88;
    margin-right: 4px;
  }

  .lat-status.bad {
    color: #fda4af;
  }

  .lat-status.idle {
    color: #cbd5e1;
    opacity: 0.72;
  }

  /* Pause continuous animations while dragging so movement stays silky */
  .cat-widget.dragging .rim-halo,
  .cat-widget.dragging .ear-glow,
  .cat-widget.dragging .speed-col.active .dir-icon,
  .cat-widget.dragging .cat-divider.flowing::after,
  .cat-widget.dragging .ecg-pulse,
  .cat-widget.dragging .ecg-dot {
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
  :global(html[data-motion='reduced']) .ecg-pulse,
  :global(html[data-motion='reduced']) .ecg-dot {
    animation: none;
  }

  :global(html[data-motion='reduced']) .ecg-pulse {
    stroke-dasharray: none;
    stroke-dashoffset: 0;
  }
</style>
