<script module lang="ts">
  let nextDrawerId = 1;
  const openDrawers: number[] = [];
</script>

<script lang="ts">
  // Unified right-hand slide-over sheet used across Aether Clash:
  // a blurred scrim on the left, a rounded sheet on the right, circular ✕ +
  // title + optional round actions in the header, and an optional sticky footer.
  //
  // Maintains a stack of open drawer IDs so only the topmost sheet handles Esc.
  import { onMount, type Snippet } from 'svelte';
  import Icon from './Icon.svelte';

  interface Props {
    title: string;
    subtitle?: string;
    scrollable?: boolean;
    width?: string;
    zIndex?: string;
    closable?: boolean;
    scrim?: 'default' | 'subtle';
    role?: 'dialog' | 'alertdialog';
    autoFocus?: boolean;
    onclose: () => void;
    actions?: Snippet;
    footer?: Snippet;
    children?: Snippet;
  }

  let {
    title,
    subtitle = '',
    scrollable = true,
    width = '460px',
    zIndex = 'var(--z-drawer)',
    closable = true,
    scrim = 'default',
    role = 'dialog',
    autoFocus = true,
    onclose,
    actions,
    footer,
    children,
  }: Props = $props();

  let panelEl = $state<HTMLElement | undefined>(undefined);
  let previousFocus: HTMLElement | null = null;
  const myId = nextDrawerId++;

  function requestClose(): void {
    if (closable) onclose();
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.key !== 'Escape') return;
    if (openDrawers[openDrawers.length - 1] !== myId) return;
    e.preventDefault();
    e.stopPropagation();
    requestClose();
  }

  onMount(() => {
    openDrawers.push(myId);
    previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (autoFocus) {
      panelEl?.focus({ preventScroll: true });
    }
    return () => {
      const idx = openDrawers.lastIndexOf(myId);
      if (idx >= 0) openDrawers.splice(idx, 1);
      previousFocus?.focus?.({ preventScroll: true });
    };
  });
</script>

<svelte:window onkeydown={onKeydown} />

<div class="drawer-root" style={`z-index:${zIndex}`}>
  <button
    type="button"
    class="drawer-backdrop"
    class:subtle={scrim === 'subtle'}
    aria-label="关闭抽屉"
    tabindex="-1"
    disabled={!closable}
    onclick={requestClose}
    onwheel={(e) => e.preventDefault()}
  ></button>

  <!-- The sheet is a labelled modal dialog; focus starts on the sheet itself
       (tabindex=-1) so Esc works at once without stealing the first button. -->
  <div
    class="drawer"
    {role}
    aria-modal="true"
    aria-label={title}
    tabindex="-1"
    style={`width:min(${width}, 100vw)`}
    bind:this={panelEl}
  >
    <header class="drawer-head">
      <button
        type="button"
        class="close-btn"
        title="关闭（Esc）"
        aria-label="关闭"
        disabled={!closable}
        onclick={requestClose}
      >
        <Icon name="close" size={17} />
      </button>
      <div class="drawer-title">
        <h2 {title}>{title}</h2>
        {#if subtitle}
          <span class="muted small ellipsis" title={subtitle}>{subtitle}</span>
        {/if}
      </div>
      {#if actions}
        <div class="drawer-actions">{@render actions()}</div>
      {/if}
    </header>
    <div class="drawer-body" class:scroll={scrollable} class:no-scroll={!scrollable}>
      {@render children?.()}
    </div>
    {#if footer}
      <footer class="drawer-foot">
        {@render footer()}
      </footer>
    {/if}
  </div>
</div>

<style>
  .drawer-root {
    position: fixed;
    inset: 0;
    overscroll-behavior: contain;
  }

  .drawer-backdrop {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    padding: 0;
    border: none;
    border-radius: 0;
    background: rgba(8, 10, 18, 0.44);
    backdrop-filter: blur(3px) saturate(0.92);
    cursor: default;
    animation: scrim-in 0.18s ease both;
  }

  .drawer-backdrop:hover:not(:disabled),
  .drawer-backdrop:active:not(:disabled),
  .drawer-backdrop:disabled {
    background: rgba(8, 10, 18, 0.44);
    border-color: transparent;
    transform: none;
    filter: none;
    opacity: 1;
  }

  :global(html[data-theme='light']) .drawer-backdrop,
  :global(html[data-theme='light']) .drawer-backdrop:hover:not(:disabled),
  :global(html[data-theme='light']) .drawer-backdrop:active:not(:disabled),
  :global(html[data-theme='light']) .drawer-backdrop:disabled {
    background: rgba(20, 26, 48, 0.26);
    border-color: transparent;
    transform: none;
    filter: none;
    opacity: 1;
  }

  .drawer-backdrop.subtle,
  .drawer-backdrop.subtle:hover:not(:disabled),
  .drawer-backdrop.subtle:active:not(:disabled),
  .drawer-backdrop.subtle:disabled {
    background: rgba(8, 10, 18, 0.14);
    backdrop-filter: none;
  }

  :global(html[data-theme='light']) .drawer-backdrop.subtle,
  :global(html[data-theme='light']) .drawer-backdrop.subtle:hover:not(:disabled),
  :global(html[data-theme='light']) .drawer-backdrop.subtle:active:not(:disabled),
  :global(html[data-theme='light']) .drawer-backdrop.subtle:disabled {
    background: rgba(20, 26, 48, 0.08);
    backdrop-filter: none;
  }

  .drawer {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    display: flex;
    flex-direction: column;
    background: color-mix(in srgb, var(--card) 96%, transparent);
    backdrop-filter: blur(18px) saturate(1.2);
    color: var(--text);
    border-left: 1px solid var(--line-strong);
    border-radius: var(--radius-card) 0 0 var(--radius-card);
    box-shadow: -28px 0 70px rgba(0, 0, 0, 0.36);
    overflow: hidden;
    outline: none;
    overscroll-behavior: contain;
    animation: sheet-in 0.28s cubic-bezier(0.22, 1, 0.36, 1) backwards;
  }

  :global(html[data-theme='light']) .drawer {
    box-shadow: -28px 0 70px rgba(15, 23, 42, 0.18);
  }

  .drawer-head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 14px 16px 12px;
    border-bottom: 1px solid var(--line);
    min-width: 0;
  }

  .close-btn {
    width: 36px;
    height: 36px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: var(--card-2);
    color: var(--text);
    flex: none;
  }

  .close-btn:hover:not(:disabled) {
    background: var(--card-hover);
  }

  .drawer-title {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .drawer-title h2 {
    font-size: calc(17px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .drawer-title .small {
    max-width: 100%;
  }

  .drawer-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: none;
  }

  /* Round action buttons in the header (search / refresh / add / edit). */
  .drawer-actions :global(button) {
    width: 34px;
    height: 34px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: var(--card-2);
    color: var(--muted);
    flex: none;
  }

  .drawer-actions :global(button):hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .drawer-actions :global(button.on) {
    background: var(--primary-soft);
    color: var(--primary);
  }

  .drawer-body {
    flex: 1;
    min-height: 0;
    overflow-y: scroll;
    scrollbar-gutter: stable;
    overscroll-behavior: contain;
    padding: 12px 16px 18px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .drawer-body.no-scroll {
    overflow: hidden;
    scrollbar-gutter: auto;
  }

  .drawer-foot {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    flex-wrap: wrap;
    padding: 12px 16px 14px;
    border-top: 1px solid var(--line);
    background: color-mix(in srgb, var(--card) 92%, transparent);
  }

  @keyframes scrim-in {
    from { opacity: 0; }
    to { opacity: 1; }
  }

  @keyframes sheet-in {
    from { transform: translateX(36px); opacity: 0; }
    to { transform: none; opacity: 1; }
  }
</style>
