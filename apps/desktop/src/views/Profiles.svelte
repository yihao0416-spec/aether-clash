<script lang="ts">
  import { onMount } from 'svelte';
  import * as api from '../lib/ipc';
  import { partitionProfiles } from '../lib/ipc';
  import { store } from '../lib/store.svelte';
  import {
    hasUsableVersion,
    isProxyEngaged,
    isProfileServing,
    profileDisplayVersion,
    hasActivePendingLocalUpdate,
  } from '../lib/profile-lifecycle';
  import {
    formatBytes,
    formatUnixTime,
    formatAgo,
    daysUntil,
    quotaPercent,
    quotaBarWidth,
    formatQuotaPercent,
  } from '../lib/format';
  import Icon from '../lib/Icon.svelte';
  import type { UpdateReport, VpnScanReport } from '../lib/ipc';

  const DISCOVERED_OPEN_KEY = 'aether-clash-discovered-open';

  function loadDiscoveredOpen(): boolean {
    try {
      return localStorage.getItem(DISCOVERED_OPEN_KEY) === '1';
    } catch {
      return false;
    }
  }

  function saveDiscoveredOpen(open: boolean): void {
    try {
      localStorage.setItem(DISCOVERED_OPEN_KEY, open ? '1' : '0');
    } catch {
      // ignore storage errors
    }
  }

  // P6 popover menu & P7 centered modal state
  let addMenuOpen = $state(false);
  let activeModal = $state<'url' | 'paste' | 'override' | null>(null);
  let updatingAll = $state(false);

  // Import form fields
  let urlName = $state('');
  let urlValue = $state('');
  let urlAgent = $state('');
  let pasteName = $state('');
  let pasteContent = $state('');
  let submitting = $state(false);

  // Local VPN scan state
  let vpnReport = $state<VpnScanReport | null>(null);
  let vpnScanned = $state(false);
  let vpnScanning = $state(false);
  let vpnScanError = $state<string | null>(null);

  // Override editor modal state
  let overrideFor = $state<string | null>(null);
  let overrideName = $state('');
  let overrideText = $state('');
  let overrideLoading = $state(false);
  // Monotonic token: only the newest read may write `overrideText`.
  let overrideSeq = 0;

  let detailsOpen = $state<Record<string, boolean>>({});
  let discoveredOpen = $state(loadDiscoveredOpen());
  let busyCardId = $state<string | null>(null);

  let partitioned = $derived(partitionProfiles(store.profiles));
  let myProfiles = $derived(partitioned.mine);
  let discoveredProfiles = $derived(partitioned.discovered);
  let skippedDuplicates = $derived(partitioned.skippedDuplicates);
  let showDirectBanner = $derived(
    store.kernelIsRunning() && store.status?.mode === 'direct' && !isProxyEngaged(store.status),
  );

  function setDiscoveredOpen(open: boolean): void {
    discoveredOpen = open;
    saveDiscoveredOpen(open);
  }

  function toggleDiscovered(): void {
    setDiscoveredOpen(!discoveredOpen);
  }

  function toggleDetails(id: string): void {
    detailsOpen = { ...detailsOpen, [id]: !detailsOpen[id] };
  }

  function expireDate(ts: number | null | undefined): string {
    return ts ? new Date(ts * 1000).toLocaleDateString('sv-SE') : '';
  }

  function toggleAddMenu(): void {
    addMenuOpen = !addMenuOpen;
  }

  function openUrlModal(): void {
    addMenuOpen = false;
    activeModal = 'url';
  }

  function openPasteModal(): void {
    addMenuOpen = false;
    activeModal = 'paste';
  }

  function closeModal(): void {
    if (submitting) return;
    if (activeModal === 'override') closeOverride();
    activeModal = null;
  }

  function onWindowKeydown(e: KeyboardEvent): void {
    if (store.confirmDialog) return;
    if (e.key !== 'Escape') return;
    if (addMenuOpen) {
      e.preventDefault();
      addMenuOpen = false;
      return;
    }
    if (activeModal) {
      e.preventDefault();
      closeModal();
    }
  }

  onMount(() => {
    // Manual-only local VPN scan: do NOT auto-scan on mount (user clicks 扫描).
    // Already-imported subscriptions are still refreshed normally.
    void store.refreshProfiles();
  });

  function afterReport(r: UpdateReport | null, label: string): void {
    if (!r) return;
    store.lastReport = r;
    const badges = r.outcome.gates.map((g) => ({
      label: g.gate,
      ok: g.ok,
      title: g.detail,
    }));
    if (r.outcome.ok) {
      store.notify('ok', `${label}成功`, {
        detail: `${r.profile_id} · 版本 ${r.version ?? '—'}`,
        badges,
      });
    } else {
      store.notify('err', `${label}失败`, {
        detail: `${r.profile_id} · ${r.error ?? '未知错误'}`,
        badges,
        durationMs: 6500,
      });
    }
    void store.refreshProfiles();
    void store.refreshStatus();
  }

  async function adopt(id: string, name: string): Promise<void> {
    if (!!store.busy || store.backendSwitching) return;
    await store.profileActions.adoptById(id, name);
  }

  async function importUrl(): Promise<void> {
    if (submitting || !!store.busy) return;
    const name = urlName.trim();
    const url = urlValue.trim();
    const userAgent = urlAgent.trim();
    if (!url) {
      store.notify('err', '请输入订阅链接');
      return;
    }
    submitting = true;
    try {
      const ok = await store.profileActions.importUrlProfile({ name, url, userAgent });
      if (ok) {
        urlName = '';
        urlValue = '';
        urlAgent = '';
        activeModal = null;
      }
    } finally {
      submitting = false;
    }
  }

  async function importPaste(): Promise<void> {
    if (submitting || !!store.busy) return;
    const content = pasteContent.trim();
    if (!content) {
      store.notify('err', '请粘贴订阅内容（Clash YAML / Base64 / 节点链接）');
      return;
    }
    submitting = true;
    try {
      const ok = await store.profileActions.importPastedProfile({ name: pasteName.trim(), content });
      if (ok) {
        pasteName = '';
        pasteContent = '';
        activeModal = null;
      }
    } finally {
      submitting = false;
    }
  }

  function afterLocalReport(r: api.LocalImportReport, label: string): boolean {
    if (r.error) {
      store.notify('err', `${label}失败：${r.error}`);
      return false;
    }
    if (!r.changed && !r.pending) {
      store.notify('info', '配置内容未变化，当前版本已是最新');
    } else if (r.pending) {
      store.notify('ok', `${label}成功`, {
        detail: `已同步最新配置（${r.version ?? '—'}），切换该配置时自动生效`,
      });
    } else {
      store.notify('ok', `${label}成功`, { detail: `版本 ${r.version ?? '—'}` });
    }
    void store.refreshProfiles();
    void store.refreshStatus();
    return true;
  }

  async function refreshCardMeta(id: string, name: string): Promise<void> {
    if (busyCardId || !!store.busy) return;
    busyCardId = id;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      const [updated] = await Promise.all([api.refreshProfileMetadata(id), minSpin]);
      if (updated) {
        store.notify('ok', `已刷新「${name}」流量与订阅信息`, {
          detail: '未切换当前正在使用的订阅',
        });
      } else {
        store.notify('info', `「${name}」无远程订阅链接，未更新`);
      }
    } catch (e) {
      store.notify('err', `刷新「${name}」失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      await store.refreshProfiles();
      if (busyCardId === id) busyCardId = null;
    }
  }

  async function syncLocal(id: string): Promise<void> {
    if (!!store.busy || busyCardId) return;
    busyCardId = id;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      const [r] = await Promise.all([api.syncLocalFile(id), minSpin]);
      if (!r.error) {
        await store.refreshProfiles();
        const latest = store.profiles.find((p) => p.meta.id === id);
        if (latest?.meta.url) {
          const updated = await api.refreshProfileMetadata(id);
          if (updated) {
            store.notify('ok', `已刷新「${latest.meta.name}」流量与订阅信息`, {
              detail: '已同步源订阅链接并更新最新流量余额',
            });
            return;
          }
        }
      }
      afterLocalReport(r, 'VPN 配置同步');
    } catch (e) {
      store.notify('err', `VPN 配置同步失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      await store.refreshProfiles();
      if (busyCardId === id) busyCardId = null;
    }
  }

  async function scanVpn(): Promise<void> {
    if (vpnScanning || !!store.busy) return;
    addMenuOpen = false;
    vpnScanning = true;
    vpnScanError = null;
    try {
      const r = await api.scanVpnProfiles();
      vpnReport = r;
      vpnScanned = true;
      await store.refreshProfiles();
      setDiscoveredOpen(true);
      const changed = r.imported + r.updated;
      if (changed > 0) {
        store.notify('ok', `扫描完成：新发现 ${r.imported} 个、更新 ${r.updated} 个本机配置`, {
          detail: '在下方点击「同步」加入我的订阅（不启动内核），或点击「启用」立即应用',
          durationMs: 6000,
        });
      } else if (r.failed > 0) {
        store.notify('err', `扫描完成，${r.failed} 个配置导入失败`, {
          detail: firstScanError(r) ?? '可展开下方区域查看错误详情',
          durationMs: 6500,
        });
      } else if (r.found === 0) {
        store.notify('info', '未检测到本机 Clash 兼容的 VPN 配置', {
          detail: '可通过右上角「+」从订阅链接或粘贴 YAML 导入。',
        });
      } else {
        store.notify('info', '扫描完成：无新增或变化的配置');
      }
    } catch (e) {
      vpnScanned = true;
      vpnScanError = e instanceof Error ? e.message : String(e);
      store.notify('err', `VPN 配置扫描失败：${vpnScanError}`);
    } finally {
      vpnScanning = false;
    }
  }

  function firstScanError(r: VpnScanReport): string | null {
    return r.errors[0] ?? r.items.find((item) => item.error)?.error ?? null;
  }

  async function activate(id: string): Promise<void> {
    if (!!store.busy || store.backendSwitching) return;
    await store.profileActions.switchProfileById(id);
  }

  async function refresh(id: string): Promise<void> {
    if (busyCardId || !!store.busy) return;
    busyCardId = id;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      await Promise.all([store.profileActions.refreshProfileContent(id), minSpin]);
    } finally {
      if (busyCardId === id) busyCardId = null;
    }
  }

  async function updateAllSubscriptions(): Promise<void> {
    if (updatingAll || !!store.busy) return;
    const targets = [...myProfiles];
    if (!targets.length) {
      await store.refreshProfiles();
      return;
    }
    updatingAll = true;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      await store.runExclusive('更新订阅', async () => {
        const active = targets.find((p) => p.meta.active) ?? null;
        const others = targets.filter((p) => p.meta.id !== active?.meta.id);
        let okCount = 0;
        let failCount = 0;
        let activeErr: string | null = null;
        let activeBadges: { label: string; ok: boolean; title?: string }[] | undefined;

        if (active) {
          if (active.meta.url) {
            const r = await api.refreshProfile(active.meta.id);
            store.lastReport = r;
            activeBadges = r.outcome.gates.map((g) => ({ label: g.gate, ok: g.ok, title: g.detail }));
            if (r.outcome.ok) okCount += 1;
            else {
              failCount += 1;
              activeErr = r.error ?? '刷新失败';
            }
          } else if (active.local_source) {
            const sync = await api.syncLocalFile(active.meta.id);
            if (sync.error) {
              failCount += 1;
              activeErr = sync.error;
            } else {
              await store.refreshProfiles();
              const latestActive = store.profiles.find((p) => p.meta.id === active.meta.id);
              if (latestActive?.meta.url) {
                const r = await api.refreshProfile(active.meta.id);
                store.lastReport = r;
                activeBadges = r.outcome.gates.map((g) => ({ label: g.gate, ok: g.ok, title: g.detail }));
                if (r.outcome.ok) okCount += 1;
                else {
                  failCount += 1;
                  activeErr = r.error ?? '刷新失败';
                }
              } else if (
                !sync.changed &&
                !sync.pending &&
                isProfileServing(active, store.status) &&
                !active.local_source?.pending_version
              ) {
                okCount += 1;
              } else {
                const r = await api.reapplyProfile(active.meta.id);
                store.lastReport = r;
                activeBadges = r.outcome.gates.map((g) => ({ label: g.gate, ok: g.ok, title: g.detail }));
                if (r.outcome.ok) okCount += 1;
                else {
                  failCount += 1;
                  activeErr = r.error ?? '应用失败';
                }
              }
            }
          }
        }

        await Promise.allSettled(
          others.map(async (p) => {
            if (p.meta.url) {
              try {
                const updated = await api.refreshProfileMetadata(p.meta.id);
                if (updated) okCount += 1;
              } catch {
                failCount += 1;
              }
            } else if (p.local_source) {
              try {
                const sync = await api.syncLocalFile(p.meta.id);
                if (sync.error) {
                  failCount += 1;
                  return;
                }
                const metaUpdated = await api.refreshProfileMetadata(p.meta.id);
                if (metaUpdated || !sync.error) okCount += 1;
              } catch {
                failCount += 1;
              }
            }
          }),
        );

        await minSpin;
        await store.refreshProfiles();
        await store.refreshStatus();

        if (failCount === 0 && okCount > 0) {
          store.notify('ok', okCount === 1 ? '订阅更新成功' : `已更新 ${okCount} 个订阅`, {
            badges: activeBadges,
            detail: others.length ? '当前订阅已刷新，其他订阅已同步最新信息' : '当前订阅已刷新并应用',
          });
        } else if (failCount > 0 && okCount > 0) {
          store.notify('info', `已更新 ${okCount} 个订阅，${failCount} 个失败`, {
            detail: activeErr ?? undefined,
            badges: activeBadges,
          });
        } else if (failCount > 0) {
          store.notify('err', `更新失败（${failCount} 个）`, {
            detail: activeErr ?? undefined,
            badges: activeBadges,
          });
        } else {
          store.notify('info', '没有可更新的订阅');
        }
      });
    } finally {
      updatingAll = false;
    }
  }

  async function remove(id: string, name: string, discovered = false): Promise<void> {
    const confirmed = await store.confirm(
      discovered
        ? {
            title: '移除发现的配置',
            message: `确定移除「${name}」吗？`,
            detail: '仅清除 Aether Clash 内的待同步副本与历史版本，不会影响原 VPN 客户端文件。',
            confirmText: '确认移除',
            cancelText: '取消',
            tone: 'danger',
            icon: 'trash',
          }
        : {
            title: '删除订阅',
            message: `确定删除订阅「${name}」吗？`,
            detail: '删除后无法恢复，该订阅的历史版本与自定义覆写也会一并清除。',
            confirmText: '确认删除',
            cancelText: '取消',
            tone: 'danger',
            icon: 'trash',
          },
    );
    if (!confirmed) return;
    const ok = await store.runExclusiveVoid('删除订阅', () => api.removeProfile(id));
    if (ok) {
      store.notify('ok', `已删除 ${name}`);
      if (overrideFor === id) {
        closeOverride();
        activeModal = null;
      }
      await store.refreshProfiles();
      await store.refreshStatus();
    }
  }

  function closeOverride(): void {
    overrideSeq += 1;
    overrideFor = null;
    overrideName = '';
    overrideLoading = false;
  }

  async function openOverride(id: string, name: string): Promise<void> {
    const seq = ++overrideSeq;
    overrideFor = id;
    overrideName = name;
    overrideText = '';
    overrideLoading = true;
    activeModal = 'override';
    try {
      const text = (await api.readOverride(id)) ?? '';
      if (seq !== overrideSeq || overrideFor !== id) return;
      overrideText = text;
    } catch (e) {
      if (seq !== overrideSeq || overrideFor !== id) return;
      store.notify('err', `读取覆写失败：${e instanceof Error ? e.message : String(e)}`);
      overrideText = '';
    } finally {
      if (seq === overrideSeq && overrideFor === id) overrideLoading = false;
    }
  }

  async function saveOverride(): Promise<void> {
    const id = overrideFor;
    if (!id || overrideLoading || !!store.busy) return;
    const r = await store.runExclusive('保存覆写', () =>
      api.saveOverride(id, overrideText.trim() ? overrideText : null),
    );
    if (r) {
      afterReport(r, '保存覆写');
      if (r.outcome.ok) {
        closeOverride();
        activeModal = null;
      }
    }
  }

  async function reapply(id: string): Promise<void> {
    if (!!store.busy || store.backendSwitching) return;
    await store.profileActions.reapplyById(id);
  }

  function quota(ui: { upload?: number | null; download?: number | null; total?: number | null; expire?: number | null } | null) {
    if (!ui) return null;
    const used = (ui.upload ?? 0) + (ui.download ?? 0);
    const total = ui.total ?? 0;
    const pct = quotaPercent(used, total);
    const width = quotaBarWidth(used, total);
    const pctText = formatQuotaPercent(used, total);
    const days = daysUntil(ui.expire);
    return { used, total, pct, width, pctText, days };
  }
</script>

<svelte:window onkeydown={onWindowKeydown} />

<div class="page">
  <header class="page-head">
    <h1>配置</h1>
    <span class="badge num">{myProfiles.length}</span>
    <span class="spacer"></span>
    <div class="head-actions">
      <button
        type="button"
        class="head-circle-btn"
        title={updatingAll ? '正在更新订阅…' : '更新订阅'}
        aria-label="更新订阅"
        disabled={updatingAll || !!store.busy || !myProfiles.length}
        onclick={() => void updateAllSubscriptions()}
      >
        <Icon name="refresh" size={15} class={updatingAll ? 'spin' : ''} />
      </button>
      <div class="add-wrap" class:open={addMenuOpen}>
        <button
          type="button"
          class="add-btn"
          class:open={addMenuOpen}
          title="添加订阅"
          aria-label="添加订阅"
          aria-haspopup="menu"
          aria-expanded={addMenuOpen}
          onclick={toggleAddMenu}
        >
          <Icon name="plus" size={17} stroke={2} />
        </button>

        {#if addMenuOpen}
          <button
            type="button"
            class="pop-backdrop"
            aria-label="关闭添加菜单"
            tabindex="-1"
            onclick={() => (addMenuOpen = false)}
          ></button>
          <div class="add-menu" role="menu" aria-label="添加订阅方式">
            <button type="button" role="menuitem" class="menu-item" onclick={openUrlModal}>
              <Icon name="link" size={15} />
              <span>从链接导入</span>
            </button>
            <button type="button" role="menuitem" class="menu-item" onclick={openPasteModal}>
              <Icon name="clipboard" size={15} />
              <span>粘贴 YAML / Base64</span>
            </button>
            <div class="menu-sep" role="separator"></div>
            <button type="button" role="menuitem" class="menu-item" disabled={vpnScanning || !!store.busy} onclick={() => void scanVpn()}>
              <Icon name="refresh" size={15} class={vpnScanning ? 'spin' : ''} />
              <span>{vpnScanning ? '正在扫描…' : '扫描本机 VPN 配置'}</span>
            </button>
          </div>
        {/if}
      </div>
    </div>
  </header>

  {#if showDirectBanner}
    <section class="panel proxy-direct-banner row wrap">
      <Icon name="alert" size={16} />
      <div class="banner-text">
        <strong>内核运行中，但尚未开启代理</strong>
        <span class="muted small">当前为直连模式，应用流量不经过代理。开启「系统代理」或「虚拟网卡」后才会走代理。</span>
      </div>
      <span class="spacer"></span>
      <button
        type="button"
        class="primary sm"
        disabled={!!store.busy || store.backendSwitching}
        onclick={() => void store.setMode('system_proxy')}
      >
        开启系统代理
      </button>
      <button type="button" class="ghost sm" onclick={() => store.go('dashboard')}>前往仪表盘</button>
    </section>
  {/if}

  {#if !myProfiles.length}
    <section class="panel empty-state">
      <span class="empty-icon"><Icon name="layers" size={22} /></span>
      <strong>还没有已导入的订阅</strong>
      <p class="muted small">从订阅链接导入或粘贴配置内容；也可以手动扫描本机已安装的其他 Clash 兼容 VPN 配置。</p>
      <div class="row wrap empty-actions">
        <button type="button" class="primary sm" onclick={openUrlModal}>
          <Icon name="link" size={13} />从链接导入
        </button>
        <button type="button" class="ghost sm" onclick={openPasteModal}>
          <Icon name="clipboard" size={13} />粘贴导入
        </button>
        <button type="button" class="ghost sm" onclick={() => void scanVpn()} disabled={vpnScanning || !!store.busy}>
          <Icon name="refresh" size={13} class={vpnScanning ? 'spin' : ''} />{vpnScanning ? '扫描中…' : '扫描本机 VPN'}
        </button>
      </div>
    </section>
  {:else}
    <div class="profiles">
      {#each myProfiles as p (p.meta.id)}
        {@const q = quota(p.meta.userinfo)}
        {@const link = p.local_source}
        {@const isExpanded = !!detailsOpen[p.meta.id]}
        {@const expDate = expireDate(p.meta.userinfo?.expire)}
        {@const isServing = isProfileServing(p, store.status)}
        {@const hasVersion = hasUsableVersion(p)}
        {@const hasActivePendingUpdate = hasActivePendingLocalUpdate(p, store.status)}
        {@const displayVer = profileDisplayVersion(p)}
        {@const cardDisabled = (isServing && !hasActivePendingUpdate) || !hasVersion || !!store.busy || store.backendSwitching || !!busyCardId}
        <article class="profile" class:active={p.meta.active} class:clickable={!cardDisabled}>
          <button
            type="button"
            class="card-hit"
            disabled={cardDisabled}
            title={hasActivePendingUpdate ? `点击应用新版本 ${link?.pending_version ?? ''}` : !hasVersion ? '无可用配置版本，请刷新订阅或同步本地文件' : isServing ? (isProxyEngaged(store.status) ? '当前代理使用中' : '当前配置运行中（直连未开代理）') : p.meta.active ? '已选中，请点击电源键连接' : `点击切换到「${p.meta.name}」`}
            aria-label={hasActivePendingUpdate ? `应用更新 ${p.meta.name}` : isServing ? `${p.meta.name} 当前使用中` : `启用订阅 ${p.meta.name}`}
            onclick={() => (hasActivePendingUpdate ? reapply(p.meta.id) : activate(p.meta.id))}
          ></button>
          <div class="p-head">
            <strong class="name" title={p.meta.name}>{p.meta.name}</strong>
            {#if expDate}
              <span
                class="exp-pill num"
                class:warn={q?.days !== null && q !== null && q.days > 0 && q.days <= 7}
                class:bad={q?.days === 0}
                title={q?.days === 0 ? '已到期' : q?.days != null ? `剩余 ${q.days} 天` : `到期日 ${expDate}`}
              >
                {expDate}
              </span>
            {/if}
            {#if hasActivePendingUpdate}
              <span class="badge soft-warn tiny" title={`新版本 ${link?.pending_version ?? ''} 待应用`}>有更新</span>
            {:else if !hasVersion}
              <span class="badge soft-bad tiny" title="尚未生成可用配置版本，请刷新订阅或同步本地文件">无可用配置</span>
            {/if}
            <span class="faint ago num" title={formatUnixTime(p.meta.updated_at)}>{formatAgo(p.meta.updated_at)}</span>
            {#if isServing}
              <span class="active-check" title={isProxyEngaged(store.status) ? '代理运行中' : '内核运行中（当前直连）'} aria-hidden="true">
                <Icon name="check" size={12} stroke={2.4} />
              </span>
            {:else if p.meta.active}
              <span class="active-check idle" title="当前选中的配置（内核未运行）" aria-hidden="true">
                <Icon name="check" size={12} stroke={2.4} />
              </span>
            {/if}
          </div>

          {#if q && q.total > 0}
            <div class="quota">
              <span class="quota-text muted num">
                {formatBytes(q.used)} / {formatBytes(q.total)}
                <span class="faint">· {q.pctText}</span>
              </span>
              <div class="bar"><div class="bar-fill" style={`width:${q.width}%`}></div></div>
            </div>
          {:else}
            <div class="quota">
              <span class="quota-text faint">{p.meta.url ? '远程订阅' : link ? '本地 VPN 同步' : '本地配置'}</span>
              <div class="bar empty-bar"></div>
            </div>
          {/if}

          {#if p.meta.last_error}
            <div class="err-bar" title={p.meta.last_error}>
              <Icon name="alert" size={12} />
              <span class="ellipsis">{p.meta.last_error}</span>
            </div>
          {/if}

          <div class="p-foot">
            <span class="faint meta-text ellipsis num">
              {p.meta.url ? '订阅' : link ? '本地' : '手动'} · {p.versions.length} 版本
            </span>
            <span class="spacer"></span>
            <div class="foot-btns">
              {#if p.meta.url}
                <button
                  type="button"
                  class="icon-act"
                  title={p.meta.active ? '刷新订阅与流量信息并热重载' : '刷新流量与订阅信息（不切换当前订阅）'}
                  aria-label={`刷新 ${p.meta.name}`}
                  onclick={() => (p.meta.active ? refresh(p.meta.id) : refreshCardMeta(p.meta.id, p.meta.name))}
                  disabled={!!store.busy || !!busyCardId}
                >
                  <Icon name="refresh" size={13} class={busyCardId === p.meta.id ? 'spin' : ''} />
                </button>
              {:else if link}
                <button
                  type="button"
                  class="icon-act"
                  title={p.meta.active ? '刷新订阅与流量信息' : '同步本地配置并尝试刷新流量信息'}
                  aria-label={`同步 ${p.meta.name}`}
                  onclick={() => (p.meta.active ? refresh(p.meta.id) : syncLocal(p.meta.id))}
                  disabled={!!store.busy || !!busyCardId}
                >
                  <Icon name="refresh" size={13} class={busyCardId === p.meta.id ? 'spin' : ''} />
                </button>
              {/if}
              <button
                type="button"
                class="icon-act"
                title="编辑覆写"
                aria-label={`编辑 ${p.meta.name} 覆写`}
                onclick={() => void openOverride(p.meta.id, p.meta.name)}
              >
                <Icon name="settings" size={13} />
              </button>
              <button
                type="button"
                class="icon-act"
                class:on={isExpanded}
                title="配置详情"
                aria-label={`查看 ${p.meta.name} 详情`}
                aria-expanded={isExpanded}
                onclick={() => toggleDetails(p.meta.id)}
              >
                <Icon name="info" size={13} />
              </button>
              <button
                type="button"
                class="icon-act del"
                title={`删除订阅 ${p.meta.name}`}
                aria-label={`删除订阅 ${p.meta.name}`}
                onclick={() => remove(p.meta.id, p.meta.name)}
                disabled={!!store.busy}
              >
                <Icon name="trash" size={13} />
              </button>
            </div>
          </div>

          {#if isExpanded}
            <div class="details-box">
              {#if displayVer}
                <div class="detail-line">
                  <span class="faint">版本</span>
                  <span class="mono ellipsis" title={displayVer}>{displayVer}</span>
                </div>
              {/if}
              {#if hasActivePendingUpdate && link?.pending_version}
                <div class="detail-line">
                  <span class="faint">新版本</span>
                  <span class="mono ellipsis" title={link.pending_version}>{link.pending_version}</span>
                </div>
              {/if}
              {#if link}
                <div class="detail-line">
                  <span class="faint">来源</span>
                  <span class="mono url" title={link.source_path}>{link.source_path}</span>
                </div>
              {/if}
              {#if p.meta.url}
                <div class="detail-line">
                  <span class="faint">链接</span>
                  <span class="mono url" title={p.meta.url}>{p.meta.url}</span>
                </div>
              {/if}
            </div>
          {/if}
        </article>
      {/each}
    </div>
  {/if}

  <section class="discovered-section">
    <div class="discovered-head">
      <button
        type="button"
        class="ghost sm section-toggle"
        aria-expanded={discoveredOpen}
        onclick={toggleDiscovered}
      >
        <span class="chev" class:open={discoveredOpen}><Icon name="chevron" size={13} /></span>
        <h2>本机 VPN 发现</h2>
      </button>
      <span class="badge num">{discoveredProfiles.length}</span>
      <span class="spacer"></span>
      <button type="button" class="sm ghost rescan-btn" onclick={() => scanVpn()} disabled={vpnScanning || !!store.busy}>
        <Icon name="refresh" size={13} class={vpnScanning ? 'spin' : ''} />{vpnScanning ? '扫描中…' : vpnReport ? '重新扫描' : '扫描'}
      </button>
    </div>

    {#if discoveredOpen}
      <div class="discovered-meta">
        <p class="hint" style="margin:0">
          点击上方「扫描」手动检测本机其他 Clash 兼容 VPN 的配置，不会自动扫描。「同步」仅加入上方「我的订阅」（不启动内核），「启用」会立即应用并启动内核；已导入的配置会一直保留在上方列表。
        </p>
        {#if vpnReport?.detected_clients.length}
          <span class="badge soft-ok clients-badge" title={`已识别 ${vpnReport.detected_clients.join('、')}`}><Icon name="check" size={11} /><span class="ellipsis">已识别 {vpnReport.detected_clients.join('、')}</span></span>
        {/if}
        {#if vpnReport?.imported}<span class="badge soft-ok tiny">新发现 {vpnReport.imported}</span>{/if}
        {#if vpnReport?.updated}<span class="badge soft-ok tiny">已更新 {vpnReport.updated}</span>{/if}
        {#if vpnReport?.failed}<span class="badge soft-bad tiny">失败 {vpnReport.failed}</span>{/if}
      </div>

      {#if skippedDuplicates.length}
        <p class="faint small dup-note">
          已忽略 {skippedDuplicates.length} 个与「我的订阅」重复的配置（{skippedDuplicates.map((d) => d.meta.name).join('、')}）。
        </p>
      {/if}

      {#if vpnScanError}
        <p class="err small sync-msg">{vpnScanError}</p>
      {:else if vpnReport && vpnReport.failed > 0 && firstScanError(vpnReport)}
        <p class="err small sync-msg">部分配置文件未通过校验：{firstScanError(vpnReport)}</p>
      {/if}

      {#if !discoveredProfiles.length}
        <p class="faint small no-discovered">
          {vpnScanning
            ? '正在扫描已安装 VPN 的配置目录…'
            : vpnScanned
              ? '本次扫描没有待同步的新配置（已导入的订阅保留在上方）。'
              : '尚未扫描本机 VPN 配置，点击上方「扫描」开始检测。'}
        </p>
      {:else}
        <div class="profiles">
          {#each discoveredProfiles as p (p.meta.id)}
            {@const q = quota(p.meta.userinfo)}
            {@const link = p.local_source}
            {@const isExpanded = !!detailsOpen[p.meta.id]}
            {@const expDate = expireDate(p.meta.userinfo?.expire)}
            <article class="profile discovered">
              <div class="p-head">
                <strong class="name" title={p.meta.name}>{p.meta.name}</strong>
                {#if expDate}
                  <span class="exp-pill num">{expDate}</span>
                {/if}
                <span class="faint ago num" title={formatUnixTime(p.meta.updated_at)}>{formatAgo(p.meta.updated_at)}</span>
              </div>

              {#if q && q.total > 0}
                <div class="quota">
                  <span class="quota-text muted num">
                    {formatBytes(q.used)} / {formatBytes(q.total)}
                    <span class="faint">· {q.pctText}</span>
                  </span>
                  <div class="bar"><div class="bar-fill muted-fill" style={`width:${q.width}%`}></div></div>
                </div>
              {:else}
                <div class="quota">
                  <span class="quota-text faint">本地 VPN 配置</span>
                  <div class="bar empty-bar"></div>
                </div>
              {/if}

              <div class="p-foot">
                <button type="button" class="btn-activate xs" onclick={() => adopt(p.meta.id, p.meta.name)} disabled={!!store.busy || store.backendSwitching} title="加入「我的订阅」，不启动内核">
                  <Icon name="download" size={12} />同步
                </button>
                <button type="button" class="btn-soft xs" onclick={() => activate(p.meta.id)} disabled={!!store.busy || store.backendSwitching} title="立即应用并启动内核">
                  <Icon name="play" size={11} />启用
                </button>
                <span class="spacer"></span>
                <div class="foot-btns">
                  <button
                    type="button"
                    class="icon-act"
                    class:on={isExpanded}
                    title="配置详情"
                    aria-label={`查看 ${p.meta.name} 详情`}
                    aria-expanded={isExpanded}
                    onclick={() => toggleDetails(p.meta.id)}
                  >
                    <Icon name="info" size={13} />
                  </button>
                  <button
                    type="button"
                    class="icon-act del"
                    title={`移除 ${p.meta.name}`}
                    aria-label={`移除 ${p.meta.name}`}
                    onclick={() => remove(p.meta.id, p.meta.name, true)}
                    disabled={!!store.busy}
                  >
                    <Icon name="trash" size={13} />
                  </button>
                </div>
              </div>

              {#if isExpanded && link}
                <div class="details-box">
                  <div class="detail-line">
                    <span class="faint">来源</span>
                    <span class="mono url" title={link.source_path}>{link.source_path}</span>
                  </div>
                  {#if link.pending_version}
                    <div class="detail-line">
                      <span class="faint">版本</span>
                      <span class="mono ellipsis" title={link.pending_version}>{link.pending_version}</span>
                    </div>
                  {/if}
                </div>
              {/if}
            </article>
          {/each}
        </div>
      {/if}
    {/if}
  </section>
</div>

<!-- P7-style centered grouped-form modals -->
{#if activeModal}
  <button
    type="button"
    class="modal-backdrop"
    aria-label="关闭弹窗"
    tabindex="-1"
    onclick={closeModal}
  ></button>

  <div
    class="modal-card"
    class:wide={activeModal === 'paste'}
    class:wider={activeModal === 'override'}
    role="dialog"
    aria-modal="true"
    aria-label={activeModal === 'url' ? '从链接导入' : activeModal === 'paste' ? '粘贴导入' : `覆写 ${overrideName}`}
    tabindex="-1"
  >
    <div class="modal-head">
      <h2>
        {#if activeModal === 'url'}从链接导入{:else if activeModal === 'paste'}粘贴导入{:else}覆写 · {overrideName}{/if}
      </h2>
      <button
        type="button"
        class="modal-close"
        title="关闭（Esc）"
        aria-label="关闭"
        disabled={submitting}
        onclick={closeModal}
      >
        <Icon name="close" size={15} />
      </button>
    </div>

    {#if activeModal === 'url'}
      <form class="modal-form" onsubmit={(e) => { e.preventDefault(); void importUrl(); }}>
        <div class="group-box">
          <label class="group-row">
            <span class="row-label">名称</span>
            <input type="text" placeholder="可选" bind:value={urlName} />
          </label>
          <label class="group-row">
            <span class="row-label">链接</span>
            <input type="text" placeholder="必填，https://…" bind:value={urlValue} />
          </label>
          <label class="group-row">
            <span class="row-label">User-Agent</span>
            <input type="text" placeholder="可选，默认 clash.meta" bind:value={urlAgent} />
          </label>
        </div>

        <div class="modal-foot">
          <button type="button" class="pill-cancel" disabled={submitting} onclick={closeModal}>取消</button>
          <button type="submit" class="pill-submit" disabled={submitting || !!store.busy || !urlValue.trim()}>
            {submitting ? '导入中…' : '导入并应用'}
          </button>
        </div>
      </form>
    {:else if activeModal === 'paste'}
      <form class="modal-form" onsubmit={(e) => { e.preventDefault(); void importPaste(); }}>
        <div class="group-box">
          <label class="group-row">
            <span class="row-label">名称</span>
            <input type="text" placeholder="可选" bind:value={pasteName} />
          </label>
          <div class="group-area">
            <span class="row-label">订阅内容（Clash YAML / Base64 / 节点 URI）</span>
            <textarea rows="8" placeholder="粘贴订阅原文…" bind:value={pasteContent}></textarea>
          </div>
        </div>

        <div class="modal-foot">
          <button type="button" class="pill-cancel" disabled={submitting} onclick={closeModal}>取消</button>
          <button type="submit" class="pill-submit" disabled={submitting || !!store.busy || !pasteContent.trim()}>
            {submitting ? '导入中…' : '导入并应用'}
          </button>
        </div>
      </form>
    {:else if activeModal === 'override'}
      <div class="modal-form">
        <p class="modal-hint">深合并到订阅配置之上（映射递归合并、序列替换）。留空保存即删除覆写。</p>
        <div class="group-box">
          <div class="group-area">
            {#if overrideLoading}
              <p class="muted small" style="margin:24px 0; text-align:center">读取中…</p>
            {:else}
              <textarea
                rows="12"
                bind:value={overrideText}
                placeholder={'# 例：\nmode: rule\ndns:\n  enable: true\n'}
              ></textarea>
            {/if}
          </div>
        </div>

        <div class="modal-foot">
          <button type="button" class="pill-cancel" disabled={!!store.busy} onclick={closeModal}>取消</button>
          <button
            type="button"
            class="pill-submit"
            disabled={!!store.busy || overrideLoading}
            onclick={() => void saveOverride()}
          >
            保存并应用
          </button>
        </div>
      </div>
    {/if}
  </div>
{/if}

<style>
  /* ---- Top-right P5 toolbar ---- */
  .head-actions {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .head-circle-btn {
    width: 34px;
    height: 34px;
    padding: 0;
    border: 1px solid var(--border-color);
    border-radius: 999px;
    background: var(--card);
    color: var(--muted);
    box-shadow: var(--shadow-sm);
    transition: background 0.14s ease, color 0.14s ease, border-color 0.14s ease;
  }

  .head-circle-btn:hover:not(:disabled) {
    background: var(--card-hover);
    border-color: var(--line-strong);
    color: var(--text);
  }

  .add-wrap {
    position: relative;
    display: inline-flex;
  }

  .add-wrap.open {
    z-index: var(--z-popover-panel);
  }

  .add-btn {
    position: relative;
    z-index: 1;
    width: 34px;
    height: 34px;
    padding: 0;
    border: 1px solid var(--border-color);
    border-radius: 999px;
    background: var(--card);
    color: var(--text);
    box-shadow: var(--shadow-sm);
    transition: background 0.16s ease, color 0.16s ease, transform 0.26s var(--ease-bounce), border-color 0.16s ease;
  }

  .add-btn:hover:not(:disabled) {
    background: var(--card-hover);
    border-color: var(--line-strong);
  }

  .add-btn.open {
    background: var(--primary);
    border-color: transparent;
    color: var(--on-primary);
    transform: rotate(45deg);
  }

  .empty-state {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    padding: 40px 20px;
    text-align: center;
  }

  .empty-state p {
    margin: 0 0 4px;
    max-width: 520px;
  }

  .empty-actions {
    justify-content: center;
  }

  .proxy-direct-banner {
    padding: 12px 16px;
    gap: 10px;
    border-color: color-mix(in srgb, var(--warn) 40%, var(--line));
    background: color-mix(in srgb, var(--warn-soft) 45%, var(--card));
  }

  .proxy-direct-banner > :global(.icon) {
    color: var(--warn);
    flex: none;
  }

  .proxy-direct-banner .banner-text {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 200px;
  }

  .empty-icon {
    width: 44px;
    height: 44px;
    border-radius: 50%;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--card-2);
    color: var(--muted);
  }

  /* ---- P5-inspired compact 3-col grid ---- */
  .profiles {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(300px, 1fr));
    gap: 12px;
    align-items: start;
  }

  .profile {
    position: relative;
    background: var(--card);
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-card);
    padding: 14px 15px 11px;
    box-shadow: var(--tile-shadow);
    display: flex;
    flex-direction: column;
    gap: 9px;
    min-width: 0;
    transition: border-color 0.18s var(--ease-spring), background 0.18s var(--ease-spring), transform 0.2s var(--ease-spring), box-shadow 0.2s var(--ease-spring);
  }

  .profile:hover {
    border-color: var(--line-strong);
    transform: translateY(-2px);
    box-shadow: var(--shadow-sm);
  }

  .profile.clickable:hover {
    border-color: var(--primary-ring);
    background: color-mix(in srgb, var(--primary-soft) 18%, var(--card));
  }

  .profile.active {
    border-color: var(--primary-ring);
    background: color-mix(in srgb, var(--primary-soft) 36%, var(--card));
  }

  .card-hit {
    position: absolute;
    inset: 0;
    z-index: 1;
    width: 100%;
    height: 100%;
    padding: 0;
    border: none;
    border-radius: inherit;
    background: transparent;
    cursor: default;
  }

  .card-hit:not(:disabled) {
    cursor: pointer;
  }

  .card-hit:hover:not(:disabled),
  .card-hit:active:not(:disabled) {
    background: transparent;
    transform: none;
  }

  .card-hit:disabled {
    opacity: 1;
    cursor: default;
  }

  .card-hit:focus-visible {
    outline: 2px solid var(--primary);
    outline-offset: -2px;
  }

  .p-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .name {
    flex: 1 1 72px;
    font-size: calc(13.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 56px;
  }

  .exp-pill {
    flex: none;
    white-space: nowrap;
    font-size: calc(10px * var(--ui-scale));
    font-weight: 600;
    padding: 1px 7px;
    border-radius: 999px;
    background: var(--primary-soft);
    color: var(--primary);
    line-height: 1.45;
  }

  .exp-pill.warn {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .exp-pill.bad {
    background: var(--bad-soft);
    color: var(--bad);
  }

  .badge.tiny {
    flex: none;
    white-space: nowrap;
    padding: 1px 6px;
    font-size: calc(10px * var(--ui-scale));
  }

  .ago {
    flex: none;
    margin-left: auto;
    font-size: calc(10.5px * var(--ui-scale));
    white-space: nowrap;
  }

  /* Circular active indicator (P5 checkmark style) */
  .active-check {
    width: 21px;
    height: 21px;
    flex: none;
    border-radius: 999px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--primary);
    color: var(--on-primary);
    animation: pop-once 0.34s var(--ease-bounce);
  }

  .active-check.idle {
    background: var(--primary-soft);
    color: var(--primary);
    animation: none;
  }

  .quota {
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
  }

  .quota-text {
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.3;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .bar {
    height: 4px;
    border-radius: 999px;
    background: var(--card-2);
    overflow: hidden;
  }

  .bar.empty-bar {
    opacity: 0.55;
  }

  .bar-fill {
    height: 100%;
    border-radius: 999px;
    background: var(--primary);
    transition: width 0.25s ease;
  }

  .bar-fill.muted-fill {
    background: var(--faint);
  }

  .err-bar {
    position: relative;
    z-index: 2;
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 4px 8px;
    border-radius: var(--radius-xs);
    background: var(--bad-soft);
    color: var(--bad);
    font-size: calc(11px * var(--ui-scale));
    min-width: 0;
  }

  .p-foot {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-top: 6px;
    border-top: 1px solid var(--line);
    min-width: 0;
  }

  .meta-text {
    font-size: calc(10.5px * var(--ui-scale));
  }

  .foot-btns {
    position: relative;
    z-index: 2;
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex: none;
  }

  .icon-act {
    width: 28px;
    height: 28px;
    padding: 0;
    border: none;
    border-radius: 9px;
    background: transparent;
    color: var(--muted);
  }

  .icon-act:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .icon-act.on {
    background: var(--card-2);
    color: var(--text-strong);
  }

  .icon-act.del:hover:not(:disabled) {
    background: var(--bad-soft);
    color: var(--bad);
  }

  .details-box {
    position: relative;
    z-index: 2;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 7px 9px;
    background: var(--card-2);
    border-radius: var(--radius-xs);
    font-size: calc(10.5px * var(--ui-scale));
    animation: detail-reveal 0.14s cubic-bezier(0.2, 0, 0, 1) both;
  }

  @keyframes detail-reveal {
    from { opacity: 0; transform: translateY(-2px); }
    to { opacity: 1; transform: none; }
  }

  .detail-line {
    display: grid;
    grid-template-columns: 40px minmax(0, 1fr);
    gap: 6px;
    align-items: baseline;
  }

  .url {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted);
  }

  /* ---- Discovered section (default collapsed) ---- */
  .discovered-section {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin-top: 6px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }

  .discovered-head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px 8px;
    min-height: 28px;
  }

  .clients-badge {
    min-width: 0;
    max-width: 280px;
  }

  .clients-badge :global(.icon) {
    flex: none;
  }

  .rescan-btn {
    flex: none;
    white-space: nowrap;
  }

  .section-toggle {
    gap: 5px;
    padding: 4px 6px 4px 2px;
    color: var(--text);
  }

  .section-toggle h2 {
    font-size: calc(13.5px * var(--ui-scale));
    color: var(--text-strong);
  }

  .section-toggle:hover:not(:disabled) {
    background: transparent;
    color: var(--text-strong);
  }

  .section-toggle:active:not(:disabled) {
    transform: none;
    background: transparent;
    opacity: 0.78;
  }

  .chev {
    display: inline-flex;
    transition: transform 0.16s ease;
  }

  .chev.open {
    transform: rotate(180deg);
  }

  .discovered-meta {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px 10px;
  }

  .dup-note,
  .sync-msg,
  .no-discovered {
    margin: 0;
  }

  .profile.discovered {
    border-style: dashed;
    border-color: var(--line-strong);
    background: color-mix(in srgb, var(--card) 72%, var(--bg));
    box-shadow: none;
  }

  .profile.discovered:hover {
    background: var(--card);
    border-style: solid;
    border-color: var(--primary-ring);
  }

  button.xs {
    padding: 4px 10px;
    font-size: calc(11px * var(--ui-scale));
    border-radius: 999px;
  }

  .btn-activate {
    background: var(--primary-soft);
    border-color: transparent;
    color: var(--primary);
    font-weight: 600;
  }

  .btn-activate:hover:not(:disabled) {
    background: var(--primary);
    color: var(--on-primary);
  }

  .btn-soft {
    background: var(--card-2);
    border-color: transparent;
    color: var(--text);
  }

  .btn-soft:hover:not(:disabled) {
    background: var(--card-hover);
  }

  /* ---- P6 popover menu ---- */
  .pop-backdrop {
    position: fixed;
    inset: 0;
    padding: 0;
    border: none;
    border-radius: 0;
    background: transparent;
    z-index: var(--z-popover);
    cursor: default;
  }

  .pop-backdrop:hover:not(:disabled),
  .pop-backdrop:active:not(:disabled) {
    background: transparent;
    border-color: transparent;
    transform: none;
    filter: none;
  }

  .add-menu {
    position: absolute;
    top: calc(100% + 6px);
    right: 0;
    z-index: var(--z-popover-panel);
    min-width: 196px;
    padding: 6px;
    border-radius: 16px;
    background: var(--card);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow);
    display: flex;
    flex-direction: column;
    gap: 2px;
    transform-origin: top right;
    animation: pop-in 0.14s cubic-bezier(0.2, 0.8, 0.2, 1) both;
  }

  @keyframes pop-in {
    from { opacity: 0; transform: scale(0.94) translateY(-4px); }
    to { opacity: 1; transform: none; }
  }

  .menu-item {
    width: 100%;
    justify-content: flex-start;
    gap: 10px;
    padding: 9px 12px;
    border: none;
    border-radius: 11px;
    background: transparent;
    color: var(--text);
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 500;
  }

  .menu-item:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text-strong);
  }

  .menu-item:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
    color: var(--text-strong);
  }

  .menu-sep {
    height: 1px;
    margin: 4px 8px;
    background: var(--line);
  }

  /* ---- P7 centered grouped-form modals ---- */
  .modal-backdrop {
    position: fixed;
    inset: 0;
    padding: 0;
    border: none;
    border-radius: 0;
    background: rgba(8, 10, 18, 0.54);
    backdrop-filter: blur(5px);
    z-index: var(--z-modal-backdrop);
    cursor: default;
    animation: fade-in 0.16s ease both;
  }

  .modal-backdrop:hover:not(:disabled),
  .modal-backdrop:active:not(:disabled) {
    background: rgba(8, 10, 18, 0.54);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  :global(html[data-theme='light']) .modal-backdrop,
  :global(html[data-theme='light']) .modal-backdrop:hover:not(:disabled),
  :global(html[data-theme='light']) .modal-backdrop:active:not(:disabled) {
    background: rgba(20, 26, 48, 0.28);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  @keyframes fade-in {
    from { opacity: 0; }
    to { opacity: 1; }
  }

  .modal-card {
    position: fixed;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    z-index: var(--z-modal);
    width: min(440px, calc(100vw - 32px));
    max-height: calc(100vh - 48px);
    overflow-y: auto;
    scrollbar-gutter: stable;
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 18px 18px 16px;
    border-radius: 22px;
    background: color-mix(in srgb, var(--card) 94%, transparent);
    backdrop-filter: blur(18px) saturate(1.2);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow);
    outline: none;
    animation: modal-in 0.18s cubic-bezier(0.2, 0.8, 0.2, 1) both;
  }

  .modal-card.wide {
    width: min(520px, calc(100vw - 32px));
  }

  .modal-card.wider {
    width: min(580px, calc(100vw - 32px));
  }

  @keyframes modal-in {
    from { opacity: 0; transform: translate(-50%, -48%) scale(0.96); }
    to { opacity: 1; transform: translate(-50%, -50%) scale(1); }
  }

  .modal-head {
    position: relative;
    display: flex;
    align-items: center;
    justify-content: center;
    min-height: 30px;
  }

  .modal-head h2 {
    font-size: calc(15px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    max-width: calc(100% - 72px);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .modal-close {
    position: absolute;
    right: 0;
    width: 30px;
    height: 30px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: var(--card-2);
    color: var(--muted);
  }

  .modal-close:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .modal-form {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }

  .modal-hint {
    margin: -4px 2px 0;
    font-size: calc(11.5px * var(--ui-scale));
    color: var(--muted);
    text-align: center;
  }

  .group-box {
    background: var(--card-2);
    border: 1px solid var(--line);
    border-radius: 14px;
    overflow: hidden;
    display: flex;
    flex-direction: column;
  }

  .group-row {
    display: grid;
    grid-template-columns: 88px minmax(0, 1fr);
    align-items: center;
    gap: 10px;
    padding: 4px 14px;
    min-height: 44px;
    border-bottom: 1px solid var(--line);
    transition: background 0.14s ease;
  }

  .group-row:focus-within {
    background: color-mix(in srgb, var(--primary-soft) 35%, var(--card-2));
  }

  .group-row:last-child {
    border-bottom: none;
  }

  .row-label {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 500;
    color: var(--text);
    white-space: nowrap;
  }

  .group-row input {
    width: 100%;
    border: none;
    border-radius: 0;
    background: transparent;
    padding: 8px 0;
    text-align: right;
    box-shadow: none;
    color: var(--text-strong);
    font-size: calc(12.5px * var(--ui-scale));
  }

  .group-row input:hover,
  .group-row input:focus,
  .group-row input:focus-visible {
    border: none;
    box-shadow: none;
    outline: none;
  }

  .group-row input::placeholder {
    color: var(--faint);
  }

  .group-area {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 11px 14px;
  }

  .group-area textarea {
    width: 100%;
    border: none;
    border-radius: 8px;
    background: transparent;
    padding: 4px 0;
    box-shadow: none;
    resize: vertical;
    min-height: 120px;
  }

  .group-area textarea:hover,
  .group-area textarea:focus,
  .group-area textarea:focus-visible {
    border: none;
    box-shadow: none;
    outline: none;
  }

  .modal-foot {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
  }

  .pill-cancel,
  .pill-submit {
    height: 38px;
    border: none;
    border-radius: 999px;
    font-size: calc(13px * var(--ui-scale));
    font-weight: 600;
  }

  .pill-cancel {
    background: var(--card-2);
    color: var(--text);
  }

  .pill-cancel:hover:not(:disabled) {
    background: var(--card-hover);
  }

  .pill-submit {
    background: var(--primary);
    color: var(--on-primary);
  }

  .pill-submit:hover:not(:disabled) {
    background: var(--primary-container);
    color: var(--on-primary-container);
  }
</style>
