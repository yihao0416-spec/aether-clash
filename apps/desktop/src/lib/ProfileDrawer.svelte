<script lang="ts">
  // The dashboard's 配置 drawer: quickly switch between subscriptions, refresh
  // the active one, or unfold a compact URL import — all without leaving the
  // dashboard. Full management (versions, overrides, paste import) stays on
  // the 配置 page, one click away.
  import { onMount } from 'svelte';
  import * as api from './ipc';
  import { partitionProfiles } from './ipc';
  import { store } from './store.svelte';
  import {
    formatBytes,
    formatAgo,
    daysUntil,
    slugifyId,
    quotaPercent,
    quotaBarWidth,
    formatQuotaPercent,
  } from './format';
  import Icon from './Icon.svelte';
  import Drawer from './Drawer.svelte';

  interface Props {
    onclose: () => void;
  }
  let { onclose }: Props = $props();

  let importOpen = $state(false);
  let discoveredOpen = $state(false);
  let urlName = $state('');
  let urlValue = $state('');
  let submitting = $state(false);
  let busyId = $state<string | null>(null);
  let refreshingActive = $state(false);

  let partitioned = $derived(partitionProfiles(store.profiles));
  let myProfiles = $derived(partitioned.mine);
  let discoveredProfiles = $derived(partitioned.discovered);
  let active = $derived(myProfiles.find((p) => p.meta.active) ?? myProfiles[0] ?? null);
  let activeQuota = $derived(quotaOf(active?.meta.userinfo ?? null));

  async function adoptOne(id: string, name: string): Promise<void> {
    if (busyId || !!store.busy) return;
    busyId = id;
    try {
      await api.adoptLocalProfile(id);
      store.notify('ok', `已将「${name}」同步到我的订阅`);
      await store.refreshProfiles();
    } catch (e) {
      store.notify('err', `同步失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      busyId = null;
    }
  }

  function quotaOf(
    ui: {
      upload?: number | null;
      download?: number | null;
      total?: number | null;
      expire?: number | null;
    } | null,
  ) {
    if (!ui) return null;
    const used = (ui.upload ?? 0) + (ui.download ?? 0);
    const total = ui.total ?? 0;
    // Same helpers as the 配置 page and dashboard: fractional percent + a
    // visible ≥ 2% sliver for any non-zero usage (1.13 GB / 1 TB -> 0.1%).
    const pct = quotaPercent(used, total);
    const width = quotaBarWidth(used, total);
    const pctText = formatQuotaPercent(used, total);
    const days = daysUntil(ui.expire);
    return { used, total, pct, width, pctText, days };
  }

  function reportResult(r: Awaited<ReturnType<typeof api.refreshProfile>>, okText: string, failText: string): void {
    store.lastReport = r;
    if (r.outcome.ok) store.notify('ok', okText);
    else store.notify('err', `${failText}：${r.error ?? '未知错误'}`);
  }

  /**
   * Local-file profiles have no subscription URL: re-read the linked file
   * (changed content becomes a pending version) and then apply it.
   */
  async function reloadProfile(id: string): Promise<Awaited<ReturnType<typeof api.refreshProfile>> | null> {
    const p = store.profiles.find((x) => x.meta.id === id);
    if (p?.local_source) {
      const sync = await api.syncLocalFile(id);
      if (sync.error) {
        store.notify('err', `读取本地文件失败：${sync.error}`);
        return null;
      }
      return await api.reapplyProfile(id);
    }
    return await api.refreshProfile(id);
  }

  async function refreshActive(): Promise<void> {
    if (!active || refreshingActive || !!store.busy) return;
    refreshingActive = true;
    try {
      const r = await store.runExclusive('刷新订阅', () => reloadProfile(active!.meta.id));
      if (r) {
        reportResult(r, '订阅已刷新', '刷新失败');
        await store.refreshProfiles();
        await store.refreshStatus();
      }
    } finally {
      refreshingActive = false;
    }
  }

  async function refreshOne(id: string): Promise<void> {
    if (busyId || !!store.busy) return;
    busyId = id;
    try {
      const r = await store.runExclusive('刷新订阅', () => reloadProfile(id));
      if (r) {
        reportResult(r, '订阅已刷新', '刷新失败');
        await store.refreshProfiles();
        await store.refreshStatus();
      }
    } finally {
      busyId = null;
    }
  }

  async function activate(id: string): Promise<void> {
    if (busyId || !!store.busy) return;
    busyId = id;
    try {
      const r = await store.runExclusive('切换订阅', () => api.switchProfile(id));
      if (r) {
        reportResult(r, '已切换并应用订阅', '切换失败');
        await store.refreshProfiles();
        await store.refreshStatus();
      }
    } finally {
      busyId = null;
    }
  }

  async function importUrl(): Promise<void> {
    const name = urlName.trim();
    const url = urlValue.trim();
    if (!url) {
      store.notify('err', '请输入订阅链接');
      return;
    }
    if (submitting) return;
    submitting = true;
    try {
      const id = slugifyId(name || 'sub');
      await api.saveProfile(id, name, url, null);
      // Applying a profile restarts the kernel: serialise it against the other
      // kernel / proxy state changes.
      const r = await store.runExclusive('订阅导入', () => api.refreshProfile(id));
      if (!r) return;
      reportResult(r, '订阅导入成功', '订阅导入失败');
      if (r.outcome.ok) {
        urlName = '';
        urlValue = '';
        importOpen = false;
      }
      await store.refreshProfiles();
      await store.refreshStatus();
    } catch (e) {
      store.notify('err', `订阅导入失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      submitting = false;
    }
  }

  onMount(() => {
    void store.refreshProfiles();
  });
</script>

<Drawer
  title="配置"
  subtitle={myProfiles.length
    ? `${myProfiles.length} 个订阅${discoveredProfiles.length ? ` · ${discoveredProfiles.length} 待同步` : ''}`
    : discoveredProfiles.length
      ? `${discoveredProfiles.length} 个本机配置待同步`
      : '订阅切换与快速导入'}
  {onclose}
>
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
        <span class="muted small">订阅链接方式</span>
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
      <div class="row">
        <span class="muted small">导入后会拉取、校验并立即生效</span>
        <span class="spacer"></span>
        {#if importOpen && myProfiles.length}
          <button type="button" class="ghost sm" onclick={() => (importOpen = false)}>取消</button>
        {/if}
        <button
          type="button"
          class="primary sm"
          disabled={submitting || !urlValue.trim()}
          onclick={() => void importUrl()}
        >
          <Icon name="download" size={13} />{submitting ? '导入并校验中…' : '导入并生效'}
        </button>
      </div>
    </section>
  {/if}

  {#if active}
    <section class="active-card">
      <div class="row">
        <span class="badge accent"><span class="dot ok"></span>当前订阅</span>
        <span class="spacer"></span>
        <span class="muted small">更新于 {formatAgo(active.meta.updated_at)}</span>
      </div>
      <strong class="active-name ellipsis" title={active.meta.name}>{active.meta.name}</strong>
      {#if activeQuota && activeQuota.total > 0}
        <div class="quota">
          <div class="row small muted num">
            <span>{formatBytes(activeQuota.used)} / {formatBytes(activeQuota.total)} · {activeQuota.pctText} 已用</span>
            <span class="spacer"></span>
            {#if activeQuota.days !== null}
              <span class={activeQuota.days <= 3 ? 'err' : ''}>
                {activeQuota.days === 0 ? '已到期' : `剩余 ${activeQuota.days} 天`}
              </span>
            {/if}
          </div>
          <div class="bar"><div class="bar-fill" style={`width:${activeQuota.width}%`}></div></div>
        </div>
      {:else}
        <span class="muted small">该订阅未提供流量 / 到期信息</span>
      {/if}
      {#if active.meta.last_error}
        <div class="err small">最近错误：{active.meta.last_error}</div>
      {/if}
    </section>
  {/if}

  <div class="list-head">
    <span class="muted small">{myProfiles.length > 1 ? '快速切换订阅' : '我的订阅'}</span>
    <span class="spacer"></span>
    <button type="button" class="ghost sm" onclick={() => store.go('profiles')}>
      管理全部配置<Icon name="arrow-right" size={12} />
    </button>
  </div>

  {#if !myProfiles.length}
    <div class="empty-card">
      <span class="empty-icon"><Icon name="layers" size={22} /></span>
      <strong>还没有已同步的订阅</strong>
      <span class="muted small">粘贴订阅链接导入，或从下方「本机 VPN 待同步」中选择同步。</span>
    </div>
  {:else}
    {#each myProfiles as p (p.meta.id)}
      {@const q = quotaOf(p.meta.userinfo)}
      {#if !p.meta.active || myProfiles.length > 1}
        <article class="p-card" class:active={p.meta.active}>
          <div class="p-top">
            <span class="p-name ellipsis" title={p.meta.name}>{p.meta.name}</span>
            {#if p.meta.active}
              <span class="badge accent">当前</span>
            {:else if p.local_source?.pending_version && p.last_good}
              <span class="badge soft-warn">有更新</span>
            {:else if p.local_source?.pending_version}
              <span class="badge">待启用</span>
            {/if}
            <span class="spacer"></span>
            <button
              type="button"
              class="round-btn sm"
              title="刷新此订阅"
              aria-label={`刷新 ${p.meta.name}`}
              disabled={!!store.busy || busyId === p.meta.id || refreshingActive}
              onclick={() => void refreshOne(p.meta.id)}
            >
              <Icon name="refresh" size={13} class={busyId === p.meta.id ? 'spin' : ''} />
            </button>
            {#if !p.meta.active}
              <button
                type="button"
                class="btn-activate sm"
                disabled={!!store.busy || busyId === p.meta.id}
                onclick={() => void activate(p.meta.id)}
              >
                <Icon name="check" size={12} />{busyId === p.meta.id ? '切换中…' : '设为当前'}
              </button>
            {/if}
          </div>
          <div class="p-meta muted small">
            <span>更新于 {formatAgo(p.meta.updated_at)}</span>
            <span>{p.versions.length} 个版本</span>
            {#if q && q.total > 0}
              <span class="num">{formatBytes(q.used)} / {formatBytes(q.total)}</span>
            {/if}
            {#if q?.days != null}
              <span class="num {q.days === 0 ? 'err' : ''}">{q.days === 0 ? '已到期' : `剩 ${q.days} 天`}</span>
            {/if}
          </div>
          {#if p.meta.last_error}
            <div class="err small">最近错误：{p.meta.last_error}</div>
          {/if}
        </article>
      {/if}
    {/each}
  {/if}

  {#if discoveredProfiles.length}
    <div class="disc-divider">
      <button
        type="button"
        class="ghost sm disc-toggle"
        aria-expanded={discoveredOpen}
        onclick={() => (discoveredOpen = !discoveredOpen)}
      >
        <span class="chev" class:open={discoveredOpen}><Icon name="chevron" size={12} /></span>
        <span>本机 VPN 待同步（{discoveredProfiles.length}）</span>
      </button>
    </div>
    {#if discoveredOpen}
      {#each discoveredProfiles as p (p.meta.id)}
        <article class="p-card discovered">
          <div class="p-top">
            <span class="p-name ellipsis" title={p.meta.name}>{p.meta.name}</span>
            <span class="badge soft-warn">待同步</span>
            <span class="spacer"></span>
            <button
              type="button"
              class="btn-activate sm"
              disabled={!!store.busy || busyId === p.meta.id}
              onclick={() => void adoptOne(p.meta.id, p.meta.name)}
            >
              同步
            </button>
            <button
              type="button"
              class="ghost sm"
              disabled={!!store.busy || busyId === p.meta.id}
              onclick={() => void activate(p.meta.id)}
            >
              启用
            </button>
          </div>
        </article>
      {/each}
    {/if}
  {/if}

  <p class="hint" style="margin:2px 0 0">
    切换或刷新订阅会重启内核；版本历史、覆写与粘贴导入请在「配置」页进行。
  </p>
</Drawer>

<style>
  .import-card,
  .active-card,
  .p-card {
    flex: none;
    background: var(--card-2);
    border: var(--border-width) solid var(--line);
    border-radius: var(--radius-card);
    padding: 10px 12px;
    min-width: 0;
  }

  .import-card {
    display: flex;
    flex-direction: column;
    gap: 8px;
    border-color: var(--primary-ring);
  }

  .card-label {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .active-card {
    display: flex;
    flex-direction: column;
    gap: 7px;
    background: var(--card-2);
    border-color: var(--primary-ring);
    box-shadow: var(--glow);
  }

  .active-name {
    font-size: calc(15px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    min-width: 0;
  }

  .quota {
    display: flex;
    flex-direction: column;
    gap: 5px;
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
    transition: width 0.25s ease;
  }

  .list-head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 2px 2px -2px;
    min-width: 0;
  }

  .empty-card {
    flex: none;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    text-align: center;
    padding: 30px 16px;
    background: var(--card-2);
    border-radius: var(--radius-card);
  }

  .empty-card strong {
    font-size: calc(13px * var(--ui-scale));
    color: var(--text-strong);
  }

  .empty-icon {
    width: 46px;
    height: 46px;
    border-radius: 50%;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--card);
    color: var(--muted);
    margin-bottom: 2px;
  }

  /* ---- subscription rows inside the drawer ---- */
  .p-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    transition: border-color 0.16s ease, background 0.16s ease;
  }

  .p-card:hover {
    border-color: var(--line-strong);
  }

  .p-card.active {
    border-color: var(--primary-ring);
  }

  .p-top {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .p-name {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    min-width: 0;
    flex: 0 1 auto;
  }

  .p-top .spacer {
    flex: 1;
  }

  .p-top .round-btn {
    width: 28px;
    height: 28px;
    background: var(--card);
  }

  .p-top .round-btn:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .p-top .badge {
    flex: none;
  }

  .p-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 10px;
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

  .disc-divider {
    flex: none;
    margin-top: 4px;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .disc-toggle {
    padding: 2px 4px;
    gap: 4px;
    color: var(--muted);
  }

  .chev {
    display: inline-flex;
    transition: transform 0.16s ease;
  }

  .chev.open {
    transform: rotate(180deg);
  }

  .p-card.discovered {
    border-style: dashed;
    background: transparent;
  }

  .err {
    color: var(--bad);
  }
</style>
