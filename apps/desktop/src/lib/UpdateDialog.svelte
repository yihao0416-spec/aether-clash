<script lang="ts">
  import { store } from './store.svelte';
  import { openExternalUrl, type AppUpdateHighlights } from './ipc';
  import Icon from './Icon.svelte';
  import Drawer from './Drawer.svelte';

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

  async function openRelease(): Promise<void> {
    if (!releaseUrl) return;
    try {
      await openExternalUrl(releaseUrl);
    } catch (e) {
      store.notify('err', `打开浏览器失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }
</script>

<Drawer
  {title}
  width="460px"
  zIndex="var(--z-modal)"
  closable={!applying}
  onclose={close}
>
  <div class="um-hero-card">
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
    <p class="um-subtitle muted small">{subtitle}</p>
  </div>

  {#if highlights}
    <div class="um-details">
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
    <div class="um-details">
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

  {#snippet footer()}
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
  {/snippet}
</Drawer>

<style>
  .um-hero-card {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px;
    border-radius: 14px;
    background: var(--card-2);
    border: 1px solid var(--line);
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

  .um-subtitle {
    margin: 0;
    line-height: 1.5;
    overflow-wrap: anywhere;
    word-break: break-word;
  }

  .um-details {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 13px;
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
    gap: 4px;
    font-size: calc(12px * var(--ui-scale));
    line-height: 1.48;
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
    padding: 9px 12px;
    border-radius: 12px;
    background: var(--warn-soft);
    color: var(--warn);
    line-height: 1.45;
  }

  .um-foot {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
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
    height: 36px;
    padding: 0 16px;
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

  .pill-primary {
    background: var(--primary);
    color: var(--on-primary);
  }

  .pill-primary:hover:not(:disabled) {
    background: var(--primary-container);
    color: var(--on-primary-container);
  }
</style>
