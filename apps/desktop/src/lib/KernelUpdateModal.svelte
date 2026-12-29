<script lang="ts">
  import { store } from './store.svelte';
  import UpdateDialog from './UpdateDialog.svelte';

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

  async function onPrimary(): Promise<void> {
    if (mode === 'available' || (mode === 'error' && info?.has_update && hasAsset)) {
      await store.applyKernelUpdate();
    } else {
      await store.checkKernelUpdates();
    }
  }
</script>

<UpdateDialog
  kernel
  status={mode}
  title={titleText}
  subtitle={subText}
  {primaryLabel}
  {primaryDisabled}
  {onPrimary}
  onClose={() => store.closeKernelUpdateModal()}
  onSkip={info?.has_update && latestVersion && mode !== 'updating'
    ? () => store.skipKernelUpdateVersion(latestVersion) : undefined}
  releaseUrl={info?.release_url}
  notes={mode === 'available' || mode === 'updating' || mode === 'error' ? info?.notes : null}
  published={info?.published_at}
  progress={mode === 'updating' ? '正在下载并切换内核，可点击「后台运行」继续使用…' : undefined}
  blocked={mode === 'available' && !hasAsset
    ? '该版本没有匹配当前平台的安装包（' + (store.kernelInfo?.platform ?? '未知平台') + '）' : undefined}
/>
