<script lang="ts">
  import { fade, scale } from 'svelte/transition';
  import { cubicOut } from 'svelte/easing';
  import { store } from './store.svelte';
  import { openExternalUrl, type AppUpdateHighlights } from './ipc';
  import Icon from './Icon.svelte';

  interface Props {
    kernel?: boolean;
    status: string;
    title: string;
    subtitle: string;
    primaryLabel: string;
    primaryDisabled: boolean;
    onPrimary: () => Promise<void>;
    onSkip?: () => void;
    onClose: () => void;
    releaseUrl?: string | null;
    notes?: string | null;
    published?: string | null;
    highlights?: AppUpdateHighlights | null;
    progress?: string;
    percent?: number;
    blocked?: string;
  }

  let {
    kernel = false, status, title, subtitle, primaryLabel, primaryDisabled,
    onPrimary, onSkip, onClose, releaseUrl, notes, published, highlights,
    progress, percent, blocked,
  }: Props = $props();
  let applying = $derived(status === 'applying');
  let background = $derived(status === 'updating');
  let later = $derived(status === 'available' || status === 'ready');

  function close(): void {
    if (!applying) onClose();
  }

  function onKeydown(e: KeyboardEvent): void {
    if (store.confirmDialog || applying || e.key !== 'Escape') return;
    e.preventDefault();
    close();
  }

  async function openRelease(): Promise<void> {
    if (!releaseUrl) return;
    try {
      await openExternalUrl(releaseUrl);
    } catch (e) {
      store.notify('err', `打开浏览器失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }
</script>

<svelte:window onkeydown={onKeydown} />

<button
  type="button"
  class="um-backdrop"
  aria-label={kernel ? '关闭内核更新弹窗' : '关闭更新弹窗'}
  tabindex="-1"
  transition:fade={{ duration: 160 }}
  onclick={close}
></button>

<div
  class="um-card"
  role="dialog"
  aria-modal="true"
  aria-label={title}
  tabindex="-1"
  in:scale={{ start: 0.94, duration: 220, easing: cubicOut }}
  out:fade={{ duration: 140 }}
>
  <button
    type="button"
    class="um-close"
    title={background ? '后台运行（Esc）' : '关闭（Esc）'}
    aria-label="关闭"
    disabled={applying}
    onclick={close}
  >
    <Icon name="close" size={15} />
  </button>
  <div class="um-hero">
    <span class="um-icon {status}">
      {#if status === 'ready' || status === 'up_to_date'}
        <Icon name="check" size={20} stroke={2.2} />
      {:else if status === 'downloading'}
        <Icon name="download" size={20} class="pop-once" />
      {:else if status === 'checking' || background}
        <Icon name="refresh" size={19} class="spin" />
      {:else if status === 'error'}
        <Icon name="alert" size={19} />
      {:else}
        <Icon name={kernel ? 'chip' : 'upload'} size={20} />
      {/if}
    </span>
    <div class="um-titles">
      <h2>{title}</h2>
      <p class="muted small">{subtitle}</p>
    </div>
  </div>
  {#if highlights}
    <div class="um-details scroll">
      {#if highlights.purpose}
        <section class="um-block purpose">
          <div class="um-label">本次更新目的</div>
          <p>{highlights.purpose}</p>
        </section>
      {/if}
      {#each [
        { label: '新增功能', items: highlights.features },
        { label: '问题修复', items: highlights.fixes },
        { label: '体验优化', items: highlights.improvements },
      ] as section}
        {#if section.items.length}
          <section class="um-block">
            <div class="um-label">{section.label}</div>
            <ul>{#each section.items as item}<li>{item}</li>{/each}</ul>
          </section>
        {/if}
      {/each}
    </div>
  {:else if notes}
    <div class="um-details scroll">
      {#if kernel}
        <div class="um-meta-row">
          <span class="um-label">mihomo 更新日志</span>
          {#if published}<span class="muted small">发布于 {published.slice(0, 10)}</span>{/if}
        </div>
      {/if}
      <pre class="um-notes mono">{notes}</pre>
    </div>
  {/if}
  {#if progress}
    <div class="um-progress">
      <div class="um-bar">
        <div class="um-bar-fill" class:indeterminate={background} class:ready={status === 'ready'}
          style:width={percent === undefined ? undefined : `${percent}%`}></div>
      </div>
      <span class="muted small" class:num={!kernel}>{progress}</span>
    </div>
  {/if}
  {#if blocked}<p class="um-blocked small">{blocked}</p>{/if}
  <div class="um-foot">
    <div class="um-foot-left">
      {#if onSkip}
        <button type="button" class="ghost sm" onclick={onSkip}>跳过此版本</button>
      {/if}
      {#if releaseUrl}
        <button type="button" class="ghost sm" onclick={openRelease}>
          <Icon name="link" size={12} />查看 Release
        </button>
      {/if}
    </div>
    <div class="um-foot-right">
      <button type="button" class="pill-cancel" disabled={applying} onclick={close}>
        {background ? '后台运行' : later ? '稍后' : '关闭'}
      </button>
      <button type="button" class="pill-primary" disabled={primaryDisabled} onclick={onPrimary}>
        {primaryLabel}
      </button>
    </div>
  </div>
</div>

<style>
  .um-backdrop {
    position: fixed;
    inset: 0;
    padding: 0;
    border: none;
    border-radius: 0;
    background: rgba(8, 10, 18, 0.52);
    backdrop-filter: blur(5px);
    z-index: var(--z-modal-backdrop);
    cursor: default;
  }

  .um-backdrop:hover:not(:disabled),
  .um-backdrop:active:not(:disabled) {
    background: rgba(8, 10, 18, 0.52);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  :global(html[data-theme='light']) .um-backdrop,
  :global(html[data-theme='light']) .um-backdrop:hover:not(:disabled),
  :global(html[data-theme='light']) .um-backdrop:active:not(:disabled) {
    background: rgba(20, 26, 48, 0.28);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  .um-card {
    position: fixed;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    z-index: var(--z-modal);
    width: min(468px, calc(100vw - 32px));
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

  .um-close {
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

  .um-close:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .um-hero {
    display: flex;
    align-items: center;
    gap: 12px;
    padding-right: 34px;
  }

  .um-icon {
    width: 42px;
    height: 42px;
    border-radius: 14px;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--primary-soft);
    color: var(--primary);
    animation: pop-once 0.36s var(--ease-bounce);
  }

  .um-icon.ready,
  .um-icon.up_to_date {
    background: var(--ok-soft);
    color: var(--ok);
  }

  .um-icon.error {
    background: var(--bad-soft);
    color: var(--bad);
  }

  .um-titles {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .um-titles h2 {
    font-size: calc(15.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  .um-titles p {
    margin: 0;
    line-height: 1.4;
    overflow-wrap: anywhere;
    word-break: break-word;
  }

  .um-details {
    max-height: 240px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border-radius: 14px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .um-block p {
    margin: 4px 0 0;
    font-size: calc(12px * var(--ui-scale));
    line-height: 1.5;
    color: var(--text);
  }

  .um-block ul {
    margin: 4px 0 0;
    padding-left: 16px;
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: calc(12px * var(--ui-scale));
    line-height: 1.45;
    color: var(--text);
  }

  .um-meta-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .um-label {
    font-size: calc(11px * var(--ui-scale));
    font-weight: 650;
    color: var(--primary);
    letter-spacing: 0.02em;
  }

  .um-notes {
    margin: 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.55;
    color: var(--muted);
  }

  .um-progress {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .um-bar {
    position: relative;
    height: 6px;
    border-radius: 999px;
    background: var(--well);
    overflow: hidden;
  }

  .um-bar-fill {
    height: 100%;
    border-radius: 999px;
    background: var(--primary);
    transition: width 0.25s var(--ease-spring);
  }

  .um-bar-fill.ready {
    background: var(--ok);
  }

  .um-bar-fill.indeterminate {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 42%;
    border-radius: 999px;
    background: var(--primary);
    animation: um-indeterminate 1.35s var(--ease-spring) infinite;
  }

  @keyframes um-indeterminate {
    0% {
      transform: translateX(-110%);
    }
    100% {
      transform: translateX(260%);
    }
  }

  :global(html[data-motion='reduced']) .um-bar-fill.indeterminate {
    width: 100%;
    opacity: 0.72;
    animation: none;
  }

  .um-blocked {
    margin: 0;
    padding: 8px 11px;
    border-radius: 11px;
    background: var(--warn-soft);
    color: var(--warn);
    line-height: 1.45;
  }

  .um-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
    padding-top: 2px;
  }

  .um-foot-left,
  .um-foot-right {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .um-foot-right {
    margin-left: auto;
  }

  .pill-cancel,
  .pill-primary {
    height: 34px;
    padding: 0 16px;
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

  .pill-primary {
    background: var(--primary);
    color: var(--on-primary);
  }

  .pill-primary:hover:not(:disabled) {
    background: var(--primary-container);
    color: var(--on-primary-container);
  }
</style>
