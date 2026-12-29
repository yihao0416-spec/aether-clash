<script lang="ts">
  import { store } from './store.svelte';
  import { formatBytes } from './format';
  import UpdateDialog from './UpdateDialog.svelte';

  let snap = $derived(store.appUpdate);
  let status = $derived(snap?.status ?? 'idle');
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

<UpdateDialog
  {status}
  title={titleText}
  subtitle={subText}
  {primaryLabel}
  {primaryDisabled}
  {onPrimary}
  onClose={() => store.closeAppUpdateModal()}
  onSkip={snap?.latestVersion && (status === 'available' || status === 'ready')
    ? () => store.skipAppUpdateVersion(snap!.latestVersion) : undefined}
  releaseUrl={snap?.releaseUrl}
  notes={snap?.releaseNotes}
  highlights={snap?.highlights}
  progress={status === 'downloading' || status === 'ready' ? progressText : undefined}
  percent={pct}
  blocked={!canAuto && (status === 'available' || status === 'ready' || status === 'downloading')
    ? snap?.autoUpdateBlockedReason : undefined}
/>
