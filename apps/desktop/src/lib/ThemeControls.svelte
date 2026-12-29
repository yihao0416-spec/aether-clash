<script lang="ts">
  import type { Snippet } from 'svelte';
  import { theme, THEME_OPTIONS, THEME_PRESETS } from './theme.svelte';
  import Icon from './Icon.svelte';

  let { field }: { field: Snippet<[string, string, Snippet, boolean]> } = $props();

  const fields = [
    ['mode', '主题模式', '跟随 Windows 的深浅色设置，或手动固定'],
    ['seed', '主题配色', '选择预设色板，或用取色器自定义强调色'],
    ['pureBlack', '纯黑模式（AMOLED）', '深色模式下把画布换成纯黑，适合 OLED 屏幕'],
    ['borderStyle', '卡片边框', '整站卡片的描边样式'],
    ['cardRadius', '卡片圆角', '三档圆角实时预览'],
    ['density', '界面密度', '卡片间距与内边距、表格行高'],
    ['fontSize', '字体大小', '整站文字与图标标签的字号层级'],
    ['motion', '界面动效', '「减弱」关闭过渡与动画，更省电'],
  ] as const;
</script>

{#each fields as [key, title, hint] (key)}
  {#snippet control()}
    {#if key === 'seed'}
      <div class="swatches">
        {#each THEME_PRESETS as p (p.id)}
          <button
            type="button"
            class="swatch {theme.seed === p.seed ? 'active' : ''}"
            style={`background:${p.seed}`}
            title={p.name}
            aria-label={p.name}
            aria-pressed={theme.seed === p.seed}
            onclick={() => theme.setSeed(p.seed)}
          ></button>
        {/each}
        <label class="swatch custom" title="自定义颜色">
          <input
            type="color"
            value={theme.seed}
            aria-label="自定义主题色"
            oninput={(e) => theme.setSeed((e.currentTarget as HTMLInputElement).value)}
          />
          <Icon name="palette" size={14} />
        </label>
      </div>
    {:else if key === 'pureBlack'}
      <label class="switch">
        <input
          type="checkbox"
          checked={theme.pureBlack}
          disabled={theme.resolved !== 'dark'}
          aria-label="纯黑模式"
          onchange={(e) => theme.setPureBlack(e.currentTarget.checked)}
        />
        <span class="track"></span>
      </label>
    {:else}
      <div class="seg" role="group" aria-label={title}>
        {#each Object.entries(THEME_OPTIONS[key]) as [value, label] (value)}
          <button
            type="button"
            class:active={theme[key] === value}
            aria-pressed={theme[key] === value}
            onclick={() => theme.setOption(key, value)}
          >
            {label}
          </button>
        {/each}
      </div>
    {/if}
  {/snippet}
  {@render field(title, hint, control, key === 'pureBlack')}
{/each}

<style>
  .swatches {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    justify-content: flex-end;
  }

  .swatch {
    width: 26px;
    height: 26px;
    border-radius: 50%;
    border: 2px solid transparent;
    padding: 0;
    cursor: pointer;
    position: relative;
    transition: transform 0.2s var(--ease-bounce), border-color 0.16s ease, box-shadow 0.16s ease;
  }

  .swatch:hover {
    transform: scale(1.16);
  }

  .swatch.active {
    border-color: var(--text-strong);
    box-shadow: 0 0 0 2px var(--card) inset;
    transform: scale(1.08);
  }

  .swatch.custom {
    display: grid;
    place-items: center;
    background: var(--card-2);
    color: var(--muted);
    overflow: hidden;
  }

  .swatch.custom input {
    position: absolute;
    inset: 0;
    opacity: 0;
    cursor: pointer;
    padding: 0;
    width: 100%;
    height: 100%;
  }

  :global(.field) .swatches {
    justify-content: flex-start;
  }

  :global(.field) .swatch {
    width: 28px;
    height: 28px;
  }

  @media (max-width: 760px) {
    .swatches {
      justify-content: flex-start;
    }
  }
</style>
