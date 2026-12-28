<script lang="ts">
  import { fade, scale } from 'svelte/transition';
  import { cubicOut } from 'svelte/easing';
  import { store } from './store.svelte';
  import * as api from './ipc';
  import { formatBytes } from './format';
  import Icon from './Icon.svelte';

  let snap = $derived(store.appUpdate);
  let status = $derived(snap?.status ?? 'idle');
  let isApplying = $derived(status === 'applying');
  let canAuto = $derived(snap?.canAutoUpdate !== false);
  let pct = $derived(Math.max(0, Math.min(100, snap?.percent ?? 0)));

  let titleText = $derived.by(() => {
    if (!snap) return '版本更新';
    if (status === 'available') return `发现新版本 v${snap.latestVersion}`;
    if (status === 'downloading') return `正在下载 v${snap.latestVersion}`;
    if (status === 'ready') return `新版本 v${snap.latestVersion} 已下载就绪`;
    if (status === 'applying') return `正在安装 v${snap.latestVersion} 并重启…`;
    if (status === 'checking') return '正在检查最新版本…';
    if (status === 'up_to_date') return `已是最新版本（v${snap.currentVersion}）`;
    if (status === 'error') return '更新未完成';
    return `版本更新 · v${snap.currentVersion}`;
  });

  let subText = $derived.by(() => {
    if (!snap) return '从 GitHub Releases 检查最新版本。';
    if (status === 'available') return `当前版本 v${snap.currentVersion} · 新版本已发布，可立即更新`;
    if (status === 'downloading') return '下载完成后会自动校验 SHA-256，期间可继续使用';
    if (status === 'ready') return '下载与校验已完成，安装会重启应用并保留全部配置';
    if (status === 'applying') return '正在关闭应用并替换程序文件…';
    if (status === 'error') return snap.error || '操作未完成，请重试';
    return snap.message || `当前版本 v${snap.currentVersion}`;
  });

  let progressText = $derived.by(() => {
    if (!snap) return '';
    const sizeStr =
      snap.totalBytes > 0
        ? `${formatBytes(snap.downloadedBytes)} / ${formatBytes(snap.totalBytes)}`
        : formatBytes(snap.downloadedBytes);
    if (status === 'ready') {
      const hash = snap.verifiedSha256 ? ` · SHA-256 ${snap.verifiedSha256.slice(0, 12)}` : '';
      return `校验通过（${sizeStr}）${hash}`;
    }
    return `已下载 ${sizeStr}（${pct}%）`;
  });

  function close(): void {
    if (isApplying) return;
    store.closeAppUpdateModal();
  }

  function onKeydown(e: KeyboardEvent): void {
    if (store.confirmDialog) return;
    if (e.key === 'Escape' && !isApplying) {
      e.preventDefault();
      close();
    }
  }

  async function onPrimary(): Promise<void> {
    if (!snap) {
      await store.checkAppUpdates();
      return;
    }
    if (status === 'available' || (status === 'error' && snap.downloadUrl)) {
      await store.startAppUpdateDownload();
    } else if (status === 'ready') {
      await store.applyAppUpdate();
    } else {
      await store.checkAppUpdates();
    }
  }

  async function openRelease(): Promise<void> {
    const url = snap?.releaseUrl;
    if (!url) return;
    try {
      await api.openExternalUrl(url);
    } catch (e) {
      store.notify('err', `打开浏览器失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }

  let primaryLabel = $derived.by(() => {
    if (status === 'downloading') return `下载中 ${pct}%`;
    if (status === 'applying') return '正在安装…';
    if (status === 'ready') return '立即安装并重启';
    if (status === 'available') return '立即更新';
    if (status === 'error' && snap?.downloadUrl) return '重试下载';
    if (status === 'checking') return '检查中…';
    return '检查更新';
  });

  let primaryDisabled = $derived.by(() => {
    if (status === 'downloading' || status === 'applying' || status === 'checking') return true;
    if ((status === 'available' || status === 'ready' || (status === 'error' && snap?.downloadUrl)) && !canAuto) {
      return true;
    }
    return false;
  });
</script>

<svelte:window onkeydown={onKeydown} />

<button
  type="button"
  class="um-backdrop"
  aria-label="关闭更新弹窗"
  tabindex="-1"
  transition:fade={{ duration: 160 }}
  onclick={close}
></button>

<div
  class="um-card"
  role="dialog"
  aria-modal="true"
  aria-label={titleText}
  tabindex="-1"
  in:scale={{ start: 0.94, duration: 220, easing: cubicOut }}
  out:fade={{ duration: 140 }}
>
  <button
    type="button"
    class="um-close"
    title="关闭（Esc）"
    aria-label="关闭"
    disabled={isApplying}
    onclick={close}
  >
    <Icon name="close" size={15} />
  </button>

  <div class="um-hero">
    <span class="um-icon {status}">
      {#if status === 'ready'}
        <Icon name="check" size={20} stroke={2.2} />
      {:else if status === 'downloading'}
        <Icon name="download" size={20} class="pop-once" />
      {:else if status === 'checking'}
        <Icon name="refresh" size={19} class="spin" />
      {:else if status === 'error'}
        <Icon name="alert" size={19} />
      {:else}
        <Icon name="upload" size={20} />
      {/if}
    </span>
    <div class="um-titles">
      <h2>{titleText}</h2>
      <p class="muted small">{subText}</p>
    </div>
  </div>

  {#if snap?.highlights}
    {@const h = snap.highlights}
    <div class="um-details scroll">
      {#if h.purpose}
        <section class="um-block purpose">
          <div class="um-label">本次更新目的</div>
          <p>{h.purpose}</p>
        </section>
      {/if}
      {#if h.features.length}
        <section class="um-block">
          <div class="um-label">新增功能</div>
          <ul>
            {#each h.features as item, i (i)}<li>{item}</li>{/each}
          </ul>
        </section>
      {/if}
      {#if h.fixes.length}
        <section class="um-block">
          <div class="um-label">问题修复</div>
          <ul>
            {#each h.fixes as item, i (i)}<li>{item}</li>{/each}
          </ul>
        </section>
      {/if}
      {#if h.improvements.length}
        <section class="um-block">
          <div class="um-label">体验优化</div>
          <ul>
            {#each h.improvements as item, i (i)}<li>{item}</li>{/each}
          </ul>
        </section>
      {/if}
    </div>
  {:else if snap?.releaseNotes}
    <div class="um-details scroll">
      <pre class="um-notes mono">{snap.releaseNotes}</pre>
    </div>
  {/if}

  {#if status === 'downloading' || status === 'ready'}
    <div class="um-progress">
      <div class="um-bar">
        <div class="um-bar-fill" class:ready={status === 'ready'} style={`width:${pct}%`}></div>
      </div>
      <span class="um-progress-text num muted small">{progressText}</span>
    </div>
  {/if}

  {#if !canAuto && snap?.autoUpdateBlockedReason && (status === 'available' || status === 'ready' || status === 'downloading')}
    <p class="um-blocked small">{snap.autoUpdateBlockedReason}</p>
  {/if}

  <div class="um-foot">
    <div class="um-foot-left">
      {#if snap?.latestVersion && (status === 'available' || status === 'ready')}
        <button
          type="button"
          class="ghost sm"
          disabled={isApplying}
          onclick={() => void store.skipAppUpdateVersion(snap.latestVersion)}
        >
          跳过此版本
        </button>
      {/if}
      {#if snap?.releaseUrl}
        <button type="button" class="ghost sm" onclick={() => void openRelease()}>
          <Icon name="link" size={12} />查看 Release
        </button>
      {/if}
    </div>
    <div class="um-foot-right">
      <button type="button" class="pill-cancel" disabled={isApplying} onclick={close}>
        {status === 'available' || status === 'ready' ? '稍后' : '关闭'}
      </button>
      <button type="button" class="pill-primary" disabled={primaryDisabled} onclick={() => void onPrimary()}>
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
