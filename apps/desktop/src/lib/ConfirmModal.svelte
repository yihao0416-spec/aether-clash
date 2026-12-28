<script lang="ts">
  import { fade, scale } from 'svelte/transition';
  import { cubicOut } from 'svelte/easing';
  import { store } from './store.svelte';
  import Icon from './Icon.svelte';

  let dlg = $derived(store.confirmDialog);
  let cancelBtn = $state<HTMLButtonElement | undefined>(undefined);

  $effect(() => {
    const id = dlg?.id;
    const btn = cancelBtn;
    if (id && btn) {
      // Default focus to Cancel so accidental Enter never confirms a destructive action.
      btn.focus({ preventScroll: true });
    }
  });

  function cancel(): void {
    store.resolveConfirm(false);
  }

  function accept(): void {
    store.resolveConfirm(true);
  }

  function onKeydown(e: KeyboardEvent): void {
    if (!dlg) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      cancel();
    }
  }
</script>

<svelte:window onkeydown={onKeydown} />

{#if dlg}
  <button
    type="button"
    class="cm-backdrop"
    aria-label="取消操作"
    tabindex="-1"
    transition:fade={{ duration: 160 }}
    onclick={cancel}
  ></button>

  <div
    class="cm-card"
    role={dlg.tone === 'danger' ? 'alertdialog' : 'dialog'}
    aria-modal="true"
    aria-labelledby="cm-title"
    aria-describedby="cm-msg"
    tabindex="-1"
    in:scale={{ start: 0.94, duration: 200, easing: cubicOut }}
    out:fade={{ duration: 130 }}
  >
    <button
      type="button"
      class="cm-close"
      title="关闭（Esc）"
      aria-label="关闭"
      onclick={cancel}
    >
      <Icon name="close" size={15} />
    </button>

    <div class="cm-hero">
      <span class="cm-icon {dlg.tone}" aria-hidden="true">
        <Icon name={dlg.icon} size={20} stroke={2} />
      </span>
      <div class="cm-titles">
        <h2 id="cm-title">{dlg.title}</h2>
        <p id="cm-msg" class="muted small">{dlg.message}</p>
      </div>
    </div>

    {#if dlg.detail}
      <div class="cm-detail">{dlg.detail}</div>
    {/if}

    <div class="cm-foot">
      <button
        bind:this={cancelBtn}
        type="button"
        class="pill-cancel"
        onclick={cancel}
      >
        {dlg.cancelText}
      </button>
      <button
        type="button"
        class="pill-confirm {dlg.tone}"
        onclick={accept}
      >
        {dlg.confirmText}
      </button>
    </div>
  </div>
{/if}

<style>
  .cm-backdrop {
    position: fixed;
    inset: 0;
    padding: 0;
    border: none;
    border-radius: 0;
    background: rgba(8, 10, 18, 0.52);
    backdrop-filter: blur(5px);
    z-index: calc(var(--z-modal-backdrop) + 10);
    cursor: default;
  }

  .cm-backdrop:hover:not(:disabled),
  .cm-backdrop:active:not(:disabled) {
    background: rgba(8, 10, 18, 0.52);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  :global(html[data-theme='light']) .cm-backdrop,
  :global(html[data-theme='light']) .cm-backdrop:hover:not(:disabled),
  :global(html[data-theme='light']) .cm-backdrop:active:not(:disabled) {
    background: rgba(20, 26, 48, 0.28);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  .cm-card {
    position: fixed;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    z-index: calc(var(--z-modal) + 10);
    width: min(412px, calc(100vw - 32px));
    max-height: calc(100vh - 56px);
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 20px 20px 18px;
    border-radius: 22px;
    background: color-mix(in srgb, var(--card) 94%, transparent);
    backdrop-filter: blur(18px) saturate(1.2);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow);
    outline: none;
  }

  .cm-close {
    position: absolute;
    top: 14px;
    right: 14px;
    width: 30px;
    height: 30px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: var(--card-2);
    color: var(--muted);
  }

  .cm-close:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .cm-hero {
    display: flex;
    align-items: center;
    gap: 12px;
    padding-right: 34px;
  }

  .cm-icon {
    width: 42px;
    height: 42px;
    border-radius: 14px;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    animation: pop-once 0.36s var(--ease-bounce);
  }

  .cm-icon.danger {
    background: var(--bad-soft);
    color: var(--bad);
  }

  .cm-icon.warn {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .cm-icon.primary {
    background: var(--primary-soft);
    color: var(--primary);
  }

  .cm-titles {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .cm-titles h2 {
    margin: 0;
    font-size: calc(15.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  .cm-titles p {
    margin: 0;
    line-height: 1.45;
    word-break: break-word;
  }

  .cm-detail {
    padding: 10px 12px;
    border-radius: 13px;
    background: var(--card-2);
    border: 1px solid var(--line);
    color: var(--muted);
    font-size: calc(12px * var(--ui-scale));
    line-height: 1.5;
    overflow-wrap: anywhere;
    word-break: break-word;
    max-height: 40vh;
    overflow-y: auto;
  }

  .cm-foot {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    padding-top: 2px;
  }

  .pill-cancel,
  .pill-confirm {
    height: 34px;
    padding: 0 18px;
    border: none;
    border-radius: 999px;
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
  }

  .pill-cancel {
    background: var(--card-2);
    color: var(--text);
  }

  .pill-cancel:hover:not(:disabled) {
    background: var(--card-hover);
  }

  .pill-confirm.danger {
    background: #e5484d;
    color: #ffffff;
  }

  .pill-confirm.danger:hover:not(:disabled) {
    background: #d9383d;
  }

  .pill-confirm.warn {
    background: var(--warn);
    color: var(--warn-ink);
  }

  .pill-confirm.warn:hover:not(:disabled) {
    filter: brightness(1.06);
  }

  .pill-confirm.primary {
    background: var(--primary);
    color: var(--on-primary);
  }

  .pill-confirm.primary:hover:not(:disabled) {
    background: var(--primary-container);
    color: var(--on-primary-container);
  }
</style>
