<script lang="ts">
  import { store } from './store.svelte';
  import Icon from './Icon.svelte';
  import Drawer from './Drawer.svelte';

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
</script>

{#if dlg}
  <Drawer
    title={dlg.title}
    width="400px"
    zIndex="calc(var(--z-modal) + 10)"
    role={dlg.tone === 'danger' ? 'alertdialog' : 'dialog'}
    autoFocus={false}
    onclose={cancel}
  >
    <div class="cm-hero">
      <span class="cm-icon {dlg.tone}" aria-hidden="true">
        <Icon name={dlg.icon} size={20} stroke={2} />
      </span>
      <p class="cm-msg muted small">{dlg.message}</p>
    </div>

    {#if dlg.detail}
      <div class="cm-detail">{dlg.detail}</div>
    {/if}

    {#snippet footer()}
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
    {/snippet}
  </Drawer>
{/if}

<style>
  .cm-hero {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px;
    border-radius: 14px;
    background: var(--card-2);
    border: 1px solid var(--line);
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

  .cm-msg {
    margin: 0;
    line-height: 1.5;
    word-break: break-word;
  }

  .cm-detail {
    padding: 11px 13px;
    border-radius: 14px;
    background: var(--card-2);
    border: 1px solid var(--line);
    color: var(--muted);
    font-size: calc(12px * var(--ui-scale));
    line-height: 1.55;
    overflow-wrap: anywhere;
    word-break: break-word;
  }

  .pill-cancel,
  .pill-confirm {
    height: 36px;
    padding: 0 18px;
    border: none;
    border-radius: 999px;
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
    white-space: nowrap;
    flex: none;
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
