<script lang="ts">
  import { onMount } from 'svelte';
  import * as api from '../lib/ipc';
  import { store } from '../lib/store.svelte';
  import {
  formatBytes,
  formatUnixTime,
  daysUntil,
  slugifyId,
  quotaPercent,
  quotaBarWidth,
  formatQuotaPercent,
} from '../lib/format';
  import Icon from '../lib/Icon.svelte';
  import type { UpdateReport } from '../lib/ipc';

  let mode = $state<'url' | 'paste'>('url');
  /** The import form can be folded away once the subscriptions are set up. */
  let importOpen = $state(true);
  let urlName = $state('');
  let urlValue = $state('');
  let urlAgent = $state('');
  let showAdvanced = $state(false);
  let pasteName = $state('');
  let pasteContent = $state('');
  let submitting = $state(false);

  let overrideFor = $state<string | null>(null);
  let overrideText = $state('');
  let overrideLoading = $state(false);
  // Monotonic token: only the newest read may write `overrideText`, so a slow
  // response for a previously opened profile can never overwrite the current one.
  let overrideSeq = 0;
  let report = $state<UpdateReport | null>(null);

  onMount(() => {
    void store.refreshProfiles();
  });

  function describeReport(r: UpdateReport): string {
    const bits: string[] = [];
    if (r.error) bits.push(`失败：${r.error}`);
    else bits.push(`成功（版本 ${r.version ?? '—'}）`);
    return bits.join(' · ');
  }

  function afterReport(r: UpdateReport | null, label: string): void {
    if (!r) return;
    report = r;
    // Keep the dashboard's "最近一次应用结果" in sync with any apply triggered
    // here (import / refresh / switch / override save / reapply).
    store.lastReport = r;
    if (r.outcome.ok) store.notify('ok', `${label}成功`);
    else store.notify('err', `${label}失败：${r.error ?? '未知错误'}`);
    void store.refreshProfiles();
    void store.refreshStatus();
  }

  async function importUrl(): Promise<void> {
    const name = urlName.trim();
    const url = urlValue.trim();
    if (!url) {
      store.notify('err', '请输入订阅链接');
      return;
    }
    submitting = true;
    try {
      const id = slugifyId(name || 'sub');
      const display = name || id;
      await api.saveProfile(id, display, url, urlAgent.trim() || null);
      // Applying a profile restarts the kernel: serialise it against the other
      // kernel / proxy state changes (a TUN switch may be waiting for UAC).
      const r = await store.runExclusive('订阅导入', () => api.refreshProfile(id));
      if (!r) return;
      afterReport(r, '订阅导入');
      if (r.outcome.ok) {
        urlName = '';
        urlValue = '';
        urlAgent = '';
      }
    } catch (e) {
      store.notify('err', `订阅导入失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      submitting = false;
    }
  }

  async function importPaste(): Promise<void> {
    const content = pasteContent.trim();
    if (!content) {
      store.notify('err', '请粘贴订阅内容（Clash YAML / Base64 / 节点链接）');
      return;
    }
    submitting = true;
    try {
      const id = slugifyId(pasteName.trim() || 'paste');
      const r = await store.runExclusive('粘贴导入', () =>
        api.importPasted(id, pasteName.trim() || id, content),
      );
      if (!r) return;
      afterReport(r, '粘贴导入');
      if (r.outcome.ok) {
        pasteName = '';
        pasteContent = '';
      }
    } catch (e) {
      store.notify('err', `粘贴导入失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      submitting = false;
    }
  }

  async function activate(id: string): Promise<void> {
    const r = await store.runExclusive('切换订阅', () => api.switchProfile(id));
    if (r) afterReport(r, '切换订阅');
  }

  async function refresh(id: string): Promise<void> {
    const r = await store.runExclusive('刷新订阅', () => api.refreshProfile(id));
    if (r) afterReport(r, '刷新订阅');
  }

  async function remove(id: string, name: string): Promise<void> {
    if (!confirm(`删除订阅「${name}」？其版本历史也会被删除。`)) return;
    const ok = await store.runExclusiveVoid('删除订阅', () => api.removeProfile(id));
    if (ok) {
      store.notify('ok', `已删除 ${name}`);
      if (overrideFor === id) closeOverride();
      await store.refreshProfiles();
      await store.refreshStatus();
    }
  }

  function closeOverride(): void {
    overrideSeq += 1; // invalidate any in-flight read
    overrideFor = null;
    overrideLoading = false;
  }

  async function openOverride(id: string): Promise<void> {
    if (overrideFor === id) {
      closeOverride();
      return;
    }
    const seq = ++overrideSeq;
    overrideFor = id;
    overrideText = '';
    overrideLoading = true;
    try {
      const text = (await api.readOverride(id)) ?? '';
      if (seq !== overrideSeq || overrideFor !== id) return; // stale response
      overrideText = text;
    } catch (e) {
      if (seq !== overrideSeq || overrideFor !== id) return;
      store.notify('err', `读取覆写失败：${e instanceof Error ? e.message : String(e)}`);
      overrideText = '';
    } finally {
      if (seq === overrideSeq && overrideFor === id) overrideLoading = false;
    }
  }

  async function saveOverride(id: string): Promise<void> {
    // Never save while the editor is still loading (text would belong to another
    // profile or be empty → would silently delete the override).
    if (overrideLoading || overrideFor !== id) return;
    const r = await store.runExclusive('保存覆写', () =>
      api.saveOverride(id, overrideText.trim() ? overrideText : null),
    );
    if (r) afterReport(r, '保存覆写');
  }

  async function reapply(id: string): Promise<void> {
    const r = await store.runExclusive('重新应用', () => api.reapplyProfile(id));
    if (r) afterReport(r, '重新应用');
  }

  function quota(ui: { upload?: number | null; download?: number | null; total?: number | null; expire?: number | null } | null) {
    if (!ui) return null;
    const used = (ui.upload ?? 0) + (ui.download ?? 0);
    const total = ui.total ?? 0;
    // Shared quota maths: keep the fractional percent (0.11% -> `0.1%`) and
    // give any non-zero usage a visible bar sliver (≥ 2%) instead of 0 px.
    const pct = quotaPercent(used, total);
    const width = quotaBarWidth(used, total);
    const pctText = formatQuotaPercent(used, total);
    const days = daysUntil(ui.expire);
    return { used, total, pct, width, pctText, days };
  }
</script>

<div class="page">
  <header class="page-head">
    <h1>配置</h1>
    <span class="badge num">{store.profiles.length}</span>
  </header>

  <section class="panel import-panel">
    <div class="row wrap import-head">
      <button
        type="button"
        class="ghost sm import-toggle"
        aria-expanded={importOpen}
        aria-controls="import-form"
        onclick={() => (importOpen = !importOpen)}
      >
        <span class="chev" class:open={importOpen}><Icon name="chevron" size={13} /></span>
        <h2>导入订阅</h2>
      </button>
      <span class="spacer"></span>
      <div class="seg" role="group" aria-label="导入方式">
        <button type="button" class={mode === 'url' ? 'active' : ''} onclick={() => { mode = 'url'; importOpen = true; }}>
          <Icon name="link" size={13} />订阅链接
        </button>
        <button type="button" class={mode === 'paste' ? 'active' : ''} onclick={() => { mode = 'paste'; importOpen = true; }}>
          <Icon name="clipboard" size={13} />粘贴 YAML / Base64
        </button>
      </div>
    </div>

    {#if importOpen}
      <div id="import-form">
        {#if mode === 'url'}
          <div class="form-grid">
            <label class="field">
              <span>名称</span>
              <input placeholder="例如：我的机场" bind:value={urlName} />
            </label>
            <label class="field">
              <span>订阅链接</span>
              <input placeholder="https://…" bind:value={urlValue} />
            </label>
            {#if showAdvanced}
              <label class="field span2">
                <span>User-Agent（可选）</span>
                <input placeholder="默认 clash.meta/1.19.35 aether-clash/0.1" bind:value={urlAgent} />
              </label>
            {/if}
            <div class="span2 row form-actions">
              <button type="button" class="ghost sm adv" onclick={() => (showAdvanced = !showAdvanced)}>
                <span class="chev" class:open={showAdvanced}><Icon name="chevron" size={13} /></span>高级选项
              </button>
              <span class="spacer"></span>
              <button type="button" class="primary" onclick={importUrl} disabled={submitting}>
                <Icon name="download" size={14} />{submitting ? '拉取并校验中…' : '导入并生效'}
              </button>
            </div>
          </div>
        {:else}
          <div class="form-grid">
            <label class="field">
              <span>名称</span>
              <input placeholder="例如：手动粘贴" bind:value={pasteName} />
            </label>
            <label class="field span2">
              <span>内容（Clash YAML / Base64 节点列表 / 节点 URI）</span>
              <textarea rows="5" placeholder="粘贴订阅原文…" bind:value={pasteContent}></textarea>
            </label>
            <div class="span2 row form-actions">
              <span class="spacer"></span>
              <button type="button" class="primary" onclick={importPaste} disabled={submitting}>
                <Icon name="download" size={14} />{submitting ? '渲染并校验中…' : '导入并生效'}
              </button>
            </div>
          </div>
        {/if}
      </div>
    {/if}
  </section>

  {#if report}
    <section class="panel">
      <div class="row wrap">
        <h2>最近应用结果</h2>
        <span class="badge {report.outcome.ok ? 'ok' : 'bad'}">
          <Icon name={report.outcome.ok ? 'check' : 'x'} size={11} />{report.outcome.ok ? '成功' : '失败'}
        </span>
        <span class="muted small">{report.profile_id} · {describeReport(report)}</span>
        <span class="spacer"></span>
        {#each report.outcome.gates as g, i (i)}
          <span class="badge {g.ok ? 'ok' : 'bad'}" title={g.detail}>
            <Icon name={g.ok ? 'check' : 'x'} size={11} />{g.gate}
          </span>
        {/each}
      </div>
      {#if report.outcome.error}
        <p class="err small" style="margin:8px 0 0">{report.outcome.error}</p>
      {/if}
    </section>
  {/if}

  <section class="panel">
    <div class="panel-title">
      <h2><Icon name="layers" size={15} />我的订阅</h2>
      <span class="badge">{store.profiles.length}</span>
      <span class="spacer"></span>
      <button type="button" onclick={() => store.refreshProfiles()}>
        <Icon name="refresh" size={14} />刷新列表
      </button>
    </div>

    {#if !store.profiles.length}
      <p class="empty">还没有订阅。用上面的「订阅链接」或「粘贴」导入一个。</p>
    {:else}
      <div class="profiles">
        {#each store.profiles as p (p.meta.id)}
          {@const q = quota(p.meta.userinfo)}
          <article class="profile {p.meta.active ? 'active' : ''}">
            <div class="row wrap">
              <strong class="name">{p.meta.name}</strong>
              {#if p.meta.active}<span class="badge accent"><span class="dot ok"></span>当前</span>{/if}
              {#if p.last_good}
                <span class="badge mono" title="当前生效版本">{p.last_good}</span>
              {:else}
                <span class="badge warn">未应用</span>
              {/if}
              <span class="spacer"></span>
              <span class="muted small num" title={`已保存 ${p.versions.length} 个版本`}>{p.versions.length} 个版本</span>
            </div>
            {#if p.meta.url}
              <div class="muted mono url">{p.meta.url}</div>
            {/if}

            {#if q && q.total > 0}
              <div class="quota">
                <div class="row small">
                  <span class="muted num">{formatBytes(q.used)} / {formatBytes(q.total)} · {q.pctText} 已用</span>
                  <span class="spacer"></span>
                  {#if q.days !== null}
                    <span class="badge small {q.days <= 3 ? 'bad' : q.days <= 7 ? 'warn' : 'ok'}">
                      {q.days === 0 ? '已到期' : `剩余 ${q.days} 天`}
                    </span>
                  {/if}
                </div>
                <div class="bar"><div class="bar-fill" style={`width:${q.width}%`}></div></div>
              </div>
            {:else}
              <p class="muted small" style="margin:8px 0 0">无流量 / 到期信息</p>
            {/if}

            <div class="row small muted" style="margin-top:8px">
              <Icon name="refresh" size={12} />更新于 {formatUnixTime(p.meta.updated_at)}
            </div>
            {#if p.meta.last_error}
              <div class="err small" style="margin-top:6px">最近错误：{p.meta.last_error}</div>
            {/if}

            <div class="row wrap actions">
              {#if !p.meta.active}
                <button type="button" class="primary sm" onclick={() => activate(p.meta.id)} disabled={!!store.busy}>
                  <Icon name="check" size={13} />设为当前
                </button>
              {/if}
              <button type="button" class="sm" onclick={() => refresh(p.meta.id)} disabled={!!store.busy}>
                <Icon name="refresh" size={13} />刷新
              </button>
              <button type="button" class="sm" onclick={() => reapply(p.meta.id)} disabled={!!store.busy}>
                <Icon name="play" size={13} />重新应用
              </button>
              <button type="button" class="sm" onclick={() => openOverride(p.meta.id)}>
                <Icon name="settings" size={13} />覆写
              </button>
              <span class="spacer"></span>
              <button
                type="button"
                class="danger sm icon-only"
                title={`删除订阅 ${p.meta.name}`}
                aria-label={`删除订阅 ${p.meta.name}`}
                onclick={() => remove(p.meta.id, p.meta.name)}
                disabled={!!store.busy}
              >
                <Icon name="trash" size={13} />
              </button>
            </div>

            {#if overrideFor === p.meta.id}
              <div class="override">
                <p class="hint" style="margin-top:0">
                  override.yaml 会在渲染时深合并到订阅配置之上（映射递归合并、序列替换）。留空保存即删除覆写。
                </p>
                {#if overrideLoading}
                  <p class="muted small">读取中…</p>
                {:else}
                  <textarea rows="8" bind:value={overrideText} placeholder={'# 例：\nmode: rule\ndns:\n  enable: true\n'}></textarea>
                {/if}
                <div class="row" style="margin-top:8px">
                  <button
                    type="button"
                    class="primary sm"
                    onclick={() => saveOverride(p.meta.id)}
                    disabled={!!store.busy || overrideLoading}
                  >
                    <Icon name="check" size={13} />保存并应用
                  </button>
                  <button type="button" class="sm" onclick={closeOverride}>收起</button>
                </div>
              </div>
            {/if}
          </article>
        {/each}
      </div>
    {/if}
  </section>
</div>

<style>
  .import-panel {
    padding-top: 10px;
    padding-bottom: 12px;
  }

  .import-head {
    gap: 10px;
    min-height: 30px;
  }

  .import-toggle {
    gap: 4px;
    padding: 4px 8px 4px 2px;
    color: var(--text);
  }

  .import-toggle h2 {
    font-size: calc(13.5px * var(--ui-scale));
    color: var(--text-strong);
  }

  .import-toggle:hover:not(:disabled) {
    background: transparent;
    color: var(--text-strong);
  }

  .form-grid {
    display: grid;
    grid-template-columns: minmax(0, 0.85fr) minmax(0, 1.4fr);
    gap: 10px 12px;
    margin-top: 10px;
  }

  .form-actions {
    margin-top: 2px;
  }

  .span2 {
    grid-column: 1 / -1;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 5px;
    font-size: calc(11.5px * var(--ui-scale));
    color: var(--muted);
    min-width: 0;
  }

  .adv {
    padding-left: 4px;
    color: var(--muted);
  }

  .chev {
    display: inline-flex;
    transition: transform 0.16s ease;
  }

  .chev.open {
    transform: rotate(180deg);
  }

  .profiles {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(340px, 1fr));
    gap: 12px;
  }

  /* Subscription cards follow the theme border setting (no border / subtle /
     outlined / accent); hovering lifts the card instead of repainting the
     border, so the chosen style stays visible. Selection keeps its own ring. */
  .profile {
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius);
    padding: 13px 14px;
    background: var(--panel-2);
    display: flex;
    flex-direction: column;
    min-width: 0;
    transition: border-color 0.14s ease, box-shadow 0.14s ease;
  }

  .profile:hover {
    box-shadow: var(--shadow-sm);
  }

  .profile.active {
    border-color: var(--accent);
    box-shadow: var(--glow);
  }

  .name {
    font-size: calc(13.5px * var(--ui-scale));
    color: var(--text-strong);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 60%;
  }

  .url {
    font-size: calc(11px * var(--ui-scale));
    margin-top: 5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .quota {
    margin-top: 10px;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .bar {
    height: 6px;
    border-radius: 999px;
    background: var(--panel-solid);
    border: 1px solid var(--line);
    overflow: hidden;
  }

  .bar-fill {
    height: 100%;
    background: var(--accent-grad);
    border-radius: 999px;
  }

  .actions {
    margin-top: 12px;
    gap: 6px;
    padding-top: 10px;
    border-top: 1px dashed var(--line);
  }

  .override {
    margin-top: 10px;
    padding-top: 10px;
    border-top: 1px dashed var(--line);
  }

  .override textarea {
    width: 100%;
    margin-top: 4px;
  }

  @media (max-width: 900px) {
    .form-grid {
      grid-template-columns: 1fr;
    }
  }

  /* Very narrow windows: let the two import tabs stack without clipping. */
  @media (max-width: 620px) {
    .import-head .seg {
      width: 100%;
    }
  }
</style>
