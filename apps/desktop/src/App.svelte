<script lang="ts">
  import { onMount } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import { store, kernelStateLabel, ruleModeLabel, type Tab } from './lib/store.svelte';
  import {
    theme,
    THEME_PRESETS,
    type BorderStyle,
    type CardRadius,
    type Density,
    type FontSize,
    type Motion,
    type ThemeMode,
  } from './lib/theme.svelte';
  import { formatRate } from './lib/format';
  import Icon from './lib/Icon.svelte';
  import brandIcon from './assets/brand-icon.png';
  import * as api from './lib/ipc';
  import * as win from './lib/window';
  import Dashboard from './views/Dashboard.svelte';
  import Proxies from './views/Proxies.svelte';
  import Profiles from './views/Profiles.svelte';
  import Traffic from './views/Traffic.svelte';
  import Logs from './views/Logs.svelte';
  import Settings from './views/Settings.svelte';

  const NAV: { id: Tab; label: string; icon: string }[] = [
    { id: 'dashboard', label: '仪表盘', icon: 'dashboard' },
    { id: 'proxies', label: '代理', icon: 'globe' },
    { id: 'profiles', label: '配置', icon: 'layers' },
    { id: 'logs', label: '请求', icon: 'logs' },
    { id: 'traffic', label: '流量统计', icon: 'chart' },
    { id: 'settings', label: '设置', icon: 'settings' },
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
  const MODES: { id: ThemeMode; label: string }[] = [
    { id: 'auto', label: '跟随系统' },
    { id: 'light', label: '浅色' },
    { id: 'dark', label: '深色' },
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

  let collapsed = $state(false);
  let pinned = $state(false);
  let maximized = $state(false);
  let contentEl = $state<HTMLElement | undefined>(undefined);

  // ---- close confirmation (托盘 / 退出 / 取消 + 不再提示) -----------------
  let closeAsk = $state(false);
  let closeRemember = $state(false);
  let closeBusy = $state(false);
  /** Set on unmount: a bootstrap still in flight must not start polling after
   *  the window is gone. */
  let disposed = false;

  onMount(() => {
    store.initTheme();
    // `bootstrap` only loads the first snapshot; the poll loop is started here
    // (the main window is always visible, unlike the floating ball, which owns
    // its own visibility-driven lifecycle).
    void store.bootstrap().then(() => {
      if (!disposed) store.startPolling();
    });
    void win.isMaximized().then((v) => (maximized = v));
    // The Rust side refuses every close request while `close_action` is `ask`
    // and asks the frontend instead — the title-bar ✕ and Alt+F4 both land
    // here, so the user always gets the same choice.
    const unlisten = listen('aether://close-requested', () => {
      // A dashboard drawer is a page-level overlay: dismiss it so the
      // confirmation is never buried under a slide-over (the z-index scale
      // also keeps the dialog above every drawer).
      store.closeDrawer();
      closeRemember = false;
      closeBusy = false;
      closeAsk = true;
    });
    const unlistenVpnSync = listen('aether://vpn-sync', () => void store.refreshProfiles());
    const unlistenMetadata = listen('aether://profiles-updated', () => void store.refreshProfiles());
    return () => {
      disposed = true;
      store.stopPolling();
      store.disposeTheme();
      void unlisten.then((off) => off());
      void unlistenVpnSync.then((off) => off());
      void unlistenMetadata.then((off) => off());
    };
  });

  /** Hide the window; the process keeps running in the tray. */
  async function closeToTray(): Promise<void> {
    if (closeBusy) return;
    closeBusy = true;
    try {
      if (closeRemember) await store.setPrefs({ closeAction: 'tray' });
      closeAsk = false;
      await api.appCloseToTray();
    } finally {
      closeBusy = false;
    }
  }

  /** Restore the system proxy, stop TUN + the kernel and exit. */
  async function quitApp(): Promise<void> {
    if (closeBusy) return;
    closeBusy = true;
    try {
      if (closeRemember) await store.setPrefs({ closeAction: 'exit' });
      closeAsk = false;
      await api.appQuit();
    } finally {
      closeBusy = false;
    }
  }

  // Every view shares one scroll container: without this a page opened after a
  // long one would start at the previous page's scroll offset (the dashboard
  // title far above the viewport). The 代理 page scrolls to its jump target
  // afterwards, on its own.
  $effect(() => {
    const tab = store.tab;
    const el = contentEl;
    if (!el || !tab) return;
    el.scrollTop = 0;
  });

  let latest = $derived(store.traffic.length ? store.traffic[store.traffic.length - 1] : null);
  let kernelRunning = $derived(
    store.status?.kernel_state === 'running' || store.status?.kernel_state === 'verifying',
  );
  let stateCls = $derived(
    store.status?.kernel_state === 'running'
      ? 'ok'
      : store.status?.kernel_state === 'failed'
        ? 'bad'
        : 'warn',
  );
  let stateText = $derived(
    store.status ? (kernelStateLabel[store.status.kernel_state] ?? store.status.kernel_state) : '未连接',
  );

  async function togglePin(): Promise<void> {
    pinned = !pinned;
    await win.setAlwaysOnTop(pinned);
  }

  async function onMaximize(): Promise<void> {
    await win.toggleMaximize();
    maximized = await win.isMaximized();
  }

  /** Show / hide the desktop floating ball (persisted by the backend). */
  async function toggleFloating(): Promise<void> {
    const next = !(store.prefs?.floating_enabled ?? false);
    await store.run('切换桌面悬浮球', () => api.floatingToggle(next));
    // Always re-read: the backend is the authority (a failed toggle keeps it).
    await store.refreshPrefs();
  }
</script>

<div class="frame">
  <!-- Borderless title bar: brand, status capsule (click → traffic page) and
       window controls; everything in between is the drag region. -->
  <header class="titlebar" data-tauri-drag-region>
    <div class="tb-brand" data-tauri-drag-region>
      <img class="tb-logo" src={brandIcon} alt="" width="18" height="18" data-tauri-drag-region />
      <span class="tb-name" data-tauri-drag-region>Aether Clash</span>
      <span class="tb-ver num" data-tauri-drag-region>v{store.info?.version ?? '—'}</span>
    </div>

    <button
      type="button"
      class="tb-status"
      title="查看流量统计"
      aria-label="内核状态与实时速率，点击查看流量统计"
      onclick={() => store.go('traffic')}
    >
      <span class="dot {stateCls}"></span>
      <span class="tb-state">{stateText}</span>
      {#if kernelRunning}
        <span class="tb-mode">{ruleModeLabel(store.ruleMode)}</span>
        <span class="tb-rates num">
          <span class="up"><Icon name="upload" size={10} />{formatRate(latest?.up ?? 0)}</span>
          <span class="down"><Icon name="download" size={10} />{formatRate(latest?.down ?? 0)}</span>
        </span>
      {/if}
    </button>

    <span class="tb-spacer" data-tauri-drag-region></span>

    <button
      type="button"
      class="tb-btn"
      title={theme.resolved === 'dark' ? '切换到浅色' : '切换到深色'}
      aria-label="切换深浅色"
      onclick={() => store.toggleTheme()}
    >
      <Icon name={theme.resolved === 'dark' ? 'sun' : 'moon'} size={14} />
    </button>
    <span class="tb-sep" aria-hidden="true"></span>
    <button
      type="button"
      class="tb-btn {store.prefs?.floating_enabled ? 'on' : ''}"
      title={store.prefs?.floating_enabled ? '隐藏桌面悬浮球' : '显示桌面悬浮球'}
      aria-label={store.prefs?.floating_enabled ? '隐藏桌面悬浮球' : '显示桌面悬浮球'}
      aria-pressed={store.prefs?.floating_enabled ?? false}
      onclick={toggleFloating}
    >
      <Icon name="chip" size={14} />
    </button>
    <span class="tb-sep" aria-hidden="true"></span>
    <button
      type="button"
      class="tb-btn {pinned ? 'on' : ''}"
      title={pinned ? '取消置顶' : '窗口置顶'}
      aria-label={pinned ? '取消置顶' : '窗口置顶'}
      aria-pressed={pinned}
      onclick={togglePin}
    >
      <Icon name="pin" size={14} />
    </button>
    <button type="button" class="tb-btn" title="最小化" aria-label="最小化" onclick={() => win.minimizeWindow()}>
      <Icon name="minimize" size={14} />
    </button>
    <button
      type="button"
      class="tb-btn"
      title={maximized ? '还原' : '最大化'}
      aria-label={maximized ? '还原' : '最大化'}
      onclick={onMaximize}
    >
      <Icon name={maximized ? 'restore' : 'maximize'} size={14} />
    </button>
    <button type="button" class="tb-btn close" title="关闭" aria-label="关闭窗口" onclick={() => win.closeWindow()}>
      <Icon name="close" size={14} />
    </button>
  </header>

  <div class="shell" class:collapsed>
    <aside class="side">
      <button
        type="button"
        class="collapse-btn"
        title={collapsed ? '展开侧栏' : '折叠侧栏'}
        aria-label={collapsed ? '展开侧栏' : '折叠侧栏'}
        aria-expanded={!collapsed}
        onclick={() => (collapsed = !collapsed)}
      >
        <Icon name="sidebar" size={16} />
      </button>

      <nav aria-label="主导航">
        {#each NAV as item (item.id)}
          <button
            type="button"
            class="nav-item {store.tab === item.id ? 'active' : ''}"
            aria-current={store.tab === item.id ? 'page' : undefined}
            title={collapsed ? item.label : undefined}
            onclick={() => store.go(item.id)}
          >
            <Icon name={item.icon} size={18} />
            {#if !collapsed}<span>{item.label}</span>{/if}
          </button>
        {/each}
      </nav>
    </aside>

    <div class="main">
      <main class="content scroll" bind:this={contentEl}>
        {#if store.tab === 'dashboard'}
          <Dashboard />
        {:else if store.tab === 'proxies'}
          <Proxies />
        {:else if store.tab === 'profiles'}
          <Profiles />
        {:else if store.tab === 'traffic'}
          <Traffic />
        {:else if store.tab === 'logs'}
          <Logs />
        {:else}
          <Settings />
        {/if}
      </main>
    </div>
  </div>

  <!-- Quick appearance popover (palette button in the dashboard header). -->
  {#if store.appearanceOpen}
    <button
      type="button"
      class="appearance-backdrop"
      aria-label="关闭外观面板"
      onclick={() => (store.appearanceOpen = false)}
    ></button>
    <dialog class="appearance" open aria-label="外观设置">
      <div class="row">
        <h2>外观</h2>
        <span class="spacer"></span>
        <button type="button" class="round-btn sm" aria-label="关闭" onclick={() => (store.appearanceOpen = false)}>
          <Icon name="close" size={15} />
        </button>
      </div>

      <div class="field">
        <span class="muted small">主题模式</span>
        <div class="seg" role="group" aria-label="主题模式">
          {#each MODES as m (m.id)}
            <button type="button" class={theme.mode === m.id ? 'active' : ''} onclick={() => theme.setMode(m.id)}>
              {m.label}
            </button>
          {/each}
        </div>
      </div>

      <div class="field">
        <span class="muted small">主题配色</span>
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

      <div class="field row">
        <span class="muted small">纯黑模式（AMOLED）</span>
        <span class="spacer"></span>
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

      <div class="field">
        <span class="muted small">卡片边框</span>
        <div class="seg" role="group" aria-label="卡片边框">
          {#each BORDERS as b (b.id)}
            <button type="button" class={theme.borderStyle === b.id ? 'active' : ''} onclick={() => theme.setBorderStyle(b.id)}>
              {b.label}
            </button>
          {/each}
        </div>
      </div>

      <div class="field">
        <span class="muted small">卡片圆角</span>
        <div class="seg" role="group" aria-label="卡片圆角">
          {#each RADII as r (r.id)}
            <button type="button" class={theme.cardRadius === r.id ? 'active' : ''} onclick={() => theme.setCardRadius(r.id)}>
              {r.label}
            </button>
          {/each}
        </div>
      </div>

      <div class="field">
        <span class="muted small">界面密度</span>
        <div class="seg" role="group" aria-label="界面密度">
          {#each DENSITIES as d (d.id)}
            <button type="button" class={theme.density === d.id ? 'active' : ''} onclick={() => theme.setDensity(d.id)}>
              {d.label}
            </button>
          {/each}
        </div>
      </div>

      <div class="field">
        <span class="muted small">字体大小</span>
        <div class="seg" role="group" aria-label="字体大小">
          {#each FONT_SIZES as f (f.id)}
            <button type="button" class={theme.fontSize === f.id ? 'active' : ''} onclick={() => theme.setFontSize(f.id)}>
              {f.label}
            </button>
          {/each}
        </div>
      </div>

      <div class="field">
        <span class="muted small">界面动效</span>
        <div class="seg" role="group" aria-label="界面动效">
          {#each MOTIONS as m (m.id)}
            <button type="button" class={theme.motion === m.id ? 'active' : ''} onclick={() => theme.setMotion(m.id)}>
              {m.label}
            </button>
          {/each}
        </div>
      </div>

      <button type="button" class="sm" onclick={() => theme.reset()}>
        <Icon name="reset" size={13} />恢复默认外观
      </button>
    </dialog>
  {/if}

  {#if closeAsk}
    <button
      type="button"
      class="close-backdrop"
      aria-label="取消关闭"
      onclick={() => (closeAsk = false)}
    ></button>
    <dialog class="close-dialog" open aria-label="关闭 Aether Clash">
      <div class="row">
        <h2>关闭 Aether Clash</h2>
      </div>
      <p class="muted small" style="margin:0">
        最小化到托盘后，内核与代理会继续在后台运行；直接退出则还原系统代理并停止内核。
      </p>
      <div class="close-actions">
        <button type="button" class="primary" disabled={closeBusy} onclick={closeToTray}>
          <Icon name="minimize" size={14} />最小化到托盘
        </button>
        <button type="button" class="danger" disabled={closeBusy} onclick={quitApp}>
          <Icon name="power" size={14} />直接退出
        </button>
        <button type="button" class="ghost" disabled={closeBusy} onclick={() => (closeAsk = false)}>
          取消
        </button>
      </div>
      <label class="remember">
        <input type="checkbox" bind:checked={closeRemember} />
        <span>记住我的选择，不再提示（可在「设置 → 启动与系统代理」中修改）</span>
      </label>
    </dialog>
  {/if}

  {#if store.toast}
    <button type="button" class="toast {store.toast.kind}" aria-live="polite" onclick={() => store.dismissToast()}>
      <Icon name={store.toast.kind === 'err' ? 'alert' : store.toast.kind === 'ok' ? 'check' : 'info'} size={16} />
      <span>{store.toast.text}</span>
    </button>
  {/if}
</div>

<style>
  .frame {
    height: 100vh;
    display: flex;
    flex-direction: column;
    background: var(--bg);
    border: 1px solid var(--window-border);
    overflow: hidden;
    position: relative;
  }

  /* ---- borderless title bar: brand · status capsule · window controls ---- */
  .titlebar {
    height: 34px;
    flex: none;
    display: flex;
    align-items: center;
    background: var(--bg);
    padding: 0 4px 0 10px;
    gap: 4px;
  }

  .tb-brand {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    flex: none;
  }

  /* The brand block is part of the drag region: the attribute has to sit on the
     leaf elements, the way the window-control buttons (which must stay
     clickable) deliberately do not carry it. */
  .tb-brand [data-tauri-drag-region] {
    cursor: default;
  }

  .tb-logo {
    border-radius: 5px;
    flex: none;
  }

  .tb-name {
    font-size: calc(12px * var(--ui-scale));
    font-weight: 600;
    color: var(--text);
    white-space: nowrap;
  }

  .tb-ver {
    font-size: calc(10.5px * var(--ui-scale));
    color: var(--faint);
    white-space: nowrap;
  }

  /* Status capsule: kernel state · outbound mode · live rates (click → 流量统计). */
  .tb-status {
    flex: none;
    height: 22px;
    margin-left: 10px;
    padding: 0 10px;
    gap: 7px;
    border: 1px solid var(--line);
    border-radius: 999px;
    background: var(--card);
    color: var(--muted);
    font-size: calc(11px * var(--ui-scale));
    font-weight: 600;
  }

  .tb-status:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .tb-state {
    color: var(--text);
  }

  .tb-mode {
    padding-left: 7px;
    border-left: 1px solid var(--line-strong);
  }

  .tb-rates {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding-left: 7px;
    border-left: 1px solid var(--line-strong);
    font-weight: 500;
  }

  .tb-rates .up,
  .tb-rates .down {
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }

  .tb-rates .up { color: var(--muted); }
  .tb-rates .down { color: var(--primary); }

  .tb-spacer {
    flex: 1;
    height: 100%;
    align-self: stretch;
  }

  .tb-sep {
    width: 1px;
    height: 14px;
    margin: 0 3px;
    background: var(--line-strong);
    flex: none;
  }

  .tb-btn {
    width: 32px;
    height: 24px;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--muted);
    border-radius: 7px;
  }

  .tb-btn:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .tb-btn.on {
    color: var(--primary);
    background: var(--primary-soft);
  }

  .tb-btn.close:hover:not(:disabled) {
    background: #e5484d;
    color: #fff;
  }

  @media (max-width: 900px) {
    .tb-ver,
    .tb-mode {
      display: none;
    }
  }

  @media (max-width: 720px) {
    .tb-rates {
      display: none;
    }
  }

  /* ---- shell: minimal rail + content ---- */
  .shell {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: 156px minmax(0, 1fr);
    transition: grid-template-columns 0.16s ease;
  }

  .shell.collapsed {
    grid-template-columns: 56px minmax(0, 1fr);
  }

  .side {
    display: flex;
    flex-direction: column;
    background: var(--side);
    border-right: 1px solid var(--line);
    padding: 8px 8px 10px;
    gap: 8px;
    min-width: 0;
    overflow: hidden;
  }

  .collapse-btn {
    width: 32px;
    height: 32px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--muted);
    flex: none;
  }

  .collapse-btn:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .shell.collapsed .collapse-btn {
    align-self: center;
  }

  nav {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .nav-item {
    justify-content: flex-start;
    gap: 10px;
    background: transparent;
    border: none;
    color: var(--muted);
    padding: 8px 10px;
    border-radius: 999px;
    font-weight: 550;
    font-size: calc(12.5px * var(--ui-scale));
    width: 100%;
  }

  .nav-item:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .nav-item.active {
    background: var(--card-2);
    color: var(--text-strong);
  }

  .nav-item.active :global(.icon) {
    color: var(--primary);
  }

  .shell.collapsed .nav-item {
    justify-content: center;
    padding: 8px 0;
  }

  .main {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }

  /* A flex column so every view's `.page` can fill the window height (the
     dashboard stretches its grid instead of leaving a gap at the bottom). */
  .content {
    display: flex;
    flex-direction: column;
    padding: 8px 16px 16px;
    flex: 1;
    min-height: 0;
  }

  /* ---- appearance popover ---- */
  .appearance-backdrop {
    position: fixed;
    inset: 0;
    background: transparent;
    border: none;
    border-radius: 0;
    z-index: var(--z-popover);
    padding: 0;
    cursor: default;
  }

  /* The shared `button:hover` / `button:active` rules must never paint this
     click-catcher: it is the transparent layer that keeps the theme preview
     visible while the pointer is outside the panel. `.frame >` + `.backdrop`
     only beat the global `button:hover:not(:disabled)` by specificity — no
     `!important` needed. */
  .frame > button.appearance-backdrop:hover:not(:disabled),
  .frame > button.appearance-backdrop:active:not(:disabled) {
    background: transparent;
    border-color: transparent;
    transform: none;
    filter: none;
  }

  /* Native <dialog open> (implicit role=dialog, no a11y warning) with the UA
     chrome reset so it renders as a popover card. */
  .appearance {
    position: fixed;
    top: 40px;
    right: 16px;
    left: auto;
    margin: 0;
    width: 320px;
    max-width: calc(100vw - 32px);
    max-height: calc(100vh - 56px);
    overflow-y: auto;
    background: var(--card);
    color: var(--text);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-card);
    padding: 16px;
    box-shadow: var(--shadow);
    z-index: var(--z-popover-panel);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  /* ---- close confirmation ---- */
  .close-backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.45);
    border: none;
    border-radius: 0;
    z-index: var(--z-modal-backdrop);
    padding: 0;
    cursor: default;
  }

  /* The shared `button:hover` / `button:active` rules must never paint this
     click-catcher (same reason as `.appearance-backdrop`). */
  .frame > button.close-backdrop:hover:not(:disabled),
  .frame > button.close-backdrop:active:not(:disabled) {
    background: rgba(0, 0, 0, 0.45);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  .close-dialog {
    position: fixed;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    margin: 0;
    width: 420px;
    max-width: calc(100vw - 32px);
    background: var(--card);
    color: var(--text);
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-card);
    padding: 18px;
    box-shadow: var(--shadow);
    z-index: var(--z-modal);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .close-dialog h2 {
    margin: 0;
    font-size: calc(15px * var(--ui-scale));
    color: var(--text-strong);
  }

  .close-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .close-actions > button {
    flex: 1 1 auto;
  }

  .remember {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: calc(11.5px * var(--ui-scale));
    color: var(--muted);
    cursor: pointer;
    user-select: none;
  }

  .remember input {
    cursor: pointer;
  }

  .field.row {
    flex-direction: row;
    align-items: center;
  }

  .swatches {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .swatch {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    border: 2px solid transparent;
    padding: 0;
    cursor: pointer;
    position: relative;
  }

  .swatch.active {
    border-color: var(--text-strong);
    box-shadow: 0 0 0 2px var(--card) inset;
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
  }

  /* ---- toast ---- */
  .toast {
    position: fixed;
    right: 18px;
    bottom: 18px;
    max-width: 420px;
    padding: 11px 15px;
    border-radius: var(--radius-inner);
    font-size: calc(12.5px * var(--ui-scale));
    cursor: pointer;
    box-shadow: var(--shadow);
    border: none;
    background: var(--card-2);
    color: var(--text);
    z-index: var(--z-toast);
    justify-content: flex-start;
    text-align: left;
    white-space: normal;
  }

  .toast.ok { color: var(--ok); }
  .toast.err { color: var(--bad); }
  .toast.info { color: var(--primary); }

  .toast:hover,
  .toast:active {
    background: var(--card-2);
    transform: none;
  }
</style>
