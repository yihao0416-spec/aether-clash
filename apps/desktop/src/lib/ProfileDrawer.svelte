<script lang="ts">
  // The dashboard's 配置 drawer supports two focused views:
  // - `switch`: minimalist, full-row clickable subscription switcher (inspired by p4)
  // - `info`: current airport / subscription details (quota, nodes, source, version)
  import { onMount } from 'svelte';
  import * as api from './ipc';
  import { partitionProfiles } from './ipc';
  import { store } from './store.svelte';
  import {
    isKernelTransitioning,
    isProfileServing,
    isProxyEngaged,
    kernelStatusText,
    pickDisplayProfile,
    profileDisplayVersion,
    hasActivePendingLocalUpdate,
  } from './profile-lifecycle';
  import {
    formatBytes,
    formatAgo,
    formatUnixTime,
    expireDate,
    quotaOf,
  } from './format';
  import Icon from './Icon.svelte';
  import Drawer from './Drawer.svelte';

  const SPECIAL_NODES = new Set(['DIRECT', 'REJECT', 'REJECT-DROP', 'PASS', 'COMPATIBLE']);

  interface Props {
    mode?: 'switch' | 'info';
    onclose: () => void;
  }
  let { mode = 'switch', onclose }: Props = $props();

  let view = $state<'switch' | 'info'>('switch');
  $effect(() => {
    view = mode;
  });

  let importOpen = $state(false);
  let discoveredOpen = $state(false);
  let urlName = $state('');
  let urlValue = $state('');
  let submitting = $state(false);
  let busyId = $state<string | null>(null);
  let refreshingActive = $state(false);
  let editOpen = $state(false);
  let editId = $state('');
  let editName = $state('');
  let editUrl = $state('');
  let editAgent = $state('');
  let editHadUrl = $state(false);
  let editHadAgent = $state(false);
  let editOrigUrl = $state('');
  let savingEdit = $state(false);
  let copiedField = $state<'url' | 'path' | null>(null);
  let copyTimer: ReturnType<typeof setTimeout> | null = null;

  let partitioned = $derived(partitionProfiles(store.profiles));
  let myProfiles = $derived(partitioned.mine);
  let discoveredProfiles = $derived(partitioned.discovered);
  let active = $derived(pickDisplayProfile(myProfiles));
  let editUrlChanged = $derived(editUrl.trim() !== editOrigUrl.trim());
  let canSaveAndRefresh = $derived(editUrlChanged && editUrl.trim().length > 0);
  $effect(() => {
    if (view !== 'info' || active?.meta.id !== editId) {
      editOpen = false;
    }
  });
  let activeServing = $derived(active ? isProfileServing(active, store.status) : false);
  let activeDisplayVer = $derived(active ? profileDisplayVersion(active) : null);
  let activeHasPendingUpdate = $derived(active ? hasActivePendingLocalUpdate(active, store.status) : false);
  let proxyEngaged = $derived(isProxyEngaged(store.status));
  let activeSubtitle = $derived(
    !active
      ? ''
      : activeServing
        ? proxyEngaged
          ? '当前机场信息 · 代理运行中'
          : '当前机场信息 · 内核运行中（直连）'
        : active.meta.active
          ? isKernelTransitioning(store.status)
            ? `当前选中的订阅 · ${kernelStatusText(store.status)}`
            : '当前选中的订阅 · 内核未运行'
          : '订阅预览 · 未启用',
  );
  let activeQuota = $derived(quotaOf(active?.meta.userinfo ?? null));
  let catalogStats = $derived.by(() => {
    let groups = 0;
    let nodes = 0;
    for (const [name, entry] of Object.entries(store.proxyCatalog)) {
      if (Array.isArray(entry.all) && entry.all.length > 0) {
        groups += 1;
      } else if (!SPECIAL_NODES.has(name.toUpperCase())) {
        nodes += 1;
      }
    }
    return { groups, nodes };
  });

  async function copyText(text: string, label: string, field: 'url' | 'path'): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
      copiedField = field;
      if (copyTimer) clearTimeout(copyTimer);
      copyTimer = setTimeout(() => {
        copiedField = null;
        copyTimer = null;
      }, 1500);
      store.notify('ok', `已复制${label}`);
    } catch (e) {
      store.notify('err', `复制失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }

  async function adoptOne(id: string, name: string): Promise<void> {
    if (busyId || !!store.busy) return;
    busyId = id;
    try {
      await store.profileActions.adoptById(id, name);
    } finally {
      busyId = null;
    }
  }

  async function refreshActive(): Promise<void> {
    if (!active || refreshingActive || !!store.busy) return;
    refreshingActive = true;
    const minSpin = new Promise((resolve) => setTimeout(resolve, 580));
    try {
      await Promise.all([store.profileActions.refreshProfileContent(active.meta.id), minSpin]);
    } finally {
      refreshingActive = false;
    }
  }

  async function activate(id: string): Promise<void> {
    if (busyId || !!store.busy || store.backendSwitching) return;
    busyId = id;
    try {
      await store.profileActions.switchProfileById(id);
    } finally {
      busyId = null;
    }
  }

  async function importUrl(): Promise<void> {
    if (submitting || !!store.busy) return;
    submitting = true;
    try {
      const ok = await store.profileActions.importUrlProfile({ name: urlName, url: urlValue });
      if (ok) {
        urlName = '';
        urlValue = '';
        importOpen = false;
      }
    } finally {
      submitting = false;
    }
  }

  function toggleEditActive(): void {
    if (editOpen) {
      editOpen = false;
      return;
    }
    if (!active) return;
    editId = active.meta.id;
    editName = active.meta.name;
    editUrl = active.meta.url ?? '';
    editAgent = active.meta.user_agent ?? '';
    editOrigUrl = active.meta.url ?? '';
    editHadUrl = active.meta.url !== null;
    editHadAgent = active.meta.user_agent !== null;
    editOpen = true;
  }

  async function saveEditActive(refreshAfter = false): Promise<void> {
    if (savingEdit || !!store.busy || !editId) return;
    savingEdit = true;
    try {
      const ok = await store.profileActions.editProfile({
        id: editId,
        name: editName,
        url: editHadUrl || editUrl.trim() ? editUrl.trim() : null,
        userAgent: editHadAgent || editAgent.trim() ? editAgent.trim() : null,
        refreshAfter,
      });
      if (ok) {
        editOpen = false;
      }
    } finally {
      savingEdit = false;
    }
  }

  onMount(() => {
    void store.refreshProfiles();
    return () => {
      if (copyTimer) clearTimeout(copyTimer);
    };
  });
</script>

{#if view === 'info'}
  <Drawer title={active?.meta.name ?? '机场信息'} subtitle={activeSubtitle} {onclose}>
    {#snippet actions()}
      <button
        type="button"
        class={editOpen ? 'on' : ''}
        title={editOpen ? '收起编辑' : '编辑名称与订阅链接'}
        aria-label="编辑订阅"
        aria-expanded={editOpen}
        disabled={!active || !!store.busy}
        onclick={toggleEditActive}
      >
        <Icon name={editOpen ? 'x' : 'edit'} size={15} />
      </button>
      <button
        type="button"
        title="切换订阅"
        aria-label="切换订阅"
        onclick={() => (view = 'switch')}
      >
        <Icon name="swap" size={15} />
      </button>
      <button
        type="button"
        title="刷新订阅"
        aria-label="刷新订阅"
        disabled={!active || refreshingActive || !!store.busy}
        onclick={() => void refreshActive()}
      >
        <Icon name="refresh" size={15} class={refreshingActive ? 'spin' : ''} />
      </button>
    {/snippet}

    {#if !active}
      <div class="empty-card">
        <span class="empty-icon"><Icon name="layers" size={22} /></span>
        <strong>当前还没有启用的订阅</strong>
        <span class="muted small">点击下方按钮导入订阅或从列表中选择配置。</span>
        <button type="button" class="pill-primary sm-pill" onclick={() => (view = 'switch')}>
          <Icon name="plus" size={13} />导入或选择配置
        </button>
      </div>
    {:else}
      {@const expDate = expireDate(active.meta.userinfo?.expire)}
      {@const uploadBytes = active.meta.userinfo?.upload ?? 0}
      {@const downloadBytes = active.meta.userinfo?.download ?? 0}
      {@const remainBytes = activeQuota && activeQuota.total > 0 ? Math.max(0, activeQuota.total - activeQuota.used) : 0}
      {#if editOpen}
        <form
          class="import-card edit-card"
          onsubmit={(e) => {
            e.preventDefault();
            void saveEditActive(canSaveAndRefresh);
          }}
        >
          <div class="row">
            <strong class="card-label">编辑订阅信息</strong>
            <span class="spacer"></span>
            <span class="muted small">名称 / 链接 / UA</span>
          </div>
          <label class="edit-field">
            <span class="edit-label">名称</span>
            <input
              placeholder="必填"
              aria-label="订阅名称"
              bind:value={editName}
            />
          </label>
          <label class="edit-field">
            <span class="edit-label">订阅链接</span>
            <input
              placeholder="可选，https://…"
              aria-label="订阅链接"
              bind:value={editUrl}
            />
          </label>
          <label class="edit-field">
            <span class="edit-label">User-Agent</span>
            <input
              placeholder="可选，默认 clash.meta"
              aria-label="User-Agent"
              bind:value={editAgent}
            />
          </label>
          {#if editUrlChanged}
            <span class="muted small edit-hint">
              {editUrl.trim()
                ? '修改链接后会清空旧流量数据；点击「保存并刷新」立即拉取新订阅。'
                : '清空链接后，将不再从远端自动刷新流量与配置。'}
            </span>
          {/if}
          <div class="import-btns">
            <button type="button" class="ghost sm" disabled={savingEdit} onclick={() => (editOpen = false)}>
              取消
            </button>
            {#if canSaveAndRefresh}
              <button
                type="button"
                class="ghost sm"
                disabled={savingEdit || !!store.busy || !editName.trim()}
                onclick={() => void saveEditActive(false)}
              >
                仅保存
              </button>
              <button
                type="submit"
                class="pill-primary sm-pill"
                disabled={savingEdit || !!store.busy || !editName.trim()}
              >
                {savingEdit ? '保存中…' : '保存并刷新'}
              </button>
            {:else}
              <button
                type="submit"
                class="pill-primary sm-pill"
                disabled={savingEdit || !!store.busy || !editName.trim()}
              >
                {savingEdit ? '保存中…' : '保存'}
              </button>
            {/if}
          </div>
        </form>
      {/if}
      <section class="info-hero">
        <div class="info-tags">
          {#if activeServing && proxyEngaged}
            <span class="badge soft-ok"><span class="dot ok"></span>代理运行中</span>
          {:else if activeServing}
            <span class="badge soft-warn"><span class="dot warn"></span>内核直连运行 · 未开代理</span>
          {:else if active.meta.active}
            <span class="badge soft-warn">当前配置 · {isKernelTransitioning(store.status) ? kernelStatusText(store.status) : '内核未运行'}</span>
          {:else}
            <span class="badge">未启用</span>
          {/if}
          <span class="badge">{active.meta.url ? '远程订阅' : active.local_source ? '本机同步' : '本地配置'}</span>
          {#if expDate}
            <span class="exp-pill num" class:expired={activeQuota?.days === 0}>{expDate}</span>
          {/if}
        </div>

        {#if activeQuota && activeQuota.total > 0}
          <div class="info-usage-row num">
            <div class="info-usage-main">
              <strong>{formatBytes(activeQuota.used)}</strong>
              <span class="muted">/ {formatBytes(activeQuota.total)}</span>
            </div>
            <span class="info-usage-pct" class:warn={activeQuota.pct >= 85 && activeQuota.pct < 95} class:err={activeQuota.pct >= 95}>
              {activeQuota.pctText} 已用
            </span>
          </div>
          <div class="bar">
            <div
              class="bar-fill"
              class:warn={activeQuota.pct >= 85 && activeQuota.pct < 95}
              class:bad={activeQuota.pct >= 95}
              style={`width:${activeQuota.width}%`}
            ></div>
          </div>
          <div class="info-metrics num">
            <div class="info-metric">
              <span class="faint small">已上传</span>
              <strong>{formatBytes(uploadBytes)}</strong>
            </div>
            <div class="info-metric">
              <span class="faint small">已下载</span>
              <strong>{formatBytes(downloadBytes)}</strong>
            </div>
            <div class="info-metric">
              <span class="faint small">剩余流量</span>
              <strong>{formatBytes(remainBytes)}</strong>
            </div>
          </div>
        {:else}
          <p class="muted small" style="margin:2px 0 0">该机场未返回流量配额信息。</p>
        {/if}
      </section>

      <div class="info-stats num">
        <div class="stat-tile">
          <span class="faint small">可用节点</span>
          <strong>{catalogStats.nodes > 0 ? catalogStats.nodes : '—'}</strong>
        </div>
        <div class="stat-tile">
          <span class="faint small">策略组</span>
          <strong>{catalogStats.groups > 0 ? catalogStats.groups : '—'}</strong>
        </div>
        <div class="stat-tile">
          <span class="faint small">有效期</span>
          <strong class={activeQuota?.days != null && activeQuota.days <= 3 ? 'err' : ''}>
            {activeQuota?.days != null
              ? activeQuota.days === 0
                ? '已到期'
                : `剩余 ${activeQuota.days} 天`
              : '长期 / 未知'}
          </strong>
        </div>
      </div>

      <section class="info-group">
        <div class="info-row">
          <span class="info-k">来源类型</span>
          <span class="info-v">{active.meta.url ? '远程订阅' : active.local_source ? '本机 VPN 同步' : '手动导入'}</span>
        </div>

        {#if active.meta.url}
          <div class="info-row">
            <span class="info-k">订阅链接</span>
            <div class="info-v-copy">
              <span class="mono ellipsis" title={active.meta.url}>{active.meta.url}</span>
              <button
                type="button"
                class="copy-btn"
                title="复制订阅链接"
                aria-label="复制订阅链接"
                onclick={() => void copyText(active!.meta.url!, '订阅链接', 'url')}
              >
                <Icon name={copiedField === 'url' ? 'check' : 'copy'} size={13} class={copiedField === 'url' ? 'pop-once' : ''} />
              </button>
            </div>
          </div>
        {/if}

        {#if active.local_source?.source_path}
          <div class="info-row">
            <span class="info-k">本地源文件</span>
            <div class="info-v-copy">
              <span class="mono ellipsis" title={active.local_source.source_path}>{active.local_source.source_path}</span>
              <button
                type="button"
                class="copy-btn"
                title="复制本地路径"
                aria-label="复制本地路径"
                onclick={() => void copyText(active!.local_source!.source_path, '本地路径', 'path')}
              >
                <Icon name={copiedField === 'path' ? 'check' : 'copy'} size={13} class={copiedField === 'path' ? 'pop-once' : ''} />
              </button>
            </div>
          </div>
        {/if}

        <div class="info-row">
          <span class="info-k">最近更新</span>
          <span class="info-v num">{formatUnixTime(active.meta.updated_at)}（{formatAgo(active.meta.updated_at)}）</span>
        </div>

        <div class="info-row">
          <span class="info-k">当前版本</span>
          <span class="info-v num">
            <span class="nowrap">{activeDisplayVer ?? '—'} · 共 {active.versions.length} 个版本</span>
            {#if activeHasPendingUpdate && active.local_source?.pending_version}
              <span class="badge soft-warn pending-pill">有更新 {active.local_source.pending_version}</span>
            {/if}
          </span>
        </div>

        {#if active.meta.user_agent}
          <div class="info-row">
            <span class="info-k">User-Agent</span>
            <span class="info-v mono ellipsis" title={active.meta.user_agent}>{active.meta.user_agent}</span>
          </div>
        {/if}
      </section>

      {#if active.meta.last_error}
        <div class="info-error">
          <Icon name="alert" size={15} />
          <span>{active.meta.last_error}</span>
        </div>
      {/if}

      <div class="info-actions">
        <button type="button" class="pill-tonal" onclick={() => (view = 'switch')}>
          <Icon name="swap" size={14} />切换配置
        </button>
        <button type="button" class="pill-tonal" onclick={() => store.go('profiles')}>
          <Icon name="settings" size={14} />管理与覆写
        </button>
        <button
          type="button"
          class="pill-primary"
          disabled={refreshingActive || !!store.busy}
          onclick={() => void refreshActive()}
        >
          <Icon name="refresh" size={14} class={refreshingActive ? 'spin' : ''} />刷新订阅
        </button>
      </div>
    {/if}
  </Drawer>
{:else}
  <Drawer title="配置" {onclose}>
    {#snippet actions()}
      <button
        type="button"
        title="刷新当前订阅"
        aria-label="刷新当前订阅"
        disabled={!active || refreshingActive || !!store.busy}
        onclick={() => void refreshActive()}
      >
        <Icon name="refresh" size={15} class={refreshingActive ? 'spin' : ''} />
      </button>
      <button
        type="button"
        class={importOpen ? 'on' : ''}
        title={importOpen ? '收起快速导入' : '快速导入订阅'}
        aria-label="快速导入订阅"
        aria-expanded={importOpen}
        onclick={() => (importOpen = !importOpen)}
      >
        <Icon name={importOpen ? 'x' : 'plus'} size={15} />
      </button>
    {/snippet}

    {#if importOpen || !myProfiles.length}
      <section class="import-card">
        <div class="row">
          <strong class="card-label">快速导入订阅</strong>
          <span class="spacer"></span>
          <span class="muted small">订阅链接</span>
        </div>
        <input
          placeholder="名称（可选），例如：我的机场"
          aria-label="订阅名称"
          bind:value={urlName}
        />
        <input
          placeholder="https://… 订阅链接"
          aria-label="订阅链接"
          bind:value={urlValue}
          onkeydown={(e) => {
            if (e.key === 'Enter') void importUrl();
          }}
        />
        <div class="import-foot">
          <span class="muted small">拉取校验后应用（直连模式需开启系统代理）</span>
          <div class="import-btns">
            {#if importOpen && myProfiles.length}
              <button type="button" class="ghost sm" onclick={() => (importOpen = false)}>取消</button>
            {/if}
            <button
              type="button"
              class="pill-primary sm-pill"
              disabled={submitting || !!store.busy || !urlValue.trim()}
              onclick={() => void importUrl()}
            >
              <Icon name="download" size={13} />{submitting ? '导入中…' : '导入并应用'}
            </button>
          </div>
        </div>
      </section>
    {/if}

    {#if !myProfiles.length}
      <div class="empty-card">
        <span class="empty-icon"><Icon name="layers" size={22} /></span>
        <strong>还没有已同步的订阅</strong>
        <span class="muted small">粘贴订阅链接导入，或从下方「本机 VPN 发现」中选择同步。</span>
      </div>
    {:else}
      <div class="sw-list">
        {#each myProfiles as p, idx (p.meta.id)}
          {@const q = quotaOf(p.meta.userinfo)}
          {@const expDate = expireDate(p.meta.userinfo?.expire)}
          <button
            type="button"
            class="sw-item"
            class:active={p.meta.active}
            class:switching={busyId === p.meta.id}
            style={`--i:${idx}`}
            aria-current={p.meta.active ? 'true' : undefined}
            disabled={!!store.busy || busyId !== null}
            onclick={() => void activate(p.meta.id)}
          >
            <div class="sw-main">
              <div class="sw-title-row">
                <span class="sw-name ellipsis" title={p.meta.name}>{p.meta.name}</span>
                {#if expDate}
                  <span class="exp-pill num" class:expired={q?.days === 0}>{expDate}</span>
                {/if}
              </div>
              <span class="sw-sub num">
                {#if q && q.total > 0}
                  {formatBytes(q.used)} / {formatBytes(q.total)}
                {:else}
                  {p.meta.url ? '远程订阅' : '本地配置'}
                {/if}
              </span>
              {#if p.meta.last_error}
                <span class="sw-err ellipsis" title={p.meta.last_error}>{p.meta.last_error}</span>
              {/if}
            </div>

            <div class="sw-right">
              <span class="sw-ago num">{formatAgo(p.meta.updated_at)}</span>
              {#if busyId === p.meta.id}
                <span class="sw-check spinning" aria-hidden="true">
                  <Icon name="refresh" size={13} class="spin" />
                </span>
              {:else if isProfileServing(p, store.status)}
                <span class="sw-check" aria-hidden="true">
                  <Icon name="check" size={13} stroke={2.4} class="pop-once" />
                </span>
              {:else if p.meta.active}
                <span class="sw-check idle" title="当前选中的配置（内核未运行）" aria-hidden="true">
                  <Icon name="check" size={13} stroke={2.4} />
                </span>
              {/if}
            </div>
          </button>
        {/each}
      </div>
    {/if}

    {#if discoveredProfiles.length}
      <div class="disc-section">
        <button
          type="button"
          class="ghost sm disc-toggle"
          aria-expanded={discoveredOpen}
          onclick={() => (discoveredOpen = !discoveredOpen)}
        >
          <span class="chev" class:open={discoveredOpen}><Icon name="chevron" size={12} /></span>
          <span>本机 VPN 发现（{discoveredProfiles.length}）</span>
        </button>
        {#if discoveredOpen}
          <div class="disc-list">
            {#each discoveredProfiles as p (p.meta.id)}
              <div class="disc-item">
                <div class="sw-main">
                  <span class="sw-name ellipsis" title={p.meta.name}>{p.meta.name}</span>
                  <span class="sw-sub">本机发现</span>
                </div>
                <button
                  type="button"
                  class="pill-tonal sm-pill"
                  disabled={!!store.busy || busyId !== null}
                  onclick={() => void adoptOne(p.meta.id, p.meta.name)}
                >
                  同步
                </button>
              </div>
            {/each}
          </div>
        {/if}
      </div>
    {/if}

    <button type="button" class="drawer-foot-link" onclick={() => store.go('profiles')}>
      管理全部配置、版本与覆写<Icon name="arrow-right" size={13} />
    </button>
  </Drawer>
{/if}

<style>
  /* ---- minimalist p4-inspired switcher ---- */
  .sw-list {
    display: flex;
    flex-direction: column;
    gap: 9px;
  }

  .sw-item {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 13px 15px;
    border-radius: 16px;
    background: var(--card-2);
    border: 1px solid transparent;
    color: var(--text);
    text-align: left;
    white-space: normal;
    animation: card-enter 0.24s var(--ease-spring) backwards;
    animation-delay: calc(var(--i, 0) * 28ms);
    transition:
      background 0.16s var(--ease-spring),
      border-color 0.16s var(--ease-spring),
      transform 0.16s var(--ease-spring);
  }

  .sw-item:hover:not(:disabled) {
    background: var(--card-hover);
    transform: translateY(-1px);
  }

  .sw-item:active:not(:disabled) {
    transform: scale(0.985);
  }

  .sw-item.active {
    background: color-mix(in srgb, var(--primary-soft) 50%, var(--card-2));
    border-color: var(--primary-ring);
  }

  .sw-item.active:hover:not(:disabled) {
    background: color-mix(in srgb, var(--primary-soft) 65%, var(--card-2));
  }

  .sw-item:disabled {
    opacity: 0.72;
  }

  .sw-item.active:disabled {
    opacity: 1;
  }

  .sw-main {
    min-width: 0;
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .sw-title-row {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .sw-name {
    font-size: calc(14px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    min-width: 0;
  }

  .sw-sub {
    font-size: calc(11.5px * var(--ui-scale));
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .sw-err {
    font-size: calc(11px * var(--ui-scale));
    color: var(--bad);
  }

  .sw-right {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .sw-ago {
    font-size: calc(11.5px * var(--ui-scale));
    color: var(--faint);
    white-space: nowrap;
  }

  .sw-check {
    width: 24px;
    height: 24px;
    border-radius: 999px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--primary);
    color: var(--on-primary);
    flex: none;
  }

  .sw-check.spinning {
    background: var(--primary-soft);
    color: var(--primary);
  }

  .sw-check.idle {
    background: var(--primary-soft);
    color: var(--primary);
  }

  .exp-pill {
    flex: none;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    line-height: 1.25;
    background: var(--primary-soft);
    color: var(--primary);
    white-space: nowrap;
  }

  .exp-pill.expired {
    background: var(--bad-soft);
    color: var(--bad);
  }

  /* ---- quick import card ---- */
  .import-card {
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 13px 14px;
    border-radius: 18px;
    background: var(--card-2);
    border: 1px solid var(--primary-ring);
  }

  .card-label {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  .import-foot {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .import-btns {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
  }

  .import-btns > button {
    flex: none;
    white-space: nowrap;
  }

  .edit-card {
    gap: 9px;
  }

  .edit-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .edit-label {
    font-size: calc(11.5px * var(--ui-scale));
    font-weight: 500;
    color: var(--muted);
  }

  .edit-hint {
    line-height: 1.45;
  }

  /* ---- discovered local configs ---- */
  .disc-section {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-top: 6px;
    border-top: 1px dashed var(--line-strong);
  }

  .disc-toggle {
    align-self: flex-start;
    padding: 4px 8px;
    gap: 5px;
    font-size: calc(11.5px * var(--ui-scale));
  }

  .disc-toggle:active:not(:disabled) {
    transform: none;
    opacity: 0.78;
  }

  .chev {
    display: inline-flex;
    transition: transform 0.16s var(--ease-spring);
  }

  .chev.open {
    transform: rotate(180deg);
  }

  .disc-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .disc-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 11px 14px;
    border-radius: 16px;
    background: var(--card-2);
    border: 1px dashed var(--line-strong);
  }

  .drawer-foot-link {
    align-self: center;
    margin-top: 4px;
    padding: 7px 14px;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--muted);
    font-size: calc(12px * var(--ui-scale));
    font-weight: 550;
  }

  .drawer-foot-link:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .drawer-foot-link:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
    color: var(--text-strong);
  }

  /* ---- current airport info view ---- */
  .info-hero,
  .info-stats,
  .info-group {
    animation: card-enter 0.26s var(--ease-spring) backwards;
  }

  .info-stats {
    animation-delay: 45ms;
  }

  .info-group {
    animation-delay: 90ms;
  }

  .info-hero {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 15px;
    border-radius: 18px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .info-tags {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }

  .info-usage-row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 10px;
  }

  .info-usage-main {
    display: flex;
    align-items: baseline;
    gap: 5px;
    min-width: 0;
  }

  .info-usage-main > * {
    white-space: nowrap;
  }

  .info-usage-main strong {
    font-size: calc(18px * var(--ui-scale));
    font-weight: 700;
    color: var(--text-strong);
  }

  .info-usage-main span {
    font-size: calc(12.5px * var(--ui-scale));
  }

  .info-usage-pct {
    font-size: calc(12px * var(--ui-scale));
    font-weight: 650;
    color: var(--primary);
    white-space: nowrap;
  }

  .info-usage-pct.warn {
    color: var(--warn);
  }

  .bar {
    height: 6px;
    border-radius: 999px;
    background: var(--card);
    overflow: hidden;
  }

  .bar-fill {
    height: 100%;
    border-radius: 999px;
    background: var(--primary);
    transition: width 0.25s var(--ease-spring);
  }

  .bar-fill.warn {
    background: var(--warn);
  }

  .bar-fill.bad {
    background: var(--bad);
  }

  .info-metrics {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
    padding-top: 4px;
  }

  .info-metric {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    padding: 8px 10px;
    border-radius: 12px;
    background: var(--card);
  }

  .info-metric strong {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .info-stats {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 9px;
  }

  .stat-tile {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
    padding: 10px 10px;
    border-radius: 16px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .stat-tile strong {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .info-group {
    border-radius: 18px;
    background: var(--card-2);
    border: 1px solid var(--line);
    overflow: hidden;
  }

  .info-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 11px 14px;
    min-width: 0;
  }

  .info-row + .info-row {
    border-top: 1px solid var(--line);
  }

  .info-k {
    flex: none;
    font-size: calc(12px * var(--ui-scale));
    color: var(--muted);
  }

  .info-v {
    min-width: 0;
    text-align: right;
    font-size: calc(12px * var(--ui-scale));
    color: var(--text);
    display: inline-flex;
    align-items: center;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 6px;
  }

  .info-v.ellipsis {
    display: block;
  }

  .nowrap {
    white-space: nowrap;
  }

  .info-v-copy {
    min-width: 0;
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    font-size: calc(11.5px * var(--ui-scale));
    color: var(--text);
  }

  .copy-btn {
    width: 26px;
    height: 26px;
    padding: 0;
    border: none;
    border-radius: 8px;
    background: var(--card);
    color: var(--muted);
    flex: none;
  }

  .copy-btn:hover:not(:disabled) {
    background: var(--primary-soft);
    color: var(--primary);
  }

  .pending-pill {
    font-size: calc(10px * var(--ui-scale));
    padding: 1px 6px;
  }

  .info-error {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 11px 13px;
    border-radius: 14px;
    background: var(--bad-soft);
    color: var(--bad);
    font-size: calc(12px * var(--ui-scale));
    line-height: 1.45;
    word-break: break-word;
  }

  .info-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding-top: 2px;
  }

  .info-actions > button {
    flex: 1 1 auto;
  }

  /* ---- shared pill buttons & empty state ---- */
  .pill-primary,
  .pill-tonal {
    height: 36px;
    padding: 0 14px;
    border: none;
    border-radius: 999px;
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
  }

  .sm-pill {
    height: 30px;
    padding: 0 12px;
    font-size: calc(11.5px * var(--ui-scale));
  }

  .pill-primary {
    background: var(--primary);
    color: var(--on-primary);
  }

  .pill-primary:hover:not(:disabled) {
    background: var(--primary-container);
    color: var(--on-primary-container);
  }

  .pill-tonal {
    background: var(--card-2);
    color: var(--text);
  }

  .pill-tonal:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text-strong);
  }

  .empty-card {
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    gap: 8px;
    padding: 28px 18px;
    border-radius: 18px;
    background: var(--card-2);
    border: 1px dashed var(--line-strong);
  }

  .empty-icon {
    width: 44px;
    height: 44px;
    border-radius: 14px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--primary-soft);
    color: var(--primary);
  }

  .empty-card strong {
    font-size: calc(13.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }
</style>
