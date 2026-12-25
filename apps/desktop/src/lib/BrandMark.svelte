<script lang="ts">
  // Dual-state transparent PNG brand mark (#4 北极星芒 / Polaris Star).
  // Crossfades smoothly between the dormant slate icon (stopped) and the
  // luminous sapphire-cyan icon (running).
  import brandOn from '../assets/brand-icon.png';
  import brandOff from '../assets/brand-icon-off.png';

  interface Props {
    running?: boolean;
    size?: number;
    class?: string;
    drag?: boolean;
  }

  let { running = false, size = 20, class: cls = '', drag = false }: Props = $props();
</script>

<span
  class="brand-mark {cls}"
  style={`width:${size}px;height:${size}px`}
  aria-hidden="true"
  data-tauri-drag-region={drag ? '' : undefined}
>
  <img
    class="mark-img"
    class:show={!running}
    src={brandOff}
    alt=""
    width={size}
    height={size}
    draggable="false"
    data-tauri-drag-region={drag ? '' : undefined}
  />
  <img
    class="mark-img"
    class:show={running}
    src={brandOn}
    alt=""
    width={size}
    height={size}
    draggable="false"
    data-tauri-drag-region={drag ? '' : undefined}
  />
</span>

<style>
  .brand-mark {
    position: relative;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    vertical-align: middle;
  }

  .mark-img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
    opacity: 0;
    transform: scale(0.84);
    pointer-events: none;
    transition: opacity 0.28s var(--ease-spring), transform 0.36s var(--ease-bounce);
  }

  .mark-img.show {
    opacity: 1;
    transform: scale(1);
  }
</style>
