<script lang="ts">
  import { onMount } from 'svelte';
  import * as api from '../lib/ipc';
  import { store } from '../lib/store.svelte';
  import {
    theme,
    THEME_PRESETS,
    type BorderStyle,
    type CardRadius,
    type Density,
    type FontSize,
    type Motion,
    type ThemeMode,
  } from '../lib/theme.svelte';
  import Icon from '../lib/Icon.svelte';
  import BrandMark from '../lib/BrandMark.svelte';
  import type { CloseAction, FloatingStyle, TunStatus } from '../lib/ipc';

  const FLOATING_STYLES: { id: FloatingStyle; label: string; hint: string }[] = [
    { id: 'orb', label: '水晶球', hint: '正圆液态水波（默认）' },
    { id: 'cat', label: '猫耳胶囊', hint: '双速宽屏 · 脉动光效' },
  ];

  const CLOSE_ACTIONS: { id: CloseAction; label: string; hint: string }[] = [
    { id: 'ask', label: '每次询问', hint: '点击关闭时弹出选择框' },
    { id: 'tray', label: '最小化到托盘', hint: '关闭窗口后继续在后台运行' },
    { id: 'exit', label: '直接退出', hint: '还原系统代理并停止内核后退出' },
  ];

  const THEME_MODES: { id: ThemeMode; label: string }[] = [
    { id: 'auto', label: '跟随系统' },
    { id: 'light', label: '浅色' },
    { id: 'dark', label: '深色' },
  ];
  const BORDERS: { id: BorderStyle; label: string }[] = [
    { id: 'none', label: '无边框' },
    { id: 'subtle', label: '微边框' },
    { id: 'outlined', label: '描边' },
    { id: 'accent', label: '主题色' },
  ];
  const RADII: { id: CardRadius; label: string }[] = [
    { id: 'sharp', label: '利落' },
    { id: 'standard', label: '标准' },
    { id: 'rounded', label: '圆润' },
  ];
  const DENSITIES: { id: Density; label: string }[] = [
    { id: 'compact', label: '紧凑' },
    { id: 'standard', label: '标准' },
    { id: 'relaxed', label: '舒展' },
  ];
  const FONT_SIZES: { id: FontSize; label: string }[] = [
    { id: 'small', label: '小' },
    { id: 'standard', label: '标准' },
    { id: 'large', label: '大' },
  ];
  const MOTIONS: { id: Motion; label: string }[] = [
    { id: 'standard', label: '标准' },
    { id: 'reduced', label: '减弱' },
  ];

  let autostart = $state(false);
  let tun = $state<TunStatus | null>(null);
  let tunInstalled = $state(false);
  let diag = $state<string | null>(null);
  let diagStats = $state<Record<string, number> | null>(null);
  let copied = $state(false);
  let resettingProxy = $state(false);

  // Kernel management (backed by shared store so background auto-checks stay in sync)
  let kernelInfo = $derived(store.kernelInfo);
  let updateInfo = $derived(store.kernelUpdate);
  let checkingUpdate = $derived(store.kernelChecking);
  let updating = $derived(store.kernelUpdating);
  let updateError = $derived(store.kernelUpdateError);

  let isWindows = $derived((store.info?.platform ?? 'unknown') === 'windows');
  let prefs = $derived(store.prefs);
  let floatingStyle = $derived<FloatingStyle>(prefs?.floating_style ?? 'orb');
  let kernelRunning = $derived(store.kernelIsRunning());

  async function loadAutostart(): Promise<void> {
    try {
      autostart = await api.autostartGet();
    } catch {
      autostart = false;
    }
  }

  async function loadTun(): Promise<void> {
    const [statusRes, installedRes] = await Promise.allSettled([
      api.tunStatus(),
      api.tunServiceInstalled(),
    ]);
    tun = statusRes.status === 'fulfilled' ? statusRes.value : null;
    tunInstalled = installedRes.status === 'fulfilled' ? installedRes.value : false;
  }

  async function checkKernelUpdate(): Promise<void> {
    await store.checkKernelUpdates();
  }

  async function applyKernelUpdate(): Promise<void> {
    await store.applyKernelUpdate();
  }

  async function toggleAutostart(ev: Event): Promise<void> {
    const next = (ev.currentTarget as HTMLInputElement).checked;
    autostart = next;
    const ok = await store.runVoid(next ? '开启开机自启' : '关闭开机自启', () => api.autostartSet(next));
    if (ok) {
      store.notify('ok', next ? '已开启开机自启' : '已关闭开机自启');
    } else {
      autostart = !next;
    }
  }

  async function toggleAutoStartKernel(ev: Event): Promise<void> {
    const input = ev.currentTarget as HTMLInputElement;
    const next = input.checked;
    const ok = await store.setPrefs({ autoStartKernel: next });
    if (!ok) {
      input.checked = !next;
    }
  }

  async function toggleAutoCheckUpdates(ev: Event): Promise<void> {
    const next = (ev.currentTarget as HTMLInputElement).checked;
    const ok = await store.setPrefs({ autoCheckUpdates: next });
    if (!ok) {
      (ev.currentTarget as HTMLInputElement).checked = !next;
      return;
    }
    if (next) store.startAutoUpdateLoop();
    else store.stopAutoUpdateLoop();
  }

  async function toggleAutoCheckKernelUpdates(ev: Event): Promise<void> {
    const next = (ev.currentTarget as HTMLInputElement).checked;
    const ok = await store.setPrefs({ autoCheckKernelUpdates: next });
    if (!ok) {
      (ev.currentTarget as HTMLInputElement).checked = !next;
      return;
    }
    if (next) store.startAutoKernelUpdateLoop();
    else store.stopAutoKernelUpdateLoop();
  }

  /** What the ✕ / Alt+F4 do: ask every time, go to the tray, or quit. */
  async function setCloseAction(action: CloseAction): Promise<void> {
    if (prefs?.close_action === action) return;
    await store.setPrefs({ closeAction: action });
  }

  /** Show / hide the desktop floating ball (persisted by the backend). */
  async function toggleFloating(ev: Event): Promise<void> {
    const input = ev.currentTarget as HTMLInputElement;
    const next = input.checked;
    const ok = await store.run('切换桌面悬浮球', () => api.floatingToggle(next));
    if (ok === null || ok !== next) {
      // Refused or failed: mirror the backend's answer instead of the click.
      input.checked = ok ?? !next;
    }
    await store.refreshPrefs();
  }

  /** Switch collapsed floating widget style (`orb` | `cat`). */
  async function setFloatingStyle(style: FloatingStyle): Promise<void> {
    if (floatingStyle === style) return;
    await store.setFloatingStyle(style);
  }

  async function uninstallService(): Promise<void> {
    const confirmed = await store.confirm({
      title: '卸载内置 TUN 服务',
      message: '确定卸载内置 TUN 后台服务吗？',
      detail: '卸载时会请求管理员权限，并自动关闭虚拟网卡、切换回直连模式。后续再次开启虚拟网卡时可重新安装。',
      confirmText: '确认卸载',
      cancelText: '取消',
      tone: 'warn',
      icon: 'shield',
    });
    if (!confirmed) return;
    // Removing the helper tears the TUN kernel down and rebuilds the session:
    // it is a kernel / proxy state change, so it goes through the exclusive
    // gate (no second operation while one is waiting for an administrator
    // prompt, and none while the backend is switching the mode on its own).
    const msg = await store.runExclusive('卸载内置 TUN 后台服务', () => api.uninstallTunService());
    if (msg === null) return; // refused or failed — the store already notified
    store.notify('ok', msg || '内置 TUN 后台服务已卸载');
    // The backend converged the mode to 直连 and restarted the normal kernel.
    await store.refreshStatus();
    await loadTun();
  }

  async function resetProxy(): Promise<void> {
    resettingProxy = true;
    setTimeout(() => (resettingProxy = false), 580);
    const res = await store.run('复位系统代理', () => api.resetProxy(false));
    if (res !== null) store.notify('ok', res);
    await store.refreshStatus();
  }

  async function exportDiagnostic(): Promise<void> {
    diag = null;
    diagStats = null;
    copied = false;
    const res = await store.run('导出脱敏诊断包', () => api.exportDiagnostic());
    if (res === null) return;
    try {
      const env = JSON.parse(res) as { sanitized: unknown; stats: Record<string, number> };
      diag = JSON.stringify(env.sanitized, null, 2);
      diagStats = env.stats;
      store.notify('ok', '诊断包已生成并通过字段级自检');
    } catch {
      diag = res;
    }
  }

  async function copyDiag(): Promise<void> {
    if (!diag) return;
    try {
      await navigator.clipboard.writeText(diag);
      copied = true;
      store.notify('ok', '诊断包已复制到剪贴板');
    } catch {
      store.notify('err', '复制失败，请手动选择文本复制');
    }
  }

  function statPills(stats: Record<string, number> | null): { label: string; value: number }[] {
    if (!stats) return [];
    const labels: Record<string, string> = {
      credential_fields: '凭据脱敏',
      host_fields: '主机脱敏',
      subscription_fields: '订阅 URL 脱敏',
      url_redactions: 'URL 脱敏',
      log_lines_redacted: '日志整行替换',
      log_fields_redacted: '日志字段脱敏',
      dropped_fields: '丢弃未知字段',
      already_placeholders: '已是占位符',
    };
    return Object.entries(stats)
      .filter(([, v]) => v > 0)
      .map(([k, v]) => ({ label: labels[k] ?? k, value: v }));
  }

  function sizeText(bytes: number | null): string {
    if (!bytes) return '';
    if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  // ---- collapsible category cards (accordion, persisted) -----------------
  // All five categories start collapsed by default and remember the user's
  // expand/collapse state across tab switches and restarts.
  type SectionId = 'appearance' | 'kernel' | 'startup' | 'diagnostics' | 'about';
  const SECTIONS_KEY = 'aether-clash-settings-sections';
  const DEFAULT_SECTIONS: Record<SectionId, boolean> = {
    appearance: false,
    kernel: false,
    startup: false,
    diagnostics: false,
    about: false,
  };

  function loadOpenSections(): Record<SectionId, boolean> {
    try {
      const raw = localStorage.getItem(SECTIONS_KEY);
      if (!raw) return { ...DEFAULT_SECTIONS };
      const parsed = JSON.parse(raw) as Partial<Record<SectionId, unknown>>;
      return {
        appearance: parsed.appearance === true,
        kernel: parsed.kernel === true,
        startup: parsed.startup === true,
        diagnostics: parsed.diagnostics === true,
        about: parsed.about === true,
      };
    } catch {
      return { ...DEFAULT_SECTIONS };
    }
  }

  function saveOpenSections(next: Record<SectionId, boolean>): void {
    try {
      localStorage.setItem(SECTIONS_KEY, JSON.stringify(next));
    } catch {
      /* storage unavailable */
    }
  }

  let openSections = $state<Record<SectionId, boolean>>(loadOpenSections());
  let openCount = $derived(
    (Object.values(openSections) as boolean[]).filter(Boolean).length,
  );
  let allOpen = $derived(openCount === 5);

  function toggleSection(id: SectionId): void {
    const next = { ...openSections, [id]: !openSections[id] };
    openSections = next;
    saveOpenSections(next);
  }

  function toggleAll(): void {
    const expand = !allOpen;
    const next: Record<SectionId, boolean> = {
      appearance: expand,
      kernel: expand,
      startup: expand,
      diagnostics: expand,
      about: expand,
    };
    openSections = next;
    saveOpenSections(next);
  }

  // One-line summaries shown while a category is folded.
  let themeName = $derived(THEME_PRESETS.find((p) => p.seed === theme.seed)?.name ?? '自定义');
  let modeLabelText = $derived(
    theme.mode === 'auto'
      ? `跟随系统（${theme.resolved === 'dark' ? '深色' : '浅色'}）`
      : theme.mode === 'dark'
        ? '深色'
        : '浅色',
  );
  let appearanceSummary = $derived(
    [
      modeLabelText,
      themeName,
      BORDERS.find((b) => b.id === theme.borderStyle)?.label ?? theme.borderStyle,
    ].join(' · '),
  );
  let kernelSummary = $derived.by(() => {
    const base = kernelInfo?.current_version ? `mihomo ${kernelInfo.current_version}` : '未检测到内核';
    if (updating) return `${base} · 正在更新内核…`;
    if (updateInfo?.has_update) return `${base} · 发现新版本 ${updateInfo.latest_version}`;
    return base;
  });
  let startupSummary = $derived(
    [
      (prefs?.auto_start_kernel ?? true) ? '自启内核' : '手动连接',
      CLOSE_ACTIONS.find((a) => a.id === (prefs?.close_action ?? 'ask'))?.label ?? '每次询问',
      prefs?.floating_enabled
        ? floatingStyle === 'cat'
          ? '悬浮球开（猫耳）'
          : '悬浮球开'
        : '悬浮球关',
    ].join(' · '),
  );
  let diagSummary = $derived(
    tun?.running
      ? '脱敏诊断包 · TUN 服务运行中'
      : tunInstalled
        ? '脱敏诊断包 · TUN 服务已安装'
        : '脱敏诊断包 · 字段级自检',
  );
  let appUpd = $derived(store.appUpdate);
  let aboutSummary = $derived(
    appUpd && store.hasAppUpdate()
      ? `v${store.info?.version ?? '—'} · 发现新版本 v${appUpd.latestVersion}`
      : `v${store.info?.version ?? '—'} · GPL-3.0`,
  );

  onMount(() => {
    void loadAutostart();
    void loadTun();
    void store.loadKernelVersionInfo();
  });
</script>

<div class="page">
  <header class="page-head">
    <h1>设置</h1>
    <span class="spacer"></span>
    <span class="muted small num">{openCount} / 5 已展开</span>
    <button type="button" class="sm" onclick={toggleAll} aria-label={allOpen ? '全部收起设置分类' : '全部展开设置分类'}>
      <Icon name={allOpen ? 'minus' : 'plus'} size={13} />{allOpen ? '全部收起' : '全部展开'}
    </button>
  </header>

  <!-- 1 · Appearance: folded by default, one-line summary when closed -->
  <section class="panel acc" class:open={openSections.appearance}>
    <button
      type="button"
      class="acc-head"
      aria-expanded={openSections.appearance}
      aria-controls="acc-appearance"
      onclick={() => toggleSection('appearance')}
    >
      <span class="acc-icon"><Icon name="palette" size={15} /></span>
      <h2>外观与主题</h2>
      <span class="acc-summary ellipsis">{appearanceSummary}</span>
      <span class="chev" class:open={openSections.appearance}><Icon name="chevron" size={15} /></span>
    </button>
    <div class="acc-body" id="acc-appearance" inert={!openSections.appearance}>
      <div class="acc-inner">
        <div class="acc-content">
          <div class="setting-row">
            <div>
              <strong>主题模式</strong>
              <p class="hint" style="margin:2px 0 0">跟随 Windows 的深浅色设置，或手动固定</p>
            </div>
            <div class="seg" role="group" aria-label="主题模式">
              {#each THEME_MODES as m (m.id)}
                <button
                  type="button"
                  class={theme.mode === m.id ? 'active' : ''}
                  onclick={() => theme.setMode(m.id)}
                >
                  {m.label}
                </button>
              {/each}
            </div>
          </div>

          <div class="setting-row">
            <div>
              <strong>主题配色</strong>
              <p class="hint" style="margin:2px 0 0">选择预设色板，或用取色器自定义强调色</p>
            </div>
            <div class="swatches">
              {#each THEME_PRESETS as p (p.id)}
                <button
                  type="button"
                  class="swatch {theme.seed === p.seed ? 'active' : ''}"
                  style={`background:${p.seed}`}
                  title={p.name}
                  aria-label={p.name}
                  aria-pressed={theme.seed === p.seed}
                  onclick={() => theme.setSeed(p.seed)}
                ></button>
              {/each}
              <label class="swatch custom" title="自定义颜色">
                <input
                  type="color"
                  value={theme.seed}
                  aria-label="自定义主题色"
                  oninput={(e) => theme.setSeed((e.currentTarget as HTMLInputElement).value)}
                />
                <Icon name="palette" size={14} />
              </label>
            </div>
          </div>

          <div class="setting-row">
            <div>
              <strong>纯黑模式（AMOLED）</strong>
              <p class="hint" style="margin:2px 0 0">深色模式下把画布换成纯黑，适合 OLED 屏幕</p>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={theme.pureBlack}
                disabled={theme.resolved !== 'dark'}
                aria-label="纯黑模式"
                onchange={(e) => theme.setPureBlack((e.currentTarget as HTMLInputElement).checked)}
              />
              <span class="track"></span>
            </label>
          </div>

          <div class="setting-row">
            <div>
              <strong>卡片边框</strong>
              <p class="hint" style="margin:2px 0 0">整站卡片的描边样式</p>
            </div>
            <div class="seg" role="group" aria-label="卡片边框">
              {#each BORDERS as b (b.id)}
                <button
                  type="button"
                  class={theme.borderStyle === b.id ? 'active' : ''}
                  onclick={() => theme.setBorderStyle(b.id)}
                >
                  {b.label}
                </button>
              {/each}
            </div>
          </div>

          <div class="setting-row">
            <div>
              <strong>卡片圆角</strong>
              <p class="hint" style="margin:2px 0 0">三档圆角实时预览</p>
            </div>
            <div class="seg" role="group" aria-label="卡片圆角">
              {#each RADII as r (r.id)}
                <button
                  type="button"
                  class={theme.cardRadius === r.id ? 'active' : ''}
                  onclick={() => theme.setCardRadius(r.id)}
                >
                  {r.label}
                </button>
              {/each}
            </div>
          </div>

          <div class="setting-row">
            <div>
              <strong>界面密度</strong>
              <p class="hint" style="margin:2px 0 0">卡片间距与内边距、表格行高</p>
            </div>
            <div class="seg" role="group" aria-label="界面密度">
              {#each DENSITIES as d (d.id)}
                <button
                  type="button"
                  class={theme.density === d.id ? 'active' : ''}
                  onclick={() => theme.setDensity(d.id)}
                >
                  {d.label}
                </button>
              {/each}
            </div>
          </div>

          <div class="setting-row">
            <div>
              <strong>字体大小</strong>
              <p class="hint" style="margin:2px 0 0">整站文字与图标标签的字号层级</p>
            </div>
            <div class="seg" role="group" aria-label="字体大小">
              {#each FONT_SIZES as f (f.id)}
                <button
                  type="button"
                  class={theme.fontSize === f.id ? 'active' : ''}
                  onclick={() => theme.setFontSize(f.id)}
                >
                  {f.label}
                </button>
              {/each}
            </div>
          </div>

          <div class="setting-row">
            <div>
              <strong>界面动效</strong>
              <p class="hint" style="margin:2px 0 0">「减弱」关闭过渡与动画，更省电</p>
            </div>
            <div class="seg" role="group" aria-label="界面动效">
              {#each MOTIONS as m (m.id)}
                <button
                  type="button"
                  class={theme.motion === m.id ? 'active' : ''}
                  onclick={() => theme.setMotion(m.id)}
                >
                  {m.label}
                </button>
              {/each}
            </div>
          </div>

          <!-- tiny live preview so the effect of the controls is visible in place -->
          <div class="preview-row">
            <div class="preview-card">
              <span class="preview-dot"></span>
              <div>
                <strong>示例卡片</strong>
                <span class="muted small">边框 / 圆角 / 强调色实时预览</span>
              </div>
              <span class="badge accent">主按钮</span>
            </div>
            <button type="button" class="sm" onclick={() => theme.reset()}>
              <Icon name="reset" size={13} />恢复默认外观
            </button>
          </div>
        </div>
      </div>
    </div>
  </section>
  <!-- 2 · Kernel management (open by default) -->
  <section class="panel acc" class:open={openSections.kernel}>
    <button
      type="button"
      class="acc-head"
      aria-expanded={openSections.kernel}
      aria-controls="acc-kernel"
      onclick={() => toggleSection('kernel')}
    >
      <span class="acc-icon"><Icon name="chip" size={15} /></span>
      <h2>内核管理</h2>
      {#if store.hasKernelUpdate() && !store.isKernelUpdateSkipped() && updateInfo}
        <span class="badge accent xs-badge num">新版本 {updateInfo.latest_version}</span>
      {/if}
      <span class="acc-summary ellipsis">{kernelSummary}</span>
      <span class="chev" class:open={openSections.kernel}><Icon name="chevron" size={15} /></span>
    </button>
    <div class="acc-body" id="acc-kernel" inert={!openSections.kernel}>
      <div class="acc-inner">
        <div class="acc-content">
          <div class="kv">
            <span class="muted">当前版本</span>
            <span class="mono">{kernelInfo?.current_version ?? '—'}</span>
            <span class="muted">已安装</span>
            <span class="mono">{kernelInfo?.installed.length ? kernelInfo.installed.join(' · ') : '—'}</span>
            <span class="muted">平台</span>
            <span class="mono">{kernelInfo?.platform ?? '—'}</span>
          </div>

          <div class="row wrap" style="margin-top:12px">
            <button type="button" onclick={checkKernelUpdate} disabled={checkingUpdate || updating}>
              <Icon name="refresh" size={14} class={checkingUpdate ? 'spin' : ''} />{checkingUpdate ? '检查中…' : '检查更新'}
            </button>
            {#if updateInfo?.has_update}
              <button type="button" class="primary" onclick={applyKernelUpdate} disabled={updating || checkingUpdate || !updateInfo.asset_url}>
                <Icon name={updating ? 'refresh' : 'download'} size={14} class={updating ? 'spin' : ''} />{updating ? '正在更新…' : `更新到 ${updateInfo.latest_version}`}
              </button>
              {#if store.isKernelUpdateSkipped(updateInfo.latest_version)}
                <button
                  type="button"
                  class="ghost sm"
                  onclick={() => void store.setPrefs({ skippedKernelUpdateVersion: '' })}
                >
                  恢复此版本提醒
                </button>
              {:else}
                <button
                  type="button"
                  class="ghost sm"
                  disabled={updating}
                  onclick={() => void store.skipKernelUpdateVersion(updateInfo.latest_version)}
                >
                  跳过此版本
                </button>
              {/if}
            {/if}
            {#if updateInfo?.release_url}
              <button
                type="button"
                class="ghost sm"
                onclick={() => void api.openExternalUrl(updateInfo.release_url!)}
              >
                <Icon name="link" size={12} />查看 Release
              </button>
            {/if}
          </div>

          {#if updateInfo || updating}
            <div class="update-box">
              {#if updating}
                <div class="upd-inline-progress">
                  <p class="muted small" style="margin:0">
                    正在下载官方发布包并校验 SHA-256，完成后自动平滑重启内核…
                  </p>
                  <div class="upd-bar">
                    <div class="upd-bar-fill indeterminate"></div>
                  </div>
                </div>
              {/if}
              {#if updateInfo?.has_update}
                <p style={updating ? 'margin:10px 0 0' : 'margin:0'}>
                  <strong>发现新版本 {updateInfo.latest_version}</strong>
                  {#if updateInfo.published_at}
                    <span class="muted small"> · 发布于 {updateInfo.published_at.slice(0, 10)}</span>
                  {/if}
                </p>
                {#if updateInfo.asset_name}
                  <p class="muted small wrap-anywhere" style="margin:4px 0 0">
                    {updateInfo.asset_name} · <span class="nowrap">{sizeText(updateInfo.asset_size)}</span>
                    {#if updateInfo.sha256} · SHA-256 校验可用{/if}
                  </p>
                {:else}
                  <p class="err small" style="margin:4px 0 0">该版本没有匹配当前平台的安装包</p>
                {/if}
                {#if updateInfo.notes}
                  <pre class="notes mono">{updateInfo.notes}</pre>
                {/if}
              {:else if updateInfo}
                <p class="muted small" style={updating ? 'margin:10px 0 0' : 'margin:0'}>
                  已是最新版本（{updateInfo.latest_version}）
                </p>
              {/if}
            </div>
          {/if}
          {#if updateError}
            <p class="err small" style="margin:8px 0 0">更新失败：{updateError}</p>
          {/if}
          <p class="hint">
            更新会下载官方 mihomo 发布包并校验 SHA-256；内核运行中会自动平滑切换并重启（失败会自动回滚到旧版），验证新版正常运行后自动清理旧版本目录。
          </p>

          <div class="setting-row" style="margin-top:12px; padding-top:12px; border-top:1px solid var(--line)">
            <div>
              <strong>自动检查内核更新</strong>
              <p class="hint" style="margin:2px 0 0">
                启动时与每小时后台检查 mihomo 新版本，发现更新时自动提醒
              </p>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={prefs?.auto_check_kernel_updates ?? true}
                onchange={toggleAutoCheckKernelUpdates}
                aria-label="自动检查内核更新"
              />
              <span class="track"></span>
            </label>
          </div>
        </div>
      </div>
    </div>
  </section>

  <!-- 3 · Startup behaviour (open by default) -->
  <section class="panel acc" class:open={openSections.startup}>
    <button
      type="button"
      class="acc-head"
      aria-expanded={openSections.startup}
      aria-controls="acc-startup"
      onclick={() => toggleSection('startup')}
    >
      <span class="acc-icon"><Icon name="power" size={15} /></span>
      <h2>启动与系统代理</h2>
      <span class="acc-summary ellipsis">{startupSummary}</span>
      <span class="chev" class:open={openSections.startup}><Icon name="chevron" size={15} /></span>
    </button>
    <div class="acc-body" id="acc-startup" inert={!openSections.startup}>
      <div class="acc-inner">
        <div class="acc-content">
          <div class="setting-row">
            <div>
              <strong>开机自动启动</strong>
              <p class="hint" style="margin:2px 0 0">登录 Windows 后自动启动 Aether Clash</p>
            </div>
            <label class="switch">
              <input type="checkbox" checked={autostart} onchange={toggleAutostart} disabled={!isWindows} aria-label="开机自动启动" />
              <span class="track"></span>
            </label>
          </div>

          <div class="setting-row">
            <div>
              <strong>启动时自动运行内核</strong>
              <p class="hint" style="margin:2px 0 0">
                打开程序后自动启动内核并连接上次的配置（默认开启）
              </p>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={prefs?.auto_start_kernel ?? true}
                onchange={toggleAutoStartKernel}
                aria-label="启动时自动运行内核"
              />
              <span class="track"></span>
            </label>
          </div>

          <p class="hint">系统代理和虚拟网卡分别记忆；开启「启动时自动运行内核」时打开程序即自动连接，关闭后需手动点击电源键。</p>

          <div class="setting-row">
            <div>
              <strong>关闭窗口时</strong>
              <p class="hint" style="margin:2px 0 0">
                {CLOSE_ACTIONS.find((a) => a.id === (prefs?.close_action ?? 'ask'))?.hint ?? ''}
              </p>
            </div>
            <div class="seg" role="group" aria-label="关闭窗口时的行为">
              {#each CLOSE_ACTIONS as a (a.id)}
                <button
                  type="button"
                  class={(prefs?.close_action ?? 'ask') === a.id ? 'active' : ''}
                  aria-pressed={(prefs?.close_action ?? 'ask') === a.id}
                  onclick={() => setCloseAction(a.id)}
                >
                  {a.label}
                </button>
              {/each}
            </div>
          </div>

          <div class="setting-row">
            <div>
              <strong>自动检查应用更新</strong>
              <p class="hint" style="margin:2px 0 0">
                启动时与每小时后台检查 GitHub Releases，有新版本时弹窗提醒
              </p>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={prefs?.auto_check_updates ?? true}
                onchange={toggleAutoCheckUpdates}
                aria-label="自动检查应用更新"
              />
              <span class="track"></span>
            </label>
          </div>

          <div class="setting-row">
            <div>
              <strong>桌面悬浮球</strong>
              <p class="hint" style="margin:2px 0 0">
                桌面上常驻悬浮组件，实时显示延迟与上传/下载网速，点击即可换节点（关闭主窗口后依然保留）
              </p>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={prefs?.floating_enabled ?? false}
                onchange={toggleFloating}
                aria-label="桌面悬浮球"
              />
              <span class="track"></span>
            </label>
          </div>

          <div class="setting-row style-row">
            <div>
              <strong>悬浮球样式</strong>
              <p class="hint" style="margin:2px 0 0">
                切换收起态外观，默认使用正圆液态水晶球；开启悬浮球时立即生效
              </p>
            </div>
            <div class="float-style-grid" role="radiogroup" aria-label="悬浮球样式">
              {#each FLOATING_STYLES as s (s.id)}
                {@const active = floatingStyle === s.id}
                <button
                  type="button"
                  role="radio"
                  aria-checked={active}
                  class="float-style-card"
                  class:active
                  onclick={() => void setFloatingStyle(s.id)}
                >
                  <span class="style-preview" aria-hidden="true">
                    {#if s.id === 'orb'}
                      <span class="mini-orb">
                        <span class="mini-orb-wave"></span>
                        <span class="mini-orb-shine"></span>
                      </span>
                    {:else}
                      <svg class="mini-cat" viewBox="0 0 88 48" width="66" height="36" fill="none">
                        <defs>
                          <linearGradient id="prev-cat-bg" x1="0" y1="6" x2="0" y2="44" gradientUnits="userSpaceOnUse">
                            <stop offset="0%" stop-color="#0d3272" />
                            <stop offset="55%" stop-color="#04163b" />
                            <stop offset="100%" stop-color="#020818" />
                          </linearGradient>
                          <linearGradient id="prev-cat-ear" x1="0" y1="5" x2="0" y2="16" gradientUnits="userSpaceOnUse">
                            <stop offset="0%" stop-color="#42ceff" />
                            <stop offset="100%" stop-color="#0a63cc" />
                          </linearGradient>
                        </defs>
                        <path
                          d="M 26 11.5 C 35.5 9.6 52.5 9.6 62 11.5 C 65.5 7.4 69.5 3.8 72.5 4.1 C 75.5 4.4 76.8 9.2 77.6 15.2 C 83 18.5 84.5 23.8 84.5 29 C 84.5 37.5 77.5 43.2 64 44 C 52 44.6 36 44.6 24 44 C 10.5 43.2 3.5 37.5 3.5 29 C 3.5 23.8 5 18.5 10.4 15.2 C 11.2 9.2 12.5 4.4 15.5 4.1 C 18.5 3.8 22.5 7.4 26 11.5 Z"
                          fill="url(#prev-cat-bg)"
                          stroke="#18b8ff"
                          stroke-width="2.2"
                          stroke-linejoin="round"
                        />
                        <path
                          d="M 12.8 14.4 C 13.6 9.8 14.8 6.6 16.6 6.6 C 18.4 6.6 21.4 9.1 23.6 11.9 C 19.8 12.5 16 13.4 12.8 14.4 Z"
                          fill="url(#prev-cat-ear)"
                        />
                        <path
                          d="M 75.2 14.4 C 74.4 9.8 73.2 6.6 71.4 6.6 C 69.6 6.6 66.6 9.1 64.4 11.9 C 68.2 12.5 72 13.4 75.2 14.4 Z"
                          fill="url(#prev-cat-ear)"
                        />
                        <path
                          d="M 26 11.5 C 35.5 9.6 52.5 9.6 62 11.5 C 65.5 7.4 69.5 3.8 72.5 4.1 C 75.5 4.4 76.8 9.2 77.6 15.2 C 83 18.5 84.5 23.8 84.5 29 C 84.5 37.5 77.5 43.2 64 44 C 52 44.6 36 44.6 24 44 C 10.5 43.2 3.5 37.5 3.5 29 C 3.5 23.8 5 18.5 10.4 15.2 C 11.2 9.2 12.5 4.4 15.5 4.1 C 18.5 3.8 22.5 7.4 26 11.5 Z"
                          stroke="#7ce8ff"
                          stroke-width="0.9"
                          stroke-linejoin="round"
                        />
                        <line x1="44" y1="20" x2="44" y2="30" stroke="#7ce8ff" stroke-opacity="0.7" stroke-width="0.9" />
                        <path d="M 19.5 23 L 21.5 25.5 H 17.5 Z" fill="#38e0ff" />
                        <rect x="23.5" y="23.6" width="15" height="3" rx="1.5" fill="#f8fbff" fill-opacity="0.92" />
                        <path d="M 51 27 L 53 24.5 H 49 Z" fill="#38e0ff" />
                        <rect x="55" y="23.6" width="15" height="3" rx="1.5" fill="#f8fbff" fill-opacity="0.92" />
                        <path d="M 18 35 H 23 L 25 36.6 L 27.2 32.8 L 29.2 37.6 L 31 34.4 L 32.5 35 H 35.5" stroke="#3be8ff" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" />
                        <rect x="38.5" y="33.7" width="11" height="2.6" rx="1.3" fill="#e0f7ff" fill-opacity="0.88" />
                        <path d="M 52.5 35 H 55.5 L 57 34.4 L 58.8 37.6 L 60.8 32.8 L 63 36.6 L 65 35 H 70" stroke="#3be8ff" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" />
                      </svg>
                    {/if}
                  </span>
                  <span class="style-meta">
                    <span class="style-name">{s.label}</span>
                    <span class="style-hint" title={s.hint}>{s.hint}</span>
                  </span>
                  {#if active}
                    <span class="style-check" aria-hidden="true">
                      <Icon name="check" size={11} />
                    </span>
                  {/if}
                </button>
              {/each}
            </div>
          </div>

          <div class="setting-row">
            <div>
              <strong>复位系统代理</strong>
              <p class="hint" style="margin:2px 0 0">
                还原上次写入的系统代理；若你手动改过代理，不会覆盖你的修改
              </p>
            </div>
            <button type="button" onclick={resetProxy} disabled={!!store.busy}>
              <Icon name="reset" size={14} class={resettingProxy ? 'spin-once' : ''} />复位
            </button>
          </div>
        </div>
      </div>
    </div>
  </section>
  <!-- 4 · Diagnostics (folded by default) -->
  <section class="panel acc" class:open={openSections.diagnostics}>
    <button
      type="button"
      class="acc-head"
      aria-expanded={openSections.diagnostics}
      aria-controls="acc-diagnostics"
      onclick={() => toggleSection('diagnostics')}
    >
      <span class="acc-icon"><Icon name="shield" size={15} /></span>
      <h2>诊断与排障</h2>
      <span class="acc-summary ellipsis">{diagSummary}</span>
      <span class="chev" class:open={openSections.diagnostics}><Icon name="chevron" size={15} /></span>
    </button>
    <div class="acc-body" id="acc-diagnostics" inert={!openSections.diagnostics}>
      <div class="acc-inner">
        <div class="acc-content">
          <div class="row wrap">
            <button type="button" class="primary" onclick={exportDiagnostic} disabled={!!store.busy}>
              <Icon name="clipboard" size={14} />导出脱敏诊断包
            </button>
            <button type="button" onclick={copyDiag} disabled={!diag}>
              <Icon name={copied ? 'check' : 'copy'} size={14} class={copied ? 'pop-once' : ''} />{copied ? '已复制' : '复制'}
            </button>
          </div>

          <p class="hint">
            诊断包只含：版本信息、平台、状态机、模式、节点名称与类型（不含地址 / 凭据）、已脱敏内核日志。
            导出前会做字段级自检，失败则拒绝导出。
          </p>

          {#if diagStats}
            <div class="row wrap" style="margin-top:10px">
              <span class="badge ok"><Icon name="check" size={11} />字段级自检通过</span>
              {#each statPills(diagStats) as p (p.label)}
                <span class="badge">{p.label} <strong class="num">{p.value}</strong></span>
              {/each}
            </div>
          {/if}

          {#if diag}
            <textarea class="diag mono" rows="12" readonly value={diag}></textarea>
          {/if}

          <!-- The built-in TUN helper is installed on demand by the 虚拟网卡 switch;
               only its removal needs a control here. -->
          {#if isWindows && (tunInstalled || tun?.running)}
            <div class="tun-foot">
              <span class="muted small">
                内置 TUN 后台服务：{tun?.running ? '运行中' : '已安装'}（首次开启虚拟网卡时自动就绪）
              </span>
              <span class="spacer"></span>
              <button
                type="button"
                class="ghost sm"
                onclick={uninstallService}
                disabled={!!store.busy || store.backendSwitching}
              >
                卸载内置 TUN 后台服务
              </button>
            </div>
            {#if store.busy}
              <p class="hint">{store.busy}…（等待管理员授权时窗口可保持打开）</p>
            {/if}
          {/if}
        </div>
      </div>
    </div>
  </section>

  <!-- 5 · About (folded by default) -->
  <section class="panel acc" class:open={openSections.about}>
    <button
      type="button"
      class="acc-head"
      aria-expanded={openSections.about}
      aria-controls="acc-about"
      onclick={() => toggleSection('about')}
    >
      <span class="acc-icon"><Icon name="info" size={15} /></span>
      <h2>关于</h2>
      {#if store.hasAppUpdate() && !store.isAppUpdateSkipped() && appUpd}
        <span class="badge accent xs-badge num">新版本 v{appUpd.latestVersion}</span>
      {/if}
      <span class="acc-summary ellipsis">{aboutSummary}</span>
      <span class="chev" class:open={openSections.about}><Icon name="chevron" size={15} /></span>
    </button>
    <div class="acc-body" id="acc-about" inert={!openSections.about}>
      <div class="acc-inner">
        <div class="acc-content">
          <div class="about">
            <BrandMark running={kernelRunning} size={44} class="about-icon" />
            <div class="about-text">
              <h2>{store.info?.name ?? 'Aether Clash'} <span class="badge">v{store.info?.version ?? '—'}</span></h2>
              <p class="muted small" style="margin:4px 0 0">
                轻量的开源代理客户端 · 内核 mihomo {kernelInfo?.current_version ?? store.info?.kernel_version ?? '—'}
              </p>
              <p class="muted small mono wrap-anywhere" style="margin:4px 0 0">{store.info?.data_root ?? '—'}</p>
              <p class="hint">
                以 GPL-3.0 发布（<a href="https://www.gnu.org/licenses/gpl-3.0.html" target="_blank" rel="noreferrer">许可证全文</a>），内核为 mihomo（GPL-3.0）。
                本软件为客户端工具，不内置任何订阅或节点。
              </p>
            </div>
          </div>

          <div class="app-update-box">
            <div class="row wrap">
              <div class="app-upd-meta">
                <strong>
                  {#if appUpd?.status === 'checking'}
                    正在检查 GitHub Releases…
                  {:else if appUpd?.status === 'available'}
                    发现新版本 v{appUpd.latestVersion}（当前 v{appUpd.currentVersion}）
                  {:else if appUpd?.status === 'downloading'}
                    正在下载 v{appUpd.latestVersion}（{appUpd.percent}%）
                  {:else if appUpd?.status === 'ready'}
                    新版本 v{appUpd.latestVersion} 已校验就绪
                  {:else if appUpd?.status === 'up_to_date'}
                    已是最新版本（v{appUpd.currentVersion}）
                  {:else if appUpd?.status === 'error'}
                    更新检查或下载失败
                  {:else}
                    应用版本 v{store.info?.version ?? '—'}
                  {/if}
                </strong>
                <span class="muted small">
                  {appUpd?.message || '检查 GitHub Releases 并在应用内下载、校验与重启更新'}
                </span>
              </div>
              <span class="spacer"></span>
              <button
                type="button"
                class="sm"
                disabled={appUpd?.status === 'checking' || appUpd?.status === 'downloading' || appUpd?.status === 'applying'}
                onclick={() => void store.checkAppUpdates()}
              >
                <Icon name="refresh" size={13} class={appUpd?.status === 'checking' ? 'spin' : ''} />
                {appUpd?.status === 'checking' ? '检查中…' : '检查更新'}
              </button>
              {#if appUpd?.status === 'available' || (appUpd?.status === 'error' && appUpd.downloadUrl)}
                <button
                  type="button"
                  class="primary sm"
                  disabled={!appUpd.canAutoUpdate}
                  onclick={() => {
                    store.openAppUpdateModal();
                    void store.startAppUpdateDownload();
                  }}
                >
                  <Icon name="download" size={13} />立即更新
                </button>
              {:else if appUpd?.status === 'ready'}
                <button
                  type="button"
                  class="primary sm"
                  disabled={!appUpd.canAutoUpdate}
                  onclick={() => {
                    store.openAppUpdateModal();
                    void store.applyAppUpdate();
                  }}
                >
                  <Icon name="check" size={13} />安装并重启
                </button>
              {/if}
              {#if appUpd?.releaseUrl}
                <button
                  type="button"
                  class="ghost sm"
                  onclick={() => void api.openExternalUrl(appUpd.releaseUrl)}
                >
                  <Icon name="link" size={12} />Release
                </button>
              {/if}
            </div>
            {#if appUpd?.status === 'downloading' || appUpd?.status === 'ready'}
              <div class="upd-bar">
                <div class="upd-bar-fill" class:ready={appUpd.status === 'ready'} style={`width:${appUpd.percent}%`}></div>
              </div>
            {/if}
            {#if store.hasAppUpdate() && appUpd?.canAutoUpdate === false && appUpd.autoUpdateBlockedReason}
              <p class="hint" style="margin:6px 0 0; color: var(--warn)">{appUpd.autoUpdateBlockedReason}</p>
            {/if}
          </div>
        </div>
      </div>
    </div>
  </section>
</div>
<style>
  /* ---- collapsible category cards (accordion) ---- */
  .acc {
    padding: 0;
    overflow: hidden;
    transition: border-color 0.2s var(--ease-spring), box-shadow 0.2s var(--ease-spring);
  }

  .acc.open {
    border-color: var(--line-strong);
    box-shadow: var(--shadow-sm);
  }

  .acc-head {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px 16px;
    border: none;
    border-radius: 0;
    background: transparent;
    color: var(--text);
    text-align: left;
    cursor: pointer;
    transition: background 0.14s ease;
  }

  .acc-head:hover:not(:disabled) {
    background: var(--card-2);
  }

  .acc-head:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
  }

  .acc-head:focus-visible {
    outline-offset: -2px;
    border-radius: var(--radius-card);
  }

  .acc-icon {
    width: 30px;
    height: 30px;
    border-radius: 999px;
    background: var(--primary-soft);
    color: var(--primary);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    transition: background 0.2s var(--ease-spring), color 0.2s ease, transform 0.24s var(--ease-bounce);
  }

  .acc.open .acc-icon {
    background: var(--primary);
    color: var(--on-primary);
    transform: scale(1.06);
  }

  .acc-head h2 {
    font-size: calc(13.5px * var(--ui-scale));
    color: var(--text-strong);
    white-space: nowrap;
  }

  .acc-summary {
    flex: 1;
    min-width: 0;
    text-align: right;
    color: var(--muted);
    font-size: calc(11.5px * var(--ui-scale));
  }

  .chev {
    display: inline-flex;
    flex: none;
    color: var(--muted);
    transition: transform 0.18s ease;
  }

  .chev.open {
    transform: rotate(180deg);
  }

  /* 0fr → 1fr animates the real height without hard-coding a pixel value. */
  .acc-body {
    display: grid;
    grid-template-rows: 0fr;
    transition: grid-template-rows 0.22s cubic-bezier(0.2, 0, 0, 1);
  }

  .acc.open .acc-body {
    grid-template-rows: 1fr;
  }

  .acc-inner {
    overflow: hidden;
    min-height: 0;
  }

  .acc-content {
    padding: 14px 16px 16px;
    border-top: 1px solid var(--line);
  }

  .kv {
    display: grid;
    grid-template-columns: 88px minmax(0, 1fr);
    gap: 7px 12px;
    font-size: calc(12.5px * var(--ui-scale));
    align-items: baseline;
    padding-top: 0;
  }

  .kv > :global(.mono) {
    overflow-wrap: anywhere;
    word-break: break-word;
  }

  .wrap-anywhere {
    overflow-wrap: anywhere;
    word-break: break-all;
  }

  .nowrap {
    white-space: nowrap;
  }

  .setting-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 11px 0;
    border-top: 1px solid var(--line);
  }

  .setting-row:first-of-type {
    border-top: none;
    padding-top: 0;
  }

  .setting-row > div:first-child {
    min-width: 0;
    flex: 1;
  }

  .setting-row strong {
    font-size: calc(12.5px * var(--ui-scale));
    color: var(--text-strong);
  }

  .setting-row .hint {
    margin: 2px 0 0;
  }

  /* The segmented control gets a fixed share of the row, so the label column
     never stretches and the segments stay readable. */
  .setting-row .seg {
    flex: 0 0 320px;
    max-width: 46%;
  }

  .float-style-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
    flex: 0 0 320px;
    max-width: 52%;
  }

  .float-style-card {
    position: relative;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 7px;
    padding: 10px 10px 9px;
    border-radius: var(--radius-inner);
    border: 1px solid var(--line);
    background: var(--card-2);
    color: var(--text);
    text-align: center;
    transition: border-color 0.16s ease, background 0.16s ease;
  }

  .float-style-card:hover:not(:disabled) {
    border-color: var(--primary-ring);
    background: var(--card-hover);
  }

  .float-style-card:active:not(:disabled) {
    transform: none;
  }

  .float-style-card.active,
  .float-style-card.active:hover:not(:disabled) {
    border-color: var(--primary);
    background: color-mix(in srgb, var(--primary) 10%, var(--card-2));
  }

  .style-preview {
    height: 40px;
    display: grid;
    place-items: center;
    width: 100%;
  }

  .mini-orb {
    position: relative;
    width: 34px;
    height: 34px;
    border-radius: 50%;
    overflow: hidden;
    border: 1px solid rgba(255, 255, 255, 0.58);
    background: radial-gradient(circle at 34% 26%, rgba(255, 255, 255, 0.62), rgba(18, 22, 34, 0.58) 58%, rgba(10, 12, 20, 0.78));
    box-shadow: inset 0 1px 3px rgba(255, 255, 255, 0.55), inset 0 -4px 6px rgba(5, 150, 105, 0.45);
  }

  .mini-orb-wave {
    position: absolute;
    left: -10%;
    right: -10%;
    bottom: -2px;
    height: 54%;
    border-radius: 42% 46% 0 0;
    background: linear-gradient(180deg, rgba(52, 211, 153, 0.68), rgba(4, 120, 87, 0.9));
  }

  .mini-orb-shine {
    position: absolute;
    left: 6px;
    top: 4px;
    width: 15px;
    height: 7px;
    border-radius: 50%;
    background: linear-gradient(180deg, rgba(255, 255, 255, 0.8), transparent);
    transform: rotate(-18deg);
  }

  .mini-cat {
    display: block;
    overflow: visible;
  }

  .style-meta {
    display: flex;
    flex-direction: column;
    gap: 1px;
    width: 100%;
    min-width: 0;
  }

  .style-name {
    font-size: calc(12px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
    line-height: 1.25;
  }

  .style-hint {
    font-size: calc(10.5px * var(--ui-scale));
    color: var(--muted);
    line-height: 1.25;
    white-space: nowrap;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .style-check {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 18px;
    height: 18px;
    border-radius: 999px;
    background: var(--primary);
    color: var(--on-primary);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .swatches {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    justify-content: flex-end;
  }

  .swatch {
    width: 26px;
    height: 26px;
    border-radius: 50%;
    border: 2px solid transparent;
    padding: 0;
    cursor: pointer;
    position: relative;
    transition: transform 0.2s var(--ease-bounce), border-color 0.16s ease, box-shadow 0.16s ease;
  }

  .swatch:hover {
    transform: scale(1.16);
  }

  .swatch.active {
    border-color: var(--text-strong);
    box-shadow: 0 0 0 2px var(--card) inset;
    transform: scale(1.08);
  }

  .swatch.custom {
    display: grid;
    place-items: center;
    background: var(--card-2);
    color: var(--muted);
    overflow: hidden;
  }

  .swatch.custom input {
    position: absolute;
    inset: 0;
    opacity: 0;
    cursor: pointer;
    padding: 0;
    width: 100%;
    height: 100%;
  }

  .preview-row {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-top: 12px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }

  .preview-card {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 11px 14px;
    background: var(--card-2);
    border: var(--border-width) solid var(--border-color);
    border-radius: var(--radius-card);
    min-width: 0;
  }

  .preview-card > div {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
  }

  .preview-dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--primary);
    flex: none;
  }

  .update-box {
    margin-top: 12px;
    padding: 12px 14px;
    border-radius: var(--radius-inner);
    border: 1px solid var(--line);
    background: var(--card-2);
  }

  .notes {
    margin: 8px 0 0;
    max-height: 160px;
    overflow-y: auto;
    scrollbar-gutter: stable;
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.55;
    white-space: pre-wrap;
    word-break: break-word;
    color: var(--muted);
  }

  .diag {
    width: 100%;
    margin-top: 10px;
  }

  .tun-foot {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-top: 14px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }

  .about {
    display: flex;
    gap: 14px;
    align-items: flex-start;
    padding-top: 0;
  }

  .about :global(.about-icon) {
    flex: none;
    margin-top: 2px;
  }

  .about-text {
    min-width: 0;
  }

  .app-update-box {
    margin-top: 14px;
    padding: 12px 14px;
    border-radius: var(--radius-inner);
    border: 1px solid var(--line);
    background: var(--card-2);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .app-upd-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1 1 240px;
    min-width: 0;
  }

  .app-upd-meta strong {
    font-size: calc(12.5px * var(--ui-scale));
    color: var(--text-strong);
  }

  .app-upd-meta > span {
    overflow-wrap: anywhere;
    word-break: break-word;
  }

  .upd-inline-progress {
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .upd-bar {
    position: relative;
    height: 6px;
    border-radius: 999px;
    background: var(--well);
    overflow: hidden;
  }

  .upd-bar-fill {
    height: 100%;
    border-radius: 999px;
    background: var(--primary);
    transition: width 0.25s var(--ease-spring);
  }

  .upd-bar-fill.ready {
    background: var(--ok);
  }

  .upd-bar-fill.indeterminate {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 38%;
    animation: upd-indeterminate 1.35s var(--ease-spring) infinite;
  }

  @keyframes upd-indeterminate {
    0% { transform: translateX(-100%); }
    100% { transform: translateX(270%); }
  }

  :global(html[data-motion='reduced']) .upd-bar-fill.indeterminate {
    width: 100%;
    opacity: 0.72;
    animation: none;
  }

  .xs-badge {
    padding: 1px 8px;
    font-size: calc(10.5px * var(--ui-scale));
    flex: none;
  }

  @media (max-width: 900px) {
    .acc-summary {
      display: none;
    }
  }

  @media (max-width: 760px) {
    .setting-row {
      flex-direction: column;
      align-items: stretch;
      gap: 10px;
    }

    .setting-row .seg {
      flex: none;
      max-width: none;
      width: 100%;
    }

    .float-style-grid {
      flex: none;
      max-width: none;
      width: 100%;
    }

    .swatches {
      justify-content: flex-start;
    }
  }
</style>
