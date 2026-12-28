<script lang="ts">
  import { fade, scale } from 'svelte/transition';
  import { cubicOut } from 'svelte/easing';
  import { store } from './store.svelte';
  import * as api from './ipc';
  import Icon from './Icon.svelte';

  let info = $derived(store.kernelUpdate);
  let currentVersion = $derived(
    info?.current_version ?? store.kernelInfo?.current_version ?? store.info?.kernel_version ?? '—',
  );
  let latestVersion = $derived(info?.latest_version ?? '');
  let hasAsset = $derived(!!info?.asset_url);

  let mode = $derived.by<'updating' | 'checking' | 'available' | 'error' | 'up_to_date'>(() => {
    if (store.kernelUpdating) return 'updating';
    if (store.kernelChecking) return 'checking';
    if (store.kernelUpdateError) return 'error';
    if (info?.has_update) return 'available';
    return 'up_to_date';
  });

  let titleText = $derived.by(() => {
    if (mode === 'updating') {
      return latestVersion ? `正在更新内核到 ${latestVersion}…` : '正在更新内核…';
    }
    if (mode === 'checking') return '正在检查内核最新版本…';
    if (mode === 'error') return '内核更新未完成';
    if (mode === 'available') return `发现内核新版本 ${latestVersion}`;
    return `内核已是最新版本（${latestVersion || currentVersion}）`;
  });

  function formatSize(bytes: number | null | undefined): string {
    if (!bytes) return '';
    if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  let subText = $derived.by(() => {
    if (mode === 'updating') {
      return '正在下载官方 mihomo 发布包、校验 SHA-256 并热切换，失败会自动回滚，成功后自动清理旧版本';
    }
    if (mode === 'checking') {
      return '正在从 GitHub Releases 查询 MetaCubeX/mihomo 最新版本…';
    }
    if (mode === 'error') {
      return store.kernelUpdateError || '操作未完成，请重试';
    }
    if (mode === 'available' && info) {
      const parts = [`当前版本 ${currentVersion}`];
      if (info.asset_name) {
        const size = formatSize(info.asset_size);
        parts.push(size ? `${info.asset_name} · ${size}` : info.asset_name);
      }
      if (info.sha256) parts.push('SHA-256 校验可用');
      return parts.join(' · ');
    }
    return `当前内核 mihomo ${currentVersion}`;
  });

  let primaryLabel = $derived.by(() => {
    if (mode === 'updating') return '正在更新…';
    if (mode === 'checking') return '检查中…';
    if (mode === 'error') return info?.has_update && hasAsset ? '重试更新' : '重新检查';
    if (mode === 'available') return '立即更新';
    return '检查更新';
  });

  let primaryDisabled = $derived(
    mode === 'updating' || mode === 'checking' || (mode === 'available' && !hasAsset),
  );

  function close(): void {
    if (store.kernelUpdating) return;
    store.closeKernelUpdateModal();
  }

  function onKeydown(e: KeyboardEvent): void {
    if (store.confirmDialog) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      close();
    }
  }

  async function onPrimary(): Promise<void> {
    if (mode === 'available' || (mode === 'error' && info?.has_update && hasAsset)) {
      await store.applyKernelUpdate();
    } else {
      await store.checkKernelUpdates();
    }
  }

  async function openRelease(): Promise<void> {
    const url = info?.release_url;
    if (!url) return;
    try {
      await api.openExternalUrl(url);
    } catch (e) {
      store.notify('err', `打开浏览器失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }
</script>

<svelte:window onkeydown={onKeydown} />

<button
  type="button"
  class="kum-backdrop"
  aria-label="关闭内核更新弹窗"
  tabindex="-1"
  transition:fade={{ duration: 160 }}
  onclick={close}
></button>

<div
  class="kum-card"
  role="dialog"
  aria-modal="true"
  aria-label={titleText}
  tabindex="-1"
  in:scale={{ start: 0.94, duration: 220, easing: cubicOut }}
  out:fade={{ duration: 140 }}
>
  <button
    type="button"
    class="kum-close"
    title={mode === 'updating' ? '后台运行（Esc）' : '关闭（Esc）'}
    aria-label="关闭"
    onclick={close}
  >
    <Icon name="close" size={15} />
  </button>

  <div class="kum-hero">
    <span class="kum-icon {mode}">
      {#if mode === 'up_to_date'}
        <Icon name="check" size={20} stroke={2.2} />
      {:else if mode === 'checking' || mode === 'updating'}
        <Icon name="refresh" size={19} class="spin" />
      {:else if mode === 'error'}
        <Icon name="alert" size={19} />
      {:else}
        <Icon name="chip" size={20} />
      {/if}
    </span>
    <div class="kum-titles">
      <h2>{titleText}</h2>
      <p class="muted small">{subText}</p>
    </div>
  </div>

  {#if info?.notes && (mode === 'available' || mode === 'updating' || mode === 'error')}
    <div class="kum-details scroll">
      <div class="kum-meta-row">
        <span class="kum-label">mihomo 更新日志</span>
        {#if info.published_at}
          <span class="muted small">发布于 {info.published_at.slice(0, 10)}</span>
        {/if}
      </div>
      <pre class="kum-notes mono">{info.notes}</pre>
    </div>
  {/if}

  {#if mode === 'updating'}
    <div class="kum-progress">
      <div class="kum-bar">
        <div class="kum-bar-fill indeterminate"></div>
      </div>
      <span class="muted small">正在下载并切换内核，可点击「后台运行」继续使用…</span>
    </div>
  {/if}

  {#if mode === 'available' && !hasAsset}
    <p class="kum-blocked small">该版本没有匹配当前平台的安装包（{store.kernelInfo?.platform ?? '未知平台'}）</p>
  {/if}

  <div class="kum-foot">
    <div class="kum-foot-left">
      {#if info?.has_update && latestVersion && mode !== 'updating'}
        <button
          type="button"
          class="ghost sm"
          onclick={() => void store.skipKernelUpdateVersion(latestVersion)}
        >
          跳过此版本
        </button>
      {/if}
      {#if info?.release_url}
        <button type="button" class="ghost sm" onclick={() => void openRelease()}>
          <Icon name="link" size={12} />查看 Release
        </button>
      {/if}
    </div>
    <div class="kum-foot-right">
      <button type="button" class="pill-cancel" onclick={close}>
        {mode === 'updating' ? '后台运行' : mode === 'available' ? '稍后' : '关闭'}
      </button>
      <button type="button" class="pill-primary" disabled={primaryDisabled} onclick={() => void onPrimary()}>
        {primaryLabel}
      </button>
    </div>
  </div>
</div>

<style>
  .kum-backdrop {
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

  .kum-backdrop:hover:not(:disabled),
  .kum-backdrop:active:not(:disabled) {
    background: rgba(8, 10, 18, 0.52);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  :global(html[data-theme='light']) .kum-backdrop,
  :global(html[data-theme='light']) .kum-backdrop:hover:not(:disabled),
  :global(html[data-theme='light']) .kum-backdrop:active:not(:disabled) {
    background: rgba(20, 26, 48, 0.28);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  .kum-card {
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

  .kum-close {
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

  .kum-close:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .kum-hero {
    display: flex;
    align-items: center;
    gap: 12px;
    padding-right: 34px;
  }

  .kum-icon {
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

  .kum-icon.up_to_date {
    background: var(--ok-soft);
    color: var(--ok);
  }

  .kum-icon.error {
    background: var(--bad-soft);
    color: var(--bad);
  }

  .kum-titles {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .kum-titles h2 {
    font-size: calc(15.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  .kum-titles p {
    margin: 0;
    line-height: 1.4;
    word-break: break-word;
  }

  .kum-details {
    max-height: 240px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border-radius: 14px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .kum-meta-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .kum-label {
    font-size: calc(11px * var(--ui-scale));
    font-weight: 650;
    color: var(--primary);
    letter-spacing: 0.02em;
  }

  .kum-notes {
    margin: 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.55;
    color: var(--muted);
  }

  .kum-progress {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .kum-bar {
    position: relative;
    height: 6px;
    border-radius: 999px;
    background: var(--well);
    overflow: hidden;
  }

  .kum-bar-fill.indeterminate {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 42%;
    border-radius: 999px;
    background: var(--primary);
    animation: kum-indeterminate 1.35s var(--ease-spring) infinite;
  }

  @keyframes kum-indeterminate {
    0% {
      transform: translateX(-110%);
    }
    100% {
      transform: translateX(260%);
    }
  }

  :global(html[data-motion='reduced']) .kum-bar-fill.indeterminate {
    width: 100%;
    opacity: 0.72;
    animation: none;
  }

  .kum-blocked {
    margin: 0;
    padding: 8px 11px;
    border-radius: 11px;
    background: var(--warn-soft);
    color: var(--warn);
    line-height: 1.45;
  }

  .kum-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
    padding-top: 2px;
  }

  .kum-foot-left,
  .kum-foot-right {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .kum-foot-right {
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
