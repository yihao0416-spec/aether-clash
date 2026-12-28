<script lang="ts">
  // Lightweight right-hand slide-over used by the dashboard's quick panels
  // (代理 / 配置): a blurred scrim on the left, a 460 px rounded sheet on the
  // right, a circular ✕ + title + optional round actions in the header.
  //
  // Closes on backdrop click, on Esc and on the caller's ✕; focus moves into
  // the sheet when it opens and returns to the trigger when it closes.
  import { onMount, type Snippet } from 'svelte';
  import { store } from './store.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    title: string;
    subtitle?: string;
    scrollable?: boolean;
    onclose: () => void;
    actions?: Snippet;
    children?: Snippet;
  }

  let { title, subtitle = '', scrollable = true, onclose, actions, children }: Props = $props();

  let panelEl = $state<HTMLElement | undefined>(undefined);
  let previousFocus: HTMLElement | null = null;

  function onKeydown(e: KeyboardEvent): void {
    if (store.confirmDialog) return;
    if (e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    onclose();
  }

  onMount(() => {
    previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    panelEl?.focus({ preventScroll: true });
    return () => {
      previousFocus?.focus?.({ preventScroll: true });
    };
  });
</script>

<svelte:window onkeydown={onKeydown} />

<div class="drawer-root">
  <button
    type="button"
    class="drawer-backdrop"
    aria-label="关闭抽屉"
    tabindex="-1"
    onclick={onclose}
    onwheel={(e) => e.preventDefault()}
  ></button>

  <!-- The sheet is a labelled modal dialog; focus starts on the sheet itself
       (tabindex=-1) so Esc works at once without stealing the first button. -->
  <div
    class="drawer"
    role="dialog"
    aria-modal="true"
    aria-label={title}
    tabindex="-1"
    bind:this={panelEl}
  >
    <header class="drawer-head">
      <button type="button" class="close-btn" title="关闭（Esc）" aria-label="关闭" onclick={onclose}>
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
  </div>
</div>

<style>
  .drawer-root {
    position: fixed;
    inset: 0;
    z-index: var(--z-drawer);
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
  .drawer-backdrop:active:not(:disabled) {
    background: rgba(8, 10, 18, 0.44);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  :global(html[data-theme='light']) .drawer-backdrop {
    background: rgba(20, 26, 48, 0.26);
  }

  :global(html[data-theme='light']) .drawer-backdrop:hover:not(:disabled),
  :global(html[data-theme='light']) .drawer-backdrop:active:not(:disabled) {
    background: rgba(20, 26, 48, 0.26);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  .drawer {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    width: min(460px, 100vw);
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

  /* Round action buttons in the header (search / refresh / add). */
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

  @keyframes scrim-in {
    from { opacity: 0; }
    to { opacity: 1; }
  }

  @keyframes sheet-in {
    from { transform: translateX(36px); opacity: 0; }
    to { transform: none; opacity: 1; }
  }
</style>