<script lang="ts">
  // Minimal 1.75px line icon set (inline SVG, no icon library).
  interface Props {
    name: string;
    size?: number;
    stroke?: number;
    class?: string;
  }
  let { name, size = 18, stroke = 1.75, class: cls = '' }: Props = $props();
</script>

<svg
  class="icon {cls}"
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill="none"
  stroke="currentColor"
  stroke-width={stroke}
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
>
  {#if name === 'dashboard'}
    <rect x="3" y="3" width="7" height="9" rx="1.6" />
    <rect x="14" y="3" width="7" height="5" rx="1.6" />
    <rect x="14" y="12" width="7" height="9" rx="1.6" />
    <rect x="3" y="16" width="7" height="5" rx="1.6" />
  {:else if name === 'globe'}
    <circle cx="12" cy="12" r="9" />
    <path d="M3 12h18" />
    <path d="M12 3a14 14 0 0 0 0 18a14 14 0 0 0 0-18" />
  {:else if name === 'layers'}
    <path d="M12 3 3 8l9 5 9-5-9-5Z" />
    <path d="m3 13 9 5 9-5" />
  {:else if name === 'logs'}
    <path d="m5 8 4 4-4 4" />
    <path d="M13 16h6" />
  {:else if name === 'settings'}
    <path d="M4 6h9" /><circle cx="16" cy="6" r="2" /><path d="M20 6h0" />
    <path d="M4 12h2" /><circle cx="9" cy="12" r="2" /><path d="M13 12h7" />
    <path d="M4 18h8" /><circle cx="15" cy="18" r="2" /><path d="M19 18h1" />
  {:else if name === 'sun'}
    <circle cx="12" cy="12" r="4" />
    <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
  {:else if name === 'moon'}
    <path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8Z" />
  {:else if name === 'power'}
    <path d="M12 3v9" />
    <path d="M6.4 6.4a8 8 0 1 0 11.2 0" />
  {:else if name === 'zap'}
    <path d="M13 2 4 14h6l-1 8 9-12h-6l1-8Z" />
  {:else if name === 'refresh'}
    <path d="M20 11a8 8 0 1 0-2.3 6.3" />
    <path d="M20 4v7h-7" />
  {:else if name === 'copy'}
    <rect x="9" y="9" width="11" height="11" rx="2" />
    <path d="M5 15V6a2 2 0 0 1 2-2h9" />
  {:else if name === 'trash'}
    <path d="M4 7h16" />
    <path d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2" />
    <path d="M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12" />
  {:else if name === 'shield'}
    <path d="M12 3 5 6v5c0 4.5 3 8 7 10 4-2 7-5.5 7-10V6l-7-3Z" />
  {:else if name === 'search'}
    <circle cx="11" cy="11" r="7" />
    <path d="m20 20-3.5-3.5" />
  {:else if name === 'check'}
    <path d="m5 12 5 5 9-10" />
  {:else if name === 'reset'}
    <path d="M3 12a9 9 0 1 0 3-6.7" />
    <path d="M3 4v5h5" />
  {:else if name === 'plus'}
    <path d="M12 5v14M5 12h14" />
  {:else if name === 'upload'}
    <path d="M12 19V5" />
    <path d="m6 11 6-6 6 6" />
  {:else if name === 'download'}
    <path d="M12 5v14" />
    <path d="m6 13 6 6 6-6" />
  {:else if name === 'target'}
    <circle cx="12" cy="12" r="7" />
    <circle cx="12" cy="12" r="2.4" />
    <path d="M12 2v3M12 19v3M2 12h3M19 12h3" />
  {:else if name === 'chevron'}
    <path d="m6 9 6 6 6-6" />
  {:else if name === 'x'}
    <path d="M6 6l12 12M18 6 6 18" />
  {:else if name === 'link'}
    <path d="M10 13a5 5 0 0 0 7 0l2-2a5 5 0 0 0-7-7l-1 1" />
    <path d="M14 11a5 5 0 0 0-7 0l-2 2a5 5 0 0 0 7 7l1-1" />
  {:else if name === 'clipboard'}
    <rect x="8" y="3" width="8" height="4" rx="1" />
    <path d="M8 5H6a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-2" />
  {:else if name === 'alert'}
    <path d="M12 4 3 20h18L12 4Z" />
    <path d="M12 10v4" />
    <circle cx="12" cy="17" r="0.7" fill="currentColor" />
  {:else if name === 'info'}
    <circle cx="12" cy="12" r="9" />
    <path d="M12 11v5" />
    <circle cx="12" cy="8" r="0.7" fill="currentColor" />
  {:else if name === 'chip'}
    <rect x="6" y="6" width="12" height="12" rx="2" />
    <path d="M9 2v3M15 2v3M9 19v3M15 19v3M2 9h3M2 15h3M19 9h3M19 15h3" />
  {:else if name === 'minus'}
    <circle cx="12" cy="12" r="9" />
    <path d="M8 12h8" />
  {:else if name === 'monitor'}
    <rect x="3" y="4" width="18" height="12" rx="2" />
    <path d="M8 20h8M12 16v4" />
  {:else if name === 'plug'}
    <path d="M9 3v5M15 3v5" />
    <path d="M6 8h12v3a6 6 0 0 1-12 0V8Z" />
    <path d="M12 17v4" />
  {:else if name === 'pause'}
    <rect x="7" y="5" width="3.5" height="14" rx="1" />
    <rect x="13.5" y="5" width="3.5" height="14" rx="1" />
  {:else if name === 'play'}
    <path d="M7 4.5v15l12-7.5-12-7.5Z" />
  {:else if name === 'stop'}
    <rect x="6.5" y="6.5" width="11" height="11" rx="2.8" fill="currentColor" stroke="none" />
  {:else if name === 'pin'}
    <path d="M9 4h6l-1 6 3.5 3v1.5h-11V13L10 10 9 4Z" />
    <path d="M12 14.5V21" />
  {:else if name === 'minimize'}
    <path d="M5 12h14" />
  {:else if name === 'maximize'}
    <rect x="5" y="5" width="14" height="14" rx="2.5" />
  {:else if name === 'restore'}
    <rect x="4" y="8" width="12" height="12" rx="2.5" />
    <path d="M8 8V6.5A2.5 2.5 0 0 1 10.5 4h7A2.5 2.5 0 0 1 20 6.5v7A2.5 2.5 0 0 1 17.5 16H16" />
  {:else if name === 'close'}
    <path d="M6 6l12 12M18 6 6 18" />
  {:else if name === 'palette'}
    <path d="M12 3a9 9 0 1 0 0 18c1.1 0 2-.9 2-2 0-.5-.2-1-.5-1.3-.3-.4-.5-.8-.5-1.2 0-1.1.9-2 2-2h1.5A4.5 4.5 0 0 0 21 10c0-3.9-4-7-9-7Z" />
    <circle cx="7.5" cy="10.5" r="1.2" fill="currentColor" />
    <circle cx="11" cy="7.5" r="1.2" fill="currentColor" />
    <circle cx="15" cy="8.5" r="1.2" fill="currentColor" />
  {:else if name === 'edit'}
    <path d="M4 20h4l10-10-4-4L4 16v4Z" />
    <path d="m13.5 6.5 4 4" />
  {:else if name === 'sidebar'}
    <rect x="3" y="4" width="18" height="16" rx="2.5" />
    <path d="M9 4v16" />
  {:else if name === 'chevron-left'}
    <path d="m14 6-6 6 6 6" />
  {:else if name === 'chevron-right'}
    <path d="m10 6 6 6-6 6" />
  {:else if name === 'arrow-right'}
    <path d="M5 12h14" />
    <path d="m13 6 6 6-6 6" />
  {:else if name === 'sort'}
    <path d="M7 4v16M7 20l-3-3M7 20l3-3" />
    <path d="M17 20V4M17 4l-3 3M17 4l3 3" />
  {:else if name === 'swap'}
    <path d="M4 8h15" />
    <path d="m15 4 4 4-4 4" />
    <path d="M20 16H5" />
    <path d="m9 12-4 4 4 4" />
  {:else if name === 'gauge'}
    <path d="M12 14l4-4" />
    <circle cx="12" cy="14" r="1.4" fill="currentColor" stroke="none" />
    <path d="M3.34 17A9.5 9.5 0 1 1 20.66 17" />
    <path d="M6.5 17h.01M17.5 17h.01" />
  {:else if name === 'route'}
    <circle cx="6" cy="18" r="2.2" />
    <circle cx="18" cy="6" r="2.2" />
    <circle cx="18" cy="18" r="2.2" />
    <path d="M8.2 18H15.8" />
    <path d="M6 15.8V12a4 4 0 0 1 4-4h5.8" />
  {:else if name === 'chart'}
    <path d="M4 20V10" />
    <path d="M10 20V4" />
    <path d="M16 20v-7" />
    <path d="M22 20H2" />
  {:else if name === 'cup'}
    <path d="M8 4h8v5a4 4 0 0 1-8 0V4Z" />
    <path d="M8 5H5v2a3 3 0 0 0 3 3" />
    <path d="M16 5h3v2a3 3 0 0 1-3 3" />
    <path d="M12 13v4" />
    <path d="M8 21h8" />
    <path d="M9.5 17h5" />
  {:else if name === 'clock'}
    <circle cx="12" cy="12" r="9" />
    <path d="M12 7v5l3 3" />
  {:else if name === 'broom'}
    <path d="m14.5 4.5 5 5" />
    <path d="M17.5 2.5 11 9l4 4 6.5-6.5" />
    <path d="M11 9 4.5 15.5a2 2 0 0 0 0 2.8l1.2 1.2a2 2 0 0 0 2.8 0L15 13" />
    <path d="m6.5 13.5 4 4" />
  {:else}
    <circle cx="12" cy="12" r="9" />
  {/if}
</svg>

<style>
  .icon {
    display: inline-block;
    flex: none;
    vertical-align: middle;
  }
</style>
