<script lang="ts">
  // Crisp inline SVG country / region flags (zero external images, zero font
  // dependency — Windows does not render coloured emoji flags).
  import Icon from './Icon.svelte';

  interface Props {
    code: string | null | undefined;
    size?: number;
    shape?: 'circle' | 'rect';
    class?: string;
  }

  let { code, size = 28, shape = 'circle', class: cls = '' }: Props = $props();

  const clipId = `flag-clip-${Math.random().toString(36).slice(2, 9)}`;

  let iso = $derived.by(() => {
    const c = (code ?? '').trim().toUpperCase();
    if (c === 'UK') return 'GB';
    return /^[A-Z]{2}$/.test(c) ? c : '';
  });

  const KNOWN = new Set([
    'HK', 'TW', 'JP', 'SG', 'US', 'KR', 'GB', 'DE', 'FR', 'CA', 'AU', 'NL', 'RU',
    'CN', 'IN', 'TR', 'MY', 'TH', 'VN', 'PH', 'ID', 'BR', 'CH', 'SE', 'FI', 'IT',
    'ES', 'PL', 'UA', 'MO', 'AR', 'AE', 'IE', 'NO', 'DK', 'AT', 'BE', 'MX', 'NZ',
  ]);

  let isKnown = $derived(KNOWN.has(iso));
  let width = $derived(size);
  let height = $derived(shape === 'circle' ? size : Math.max(10, Math.round(size * 0.72)));
  let vbW = $derived(shape === 'circle' ? 24 : 28);
  let vbH = $derived(shape === 'circle' ? 24 : 20);
  let fx = $derived(shape === 'circle' ? -2 : 0);
  let fy = $derived(shape === 'circle' ? 0 : 0);
  let fw = $derived(28);
  let fh = $derived(shape === 'circle' ? 24 : 20);
</script>

{#if isKnown}
  <span
    class="flag-box {shape} {cls}"
    style={`width:${width}px;height:${height}px`}
    aria-hidden="true"
  >
    <svg
      width={width}
      height={height}
      viewBox={`0 0 ${vbW} ${vbH}`}
      preserveAspectRatio="xMidYMid slice"
    >
      <defs>
        <clipPath id={clipId}>
          {#if shape === 'circle'}
            <circle cx="12" cy="12" r="12" />
          {:else}
            <rect x="0" y="0" width={vbW} height={vbH} rx="2.5" />
          {/if}
        </clipPath>
      </defs>
      <g clip-path={`url(#${clipId})`}>
        <svg x={fx} y={fy} width={fw} height={fh} viewBox="0 0 28 20" preserveAspectRatio="xMidYMid slice">
          {#if iso === 'HK'}
            <rect width="28" height="20" fill="#DE2910" />
            <g transform="translate(14 10)" fill="#FFFFFF">
              <path d="M0-1.2 C-1.8-3 -2-5.4-0.3-6.6 C0.8-5.4 0.9-3.2 0-1.2Z" />
              <path d="M0-1.2 C-1.8-3 -2-5.4-0.3-6.6 C0.8-5.4 0.9-3.2 0-1.2Z" transform="rotate(72)" />
              <path d="M0-1.2 C-1.8-3 -2-5.4-0.3-6.6 C0.8-5.4 0.9-3.2 0-1.2Z" transform="rotate(144)" />
              <path d="M0-1.2 C-1.8-3 -2-5.4-0.3-6.6 C0.8-5.4 0.9-3.2 0-1.2Z" transform="rotate(216)" />
              <path d="M0-1.2 C-1.8-3 -2-5.4-0.3-6.6 C0.8-5.4 0.9-3.2 0-1.2Z" transform="rotate(288)" />
              <circle r="0.8" fill="#DE2910" />
            </g>
          {:else if iso === 'TW'}
            <rect width="28" height="20" fill="#FE0000" />
            <rect width="14" height="10" fill="#000095" />
            <g transform="translate(7 5)" fill="#FFFFFF">
              <polygon points="0,-3.6 0.65,-1.5 2.5,-2.6 1.5,-0.65 3.6,0 1.5,0.65 2.5,2.6 0.65,1.5 0,3.6 -0.65,1.5 -2.5,2.6 -1.5,0.65 -3.6,0 -1.5,-0.65 -2.5,-2.6 -0.65,-1.5" />
              <circle r="1.7" fill="#000095" />
              <circle r="1.25" fill="#FFFFFF" />
            </g>
          {:else if iso === 'JP'}
            <rect width="28" height="20" fill="#FFFFFF" />
            <circle cx="14" cy="10" r="5.6" fill="#BC002D" />
          {:else if iso === 'SG'}
            <rect width="28" height="10" fill="#EF3340" />
            <rect y="10" width="28" height="10" fill="#FFFFFF" />
            <circle cx="7" cy="5.2" r="3.2" fill="#FFFFFF" />
            <circle cx="8.2" cy="5.2" r="2.7" fill="#EF3340" />
            <circle cx="10.2" cy="3.6" r="0.55" fill="#FFFFFF" />
            <circle cx="11.6" cy="4.7" r="0.55" fill="#FFFFFF" />
            <circle cx="11.1" cy="6.4" r="0.55" fill="#FFFFFF" />
            <circle cx="9.3" cy="6.4" r="0.55" fill="#FFFFFF" />
            <circle cx="8.8" cy="4.7" r="0.55" fill="#FFFFFF" />
          {:else if iso === 'US'}
            <rect width="28" height="20" fill="#FFFFFF" />
            <rect y="0" width="28" height="1.54" fill="#B22234" />
            <rect y="3.08" width="28" height="1.54" fill="#B22234" />
            <rect y="6.16" width="28" height="1.54" fill="#B22234" />
            <rect y="9.24" width="28" height="1.54" fill="#B22234" />
            <rect y="12.32" width="28" height="1.54" fill="#B22234" />
            <rect y="15.4" width="28" height="1.54" fill="#B22234" />
            <rect y="18.46" width="28" height="1.54" fill="#B22234" />
            <rect width="12.5" height="10.78" fill="#3C3B6E" />
            <g fill="#FFFFFF">
              <circle cx="2.2" cy="2.1" r="0.65" /><circle cx="4.9" cy="2.1" r="0.65" /><circle cx="7.6" cy="2.1" r="0.65" /><circle cx="10.3" cy="2.1" r="0.65" />
              <circle cx="3.5" cy="4.2" r="0.65" /><circle cx="6.2" cy="4.2" r="0.65" /><circle cx="8.9" cy="4.2" r="0.65" />
              <circle cx="2.2" cy="6.3" r="0.65" /><circle cx="4.9" cy="6.3" r="0.65" /><circle cx="7.6" cy="6.3" r="0.65" /><circle cx="10.3" cy="6.3" r="0.65" />
              <circle cx="3.5" cy="8.4" r="0.65" /><circle cx="6.2" cy="8.4" r="0.65" /><circle cx="8.9" cy="8.4" r="0.65" />
            </g>
          {:else if iso === 'KR'}
            <rect width="28" height="20" fill="#FFFFFF" />
            <g transform="translate(14 10) rotate(-33)">
              <circle r="4.8" fill="#CD2E3A" />
              <path d="M-4.8 0a4.8 4.8 0 0 0 9.6 0a2.4 2.4 0 0 0-4.8 0a2.4 2.4 0 0 1-4.8 0Z" fill="#0047A0" />
            </g>
            <g stroke="#111111" stroke-width="0.9">
              <path d="M5.2 4.8l2.6-2M6.2 6l2.6-2M7.2 7.2l2.6-2" />
              <path d="M18.2 14.8l2.6-2M19.2 16l2.6-2M20.2 17.2l2.6-2" />
              <path d="M20.2 2.8l2.6 2M19.2 4l2.6 2M18.2 5.2l2.6 2" />
              <path d="M7.2 12.8l2.6 2M6.2 14l2.6 2M5.2 15.2l2.6 2" />
            </g>
          {:else if iso === 'GB'}
            <rect width="28" height="20" fill="#012169" />
            <path d="M0 0L28 20M28 0L0 20" stroke="#FFFFFF" stroke-width="3.6" />
            <path d="M0 0L28 20M28 0L0 20" stroke="#C8102E" stroke-width="2" />
            <path d="M14 0V20M0 10H28" stroke="#FFFFFF" stroke-width="5.6" />
            <path d="M14 0V20M0 10H28" stroke="#C8102E" stroke-width="3.2" />
          {:else if iso === 'DE'}
            <rect width="28" height="6.67" fill="#111111" />
            <rect y="6.67" width="28" height="6.67" fill="#DD0000" />
            <rect y="13.33" width="28" height="6.67" fill="#FFCE00" />
          {:else if iso === 'FR'}
            <rect width="9.34" height="20" fill="#002395" />
            <rect x="9.34" width="9.33" height="20" fill="#FFFFFF" />
            <rect x="18.67" width="9.33" height="20" fill="#ED2939" />
          {:else if iso === 'IT'}
            <rect width="9.34" height="20" fill="#009246" />
            <rect x="9.34" width="9.33" height="20" fill="#FFFFFF" />
            <rect x="18.67" width="9.33" height="20" fill="#CE2B37" />
          {:else if iso === 'IE'}
            <rect width="9.34" height="20" fill="#169B62" />
            <rect x="9.34" width="9.33" height="20" fill="#FFFFFF" />
            <rect x="18.67" width="9.33" height="20" fill="#FF883E" />
          {:else if iso === 'BE'}
            <rect width="9.34" height="20" fill="#111111" />
            <rect x="9.34" width="9.33" height="20" fill="#FDDA24" />
            <rect x="18.67" width="9.33" height="20" fill="#EF3340" />
          {:else if iso === 'NL'}
            <rect width="28" height="6.67" fill="#AE1C28" />
            <rect y="6.67" width="28" height="6.67" fill="#FFFFFF" />
            <rect y="13.33" width="28" height="6.67" fill="#21468B" />
          {:else if iso === 'RU'}
            <rect width="28" height="6.67" fill="#FFFFFF" />
            <rect y="6.67" width="28" height="6.67" fill="#0039A6" />
            <rect y="13.33" width="28" height="6.67" fill="#D52B1E" />
          {:else if iso === 'AT'}
            <rect width="28" height="6.67" fill="#ED2939" />
            <rect y="6.67" width="28" height="6.67" fill="#FFFFFF" />
            <rect y="13.33" width="28" height="6.67" fill="#ED2939" />
          {:else if iso === 'CN'}
            <rect width="28" height="20" fill="#DE2910" />
            <polygon points="5.5,3 6.2,5.1 8.4,5.1 6.6,6.4 7.3,8.5 5.5,7.2 3.7,8.5 4.4,6.4 2.6,5.1 4.8,5.1" fill="#FFDE00" />
            <circle cx="10.2" cy="2.8" r="0.85" fill="#FFDE00" />
            <circle cx="12" cy="4.6" r="0.85" fill="#FFDE00" />
            <circle cx="12" cy="7.2" r="0.85" fill="#FFDE00" />
            <circle cx="10.2" cy="9" r="0.85" fill="#FFDE00" />
          {:else if iso === 'CA'}
            <rect width="7" height="20" fill="#D80621" />
            <rect x="7" width="14" height="20" fill="#FFFFFF" />
            <rect x="21" width="7" height="20" fill="#D80621" />
            <path d="M14 4.5l1.1 2.7 2.2-.7-.8 2.2 2 .9-1.8 1.6.4 1.6-2.5-.3v2.6h-1.2v-2.6l-2.5.3.4-1.6-1.8-1.6 2-.9-.8-2.2 2.2.7Z" fill="#D80621" />
          {:else if iso === 'AU' || iso === 'NZ'}
            <rect width="28" height="20" fill="#012169" />
            <path d="M0 0L13 10M13 0L0 10" stroke="#FFFFFF" stroke-width="2.2" />
            <path d="M0 0L13 10M13 0L0 10" stroke="#C8102E" stroke-width="1.1" />
            <path d="M6.5 0V10M0 5H13" stroke="#FFFFFF" stroke-width="3.2" />
            <path d="M6.5 0V10M0 5H13" stroke="#C8102E" stroke-width="1.8" />
            <g fill={iso === 'NZ' ? '#C8102E' : '#FFFFFF'}>
              <circle cx="20.5" cy="4.8" r="1.1" /><circle cx="24" cy="8.2" r="1.05" />
              <circle cx="17.8" cy="9.2" r="1.05" /><circle cx="21" cy="14.5" r="1.25" />
            </g>
            {#if iso === 'AU'}
              <circle cx="6.5" cy="15" r="1.9" fill="#FFFFFF" />
            {/if}
          {:else if iso === 'CH'}
            <rect width="28" height="20" fill="#D52B1E" />
            <rect x="11.5" y="4.2" width="5" height="11.6" fill="#FFFFFF" />
            <rect x="8.2" y="7.5" width="11.6" height="5" fill="#FFFFFF" />
          {:else if iso === 'SE'}
            <rect width="28" height="20" fill="#006AA7" />
            <rect x="8.5" width="3.8" height="20" fill="#FECC00" />
            <rect y="8.1" width="28" height="3.8" fill="#FECC00" />
          {:else if iso === 'FI'}
            <rect width="28" height="20" fill="#FFFFFF" />
            <rect x="8.5" width="4" height="20" fill="#003580" />
            <rect y="8" width="28" height="4" fill="#003580" />
          {:else if iso === 'DK'}
            <rect width="28" height="20" fill="#C60C30" />
            <rect x="8.5" width="3.4" height="20" fill="#FFFFFF" />
            <rect y="8.3" width="28" height="3.4" fill="#FFFFFF" />
          {:else if iso === 'NO'}
            <rect width="28" height="20" fill="#BA0C2F" />
            <rect x="7.8" width="5.2" height="20" fill="#FFFFFF" />
            <rect y="7.4" width="28" height="5.2" fill="#FFFFFF" />
            <rect x="9.1" width="2.6" height="20" fill="#00205B" />
            <rect y="8.7" width="28" height="2.6" fill="#00205B" />
          {:else if iso === 'IN'}
            <rect width="28" height="6.67" fill="#FF9933" />
            <rect y="6.67" width="28" height="6.67" fill="#FFFFFF" />
            <rect y="13.33" width="28" height="6.67" fill="#138808" />
            <circle cx="14" cy="10" r="2.2" fill="none" stroke="#000080" stroke-width="0.9" />
            <circle cx="14" cy="10" r="0.6" fill="#000080" />
          {:else if iso === 'TR'}
            <rect width="28" height="20" fill="#E30A17" />
            <circle cx="11.5" cy="10" r="4.6" fill="#FFFFFF" />
            <circle cx="12.7" cy="10" r="3.7" fill="#E30A17" />
            <polygon points="17.8,10 19.6,10.6 18.5,12.1 18.5,7.9 19.6,9.4" fill="#FFFFFF" />
          {:else if iso === 'MY'}
            <rect width="28" height="20" fill="#FFFFFF" />
            <rect y="0" width="28" height="2" fill="#CC0001" /><rect y="4" width="28" height="2" fill="#CC0001" />
            <rect y="8" width="28" height="2" fill="#CC0001" /><rect y="12" width="28" height="2" fill="#CC0001" />
            <rect y="16" width="28" height="2" fill="#CC0001" />
            <rect width="14" height="11" fill="#010066" />
            <circle cx="6.2" cy="5.5" r="3.3" fill="#FFCC00" />
            <circle cx="7.2" cy="5.5" r="2.7" fill="#010066" />
            <circle cx="9.8" cy="5.5" r="1.4" fill="#FFCC00" />
          {:else if iso === 'TH'}
            <rect width="28" height="20" fill="#A51931" />
            <rect y="3.3" width="28" height="13.4" fill="#FFFFFF" />
            <rect y="6.6" width="28" height="6.8" fill="#2D2A4A" />
          {:else if iso === 'VN'}
            <rect width="28" height="20" fill="#DA251D" />
            <polygon points="14,4.2 15.4,8.6 20,8.6 16.3,11.3 17.7,15.7 14,13 10.3,15.7 11.7,11.3 8,8.6 12.6,8.6" fill="#FFFF00" />
          {:else if iso === 'ID'}
            <rect width="28" height="10" fill="#CE1126" />
            <rect y="10" width="28" height="10" fill="#FFFFFF" />
          {:else if iso === 'PL'}
            <rect width="28" height="10" fill="#FFFFFF" />
            <rect y="10" width="28" height="10" fill="#DC143C" />
          {:else if iso === 'UA'}
            <rect width="28" height="10" fill="#0057B7" />
            <rect y="10" width="28" height="10" fill="#FFD700" />
          {:else if iso === 'PH'}
            <rect width="28" height="10" fill="#0038A8" />
            <rect y="10" width="28" height="10" fill="#CE1126" />
            <polygon points="0,0 13,10 0,20" fill="#FFFFFF" />
            <circle cx="4.5" cy="10" r="2" fill="#FCD116" />
          {:else if iso === 'BR'}
            <rect width="28" height="20" fill="#009C3B" />
            <polygon points="14,2.4 24.6,10 14,17.6 3.4,10" fill="#FFDF00" />
            <circle cx="14" cy="10" r="4.1" fill="#002776" />
            <path d="M10.1 9.5c2.4-.9 5.5-.4 7.8.9" fill="none" stroke="#FFFFFF" stroke-width="0.9" />
          {:else if iso === 'ES'}
            <rect width="28" height="20" fill="#AA151B" />
            <rect y="5" width="28" height="10" fill="#F1BF00" />
            <rect x="6" y="7.5" width="3" height="5" rx="0.8" fill="#AA151B" />
          {:else if iso === 'MO'}
            <rect width="28" height="20" fill="#00785E" />
            <circle cx="14" cy="10.2" r="4.2" fill="#FFFFFF" opacity="0.92" />
            <circle cx="14" cy="10.2" r="2.2" fill="#00785E" />
            <circle cx="14" cy="4.4" r="0.9" fill="#FFDE00" />
          {:else if iso === 'AR'}
            <rect width="28" height="6.67" fill="#74ACDF" />
            <rect y="6.67" width="28" height="6.67" fill="#FFFFFF" />
            <rect y="13.33" width="28" height="6.67" fill="#74ACDF" />
            <circle cx="14" cy="10" r="2" fill="#F6B40E" />
          {:else if iso === 'AE'}
            <rect width="7" height="20" fill="#EF3340" />
            <rect x="7" width="21" height="6.67" fill="#00732F" />
            <rect x="7" y="6.67" width="21" height="6.67" fill="#FFFFFF" />
            <rect x="7" y="13.33" width="21" height="6.67" fill="#111111" />
          {:else if iso === 'MX'}
            <rect width="9.34" height="20" fill="#006847" />
            <rect x="9.34" width="9.33" height="20" fill="#FFFFFF" />
            <rect x="18.67" width="9.33" height="20" fill="#CE1126" />
            <circle cx="14" cy="10" r="2.2" fill="#9E7B4F" />
          {/if}
        </svg>
      </g>
    </svg>
  </span>
{:else if iso}
  <span
    class="flag-fallback {shape} {cls}"
    style={`width:${width}px;height:${height}px;font-size:${Math.max(8, Math.round(height * 0.44))}px`}
    aria-hidden="true"
  >
    {iso}
  </span>
{:else}
  <span
    class="flag-fallback {shape} {cls}"
    style={`width:${width}px;height:${height}px`}
    aria-hidden="true"
  >
    <Icon name="globe" size={Math.max(11, Math.round(height * 0.52))} />
  </span>
{/if}

<style>
  .flag-box {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    overflow: hidden;
    position: relative;
    line-height: 0;
  }

  .flag-box.circle {
    border-radius: 50%;
    box-shadow: 0 0 0 1px var(--line-strong);
  }

  .flag-box.rect {
    border-radius: 2.5px;
    box-shadow: 0 0 0 1px var(--line);
  }

  .flag-box svg {
    display: block;
    width: 100%;
    height: 100%;
  }

  .flag-fallback {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    background: var(--card-2);
    color: var(--muted);
    font-weight: 700;
    letter-spacing: 0.02em;
    box-shadow: inset 0 0 0 1px var(--line);
  }

  .flag-fallback.circle {
    border-radius: 50%;
  }

  .flag-fallback.rect {
    border-radius: 2.5px;
  }
</style>
