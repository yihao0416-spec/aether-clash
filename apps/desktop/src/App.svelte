<script lang="ts">
  import { onMount } from 'svelte';
  import { fade, fly, scale } from 'svelte/transition';
  import { cubicOut } from 'svelte/easing';
  import { listen } from '@tauri-apps/api/event';
  import { store, ruleModeLabel, type Tab } from './lib/store.svelte';
  import { isKernelTransitioning, isProxyEngaged, kernelStatusText } from './lib/profile-lifecycle';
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
  import UpdateModal from './lib/UpdateModal.svelte';
  import KernelUpdateModal from './lib/KernelUpdateModal.svelte';
  import ConfirmModal from './lib/ConfirmModal.svelte';
  import BrandMark from './lib/BrandMark.svelte';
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
  let themeSpinKey = $state(0);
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
      if (!disposed) {
        store.startPolling();
        store.startAutoUpdateLoop();
        store.startAutoKernelUpdateLoop();
      }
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
      if (!closeBusy) {
        closeRemember = false;
        closeAsk = true;
      }
    });
    const unlistenMetadata = listen('aether://profiles-updated', () => void store.refreshProfiles());
    const unlistenTraffic = listen<api.TrafficPoint>('aether://traffic', (e) =>
      store.pushLiveTraffic(e.payload),
    );
    const unlistenState = listen('aether://state-changed', () => {
      store.syncSharedProxyState();
      void store.refreshStatus();
      void store.refreshPrefs();
    });
    return () => {
      disposed = true;
      store.stopPolling();
      store.stopAllUpdateTimers();
      store.disposeTheme();
      void unlisten.then((off) => off());
      void unlistenMetadata.then((off) => off());
      void unlistenTraffic.then((off) => off());
      void unlistenState.then((off) => off());
    };
  });

  /** Hide the window; the process keeps running in the tray. */
  async function closeToTray(): Promise<void> {
    if (closeBusy) return;
    closeBusy = true;
    try {
      if (closeRemember) await store.setPrefs({ closeAction: 'tray' });
      await api.appCloseToTray();
      closeAsk = false;
    } catch (e) {
      closeAsk = true;
      store.notify('err', `最小化到托盘失败：${e instanceof Error ? e.message : String(e)}`);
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
      await api.appQuit();
      closeAsk = false;
    } catch (e) {
      closeAsk = true;
      store.notify('err', `退出应用失败：${e instanceof Error ? e.message : String(e)}`);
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
  let kernelRunning = $derived(store.kernelIsRunning());
  let proxyEngaged = $derived(isProxyEngaged(store.status));
  let stateCls = $derived(
    proxyEngaged
      ? 'ok'
      : store.status?.kernel_state === 'failed'
        ? 'bad'
        : kernelRunning || isKernelTransitioning(store.status)
          ? 'warn'
          : 'idle',
  );
  let stateText = $derived(kernelStatusText(store.status));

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
  function onWindowKeydown(e: KeyboardEvent): void {
    if (e.key !== 'Escape') return;
    if (store.confirmDialog || store.updateModalOpen || store.kernelUpdateModalOpen) return;
    if (closeAsk) {
      if (!closeBusy) {
        e.preventDefault();
        closeAsk = false;
      }
      return;
    }
    if (store.appearanceOpen) {
      e.preventDefault();
      store.appearanceOpen = false;
    }
  }
</script>

<svelte:window onkeydown={onWindowKeydown} />

<div class="frame">
  <!-- Borderless title bar: brand, status capsule (click → traffic page) and
       window controls; everything in between is the drag region. -->
  <header class="titlebar" data-tauri-drag-region>
    <div class="tb-brand" data-tauri-drag-region>
      <BrandMark running={kernelRunning} size={20} class="tb-logo" drag />
      <span class="tb-name" data-tauri-drag-region>Aether Clash</span>
      <button
        type="button"
        class="tb-ver num"
        title={store.hasAppUpdate() ? `发现新版本 v${store.appUpdate?.latestVersion}（点击查看）` : '点击检查应用更新'}
        onclick={() => {
          store.openAppUpdateModal();
          if (!store.appUpdate || store.appUpdate.status === 'idle') {
            void store.checkAppUpdates();
          }
        }}
      >
        v{store.info?.version ?? '—'}
      </button>
    </div>

    <button
      type="button"
      class="tb-status"
      title="查看流量统计"
      aria-label="内核状态与实时速率，点击查看流量统计"
      onclick={() => store.go('traffic')}
    >
      <span class="dot {stateCls}" class:pulse={stateCls === 'ok'}></span>
      <span class="tb-state">{stateText}</span>
      {#if kernelRunning}
        <span class="tb-mode">{proxyEngaged ? ruleModeLabel(store.ruleMode) : '未开代理'}</span>
        <span class="tb-rates num">
          <span class="up"><Icon name="upload" size={10} />{formatRate(latest?.up ?? 0)}</span>
          <span class="down"><Icon name="download" size={10} />{formatRate(latest?.down ?? 0)}</span>
        </span>
      {/if}
    </button>

    {#if store.appUpdate && store.hasAppUpdate() && (!store.isAppUpdateSkipped() || store.appUpdate.status === 'downloading' || store.appUpdate.status === 'applying')}
      {@const upd = store.appUpdate}
      <button
        type="button"
        class="tb-update num"
        class:ready={upd.status === 'ready'}
        title="点击查看更新详情"
        onclick={() => store.openAppUpdateModal()}
      >
        {#if upd.status === 'ready'}
          <Icon name="check" size={11} />更新就绪 v{upd.latestVersion}
        {:else if upd.status === 'downloading'}
          <Icon name="download" size={11} />下载中 {upd.percent}%
        {:else}
          <Icon name="upload" size={11} />新版本 v{upd.latestVersion}
        {/if}
      </button>
    {/if}

    {#if (store.hasKernelUpdate() && !store.isKernelUpdateSkipped() && store.kernelUpdate) || store.kernelUpdating}
      <button
        type="button"
        class="tb-update kernel num"
        title="点击查看内核更新详情"
        onclick={() => store.openKernelUpdateModal()}
      >
        {#if store.kernelUpdating}
          <Icon name="refresh" size={11} class="spin" />更新内核中…
        {:else}
          <Icon name="chip" size={11} />内核更新 {store.kernelUpdate?.latest_version}
        {/if}
      </button>
    {/if}

    <span class="tb-spacer" data-tauri-drag-region></span>

    <button
      type="button"
      class="tb-btn theme-btn"
      title={theme.resolved === 'dark' ? '切换到浅色' : '切换到深色'}
      aria-label="切换深浅色"
      onclick={() => {
        themeSpinKey += 1;
        store.toggleTheme();
      }}
    >
      {#key themeSpinKey}
        <span class="tb-ico-flip" class:pop={themeSpinKey > 0}>
          <Icon name={theme.resolved === 'dark' ? 'sun' : 'moon'} size={14} />
        </span>
      {/key}
    </button>
    <span class="tb-sep" aria-hidden="true"></span>
    <button
      type="button"
      class="tb-btn float-btn {store.prefs?.floating_enabled ? 'on' : ''}"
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
      class="tb-btn pin-btn {pinned ? 'on' : ''}"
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
            {#if item.id === 'settings' && ((store.hasAppUpdate() && !store.isAppUpdateSkipped()) || (store.hasKernelUpdate() && !store.isKernelUpdateSkipped()))}
              <span class="nav-dot" aria-label="有新版本"></span>
            {/if}
          </button>
        {/each}
      </nav>
    </aside>

    <div class="main">
      <main class="content scroll" bind:this={contentEl}>
        {#key store.tab}
          <div class="page-stage">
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
          </div>
        {/key}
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
    <dialog
      class="appearance"
      open
      aria-label="外观设置"
      in:fly={{ y: -10, duration: 220, easing: cubicOut }}
      out:fade={{ duration: 130 }}
    >
      <div class="row appearance-head">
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
      tabindex="-1"
      transition:fade={{ duration: 160 }}
      onclick={() => {
        if (!closeBusy) closeAsk = false;
      }}
    ></button>
    <div
      class="close-dialog"
      role="dialog"
      aria-modal="true"
      aria-label="关闭 Aether Clash"
      tabindex="-1"
      in:scale={{ start: 0.94, duration: 200, easing: cubicOut }}
      out:fade={{ duration: 130 }}
    >
      <button
        type="button"
        class="close-x"
        title="关闭（Esc）"
        aria-label="取消关闭"
        disabled={closeBusy}
        onclick={() => (closeAsk = false)}
      >
        <Icon name="close" size={15} />
      </button>
      <div class="close-hero">
        <span class="close-ico" aria-hidden="true">
          <Icon name="power" size={19} stroke={2} />
        </span>
        <div class="close-titles">
          <h2>关闭 Aether Clash</h2>
          <p class="muted small">最小化到托盘会保持后台运行；直接退出会还原系统代理并停止内核。</p>
        </div>
      </div>
      <div class="remember-row">
        <div class="remember-text">
          <strong>记住选择，下次不再提示</strong>
          <span class="faint small">可在「设置 → 启动与系统代理」中修改</span>
        </div>
        <label class="switch" aria-label="记住我的选择，不再提示">
          <input type="checkbox" bind:checked={closeRemember} />
          <span class="track"></span>
        </label>
      </div>
      <div class="close-actions">
        <button type="button" class="pill-cancel" disabled={closeBusy} onclick={() => (closeAsk = false)}>
          取消
        </button>
        <button type="button" class="pill-danger" disabled={closeBusy} onclick={quitApp}>
          <Icon name="power" size={14} />直接退出
        </button>
        <button type="button" class="pill-primary" disabled={closeBusy} onclick={closeToTray}>
          <Icon name="minimize" size={14} />最小化到托盘
        </button>
      </div>
    </div>
  {/if}

  {#if store.updateModalOpen}
    <UpdateModal />
  {/if}

  {#if store.kernelUpdateModalOpen}
    <KernelUpdateModal />
  {/if}

  {#if store.confirmDialog}
    <ConfirmModal />
  {/if}

  {#if store.toast}
    {#key store.toast.id}
      <div
        class="toast {store.toast.kind}"
        role={store.toast.kind === 'err' ? 'alert' : 'status'}
        aria-live="polite"
        in:fly={{ y: 20, duration: 260, easing: cubicOut }}
        out:fly={{ y: 14, duration: 180, easing: cubicOut }}
        onpointerenter={() => store.pauseToast()}
        onpointerleave={() => store.resumeToast()}
      >
        <span class="toast-ico" aria-hidden="true">
          <Icon name={store.toast.kind === 'err' ? 'alert' : store.toast.kind === 'ok' ? 'check' : 'info'} size={15} />
        </span>
        <div class="toast-body">
          <span class="toast-text">{store.toast.text}</span>
          {#if store.toast.detail}
            <span class="toast-detail">{store.toast.detail}</span>
          {/if}
          {#if store.toast.badges?.length}
            <div class="toast-badges">
              {#each store.toast.badges as b, i (i)}
                <span class="badge small {b.ok ? 'soft-ok' : 'soft-bad'}" title={b.title}>
                  <Icon name={b.ok ? 'check' : 'x'} size={9} />{b.label}
                </span>
              {/each}
            </div>
          {/if}
        </div>
        <button
          type="button"
          class="toast-close"
          title="关闭"
          aria-label="关闭提示"
          onclick={() => store.dismissToast()}
        >
          <Icon name="x" size={13} />
        </button>
        <span
          class="toast-bar"
          style={`animation-duration:${store.toast.durationMs}ms`}
          aria-hidden="true"
        ></span>
      </div>
    {/key}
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
    height: 38px;
    flex: none;
    display: flex;
    align-items: center;
    background: var(--bg);
    padding: 0 6px 0 12px;
    gap: 5px;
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

  .tb-brand :global(.tb-logo) {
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
    padding: 2px 6px;
    border: none;
    border-radius: 999px;
    background: transparent;
  }

  .tb-ver:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .tb-update {
    flex: none;
    height: 24px;
    margin-left: 6px;
    padding: 0 9px;
    gap: 4px;
    border: 1px solid var(--primary-ring);
    border-radius: 999px;
    background: var(--primary-soft);
    color: var(--primary);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 650;
    animation: tb-pill-in 0.22s var(--ease-bounce) backwards;
  }

  .tb-update.kernel {
    border-color: color-mix(in srgb, var(--primary-ring) 85%, transparent);
    background: color-mix(in srgb, var(--primary-soft) 78%, var(--card));
  }

  @keyframes tb-pill-in {
    from {
      opacity: 0;
      transform: scale(0.88);
    }
    to {
      opacity: 1;
      transform: none;
    }
  }

  :global(html[data-motion='reduced']) .tb-update {
    animation: none;
  }

  .tb-update:hover:not(:disabled) {
    background: var(--primary);
    color: var(--on-primary);
    border-color: transparent;
  }

  .tb-update.ready {
    border-color: color-mix(in srgb, var(--ok) 45%, transparent);
    background: var(--ok-soft);
    color: var(--ok);
  }

  .tb-update.ready:hover:not(:disabled) {
    background: var(--ok);
    color: var(--ok-ink);
  }

  .nav-dot {
    width: 6px;
    height: 6px;
    border-radius: 999px;
    background: var(--primary);
    margin-left: auto;
    flex: none;
    animation: dot-pulse 2.2s ease-out infinite;
  }

  .shell.collapsed .nav-dot {
    position: absolute;
    top: 7px;
    right: 10px;
    margin-left: 0;
  }

  /* Status capsule: kernel state · outbound mode · live rates (click → 流量统计). */
  .tb-status {
    flex: none;
    height: 24px;
    margin-left: 10px;
    padding: 0 11px;
    gap: 7px;
    border: 1px solid var(--line);
    border-radius: 999px;
    background: color-mix(in srgb, var(--card) 82%, transparent);
    color: var(--muted);
    font-size: calc(11px * var(--ui-scale));
    font-weight: 600;
  }

  .tb-status:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
    transform: translateY(-0.5px);
  }

  .tb-status:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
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
    margin: 0 5px;
    background: var(--line);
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
    flex: none;
  }

  .tb-btn:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .tb-btn:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
    color: var(--text-strong);
  }

  .tb-btn.on {
    color: var(--primary);
    background: var(--primary-soft);
  }

  .tb-ico-flip {
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .tb-ico-flip.pop {
    animation: theme-morph 0.42s var(--ease-bounce);
  }

  @keyframes theme-morph {
    0% { transform: rotate(-90deg) scale(0.6); opacity: 0.4; }
    100% { transform: rotate(0deg) scale(1); opacity: 1; }
  }

  .pin-btn :global(.icon) {
    transition: transform 0.24s var(--ease-bounce);
  }

  .pin-btn.on :global(.icon) {
    transform: rotate(-32deg) translateY(-0.5px);
  }

  .float-btn.on {
    animation: float-halo 2.6s ease-out infinite;
  }

  @keyframes float-halo {
    0% { box-shadow: 0 0 0 0 color-mix(in srgb, var(--primary) 34%, transparent); }
    70% { box-shadow: 0 0 0 5px color-mix(in srgb, var(--primary) 0%, transparent); }
    100% { box-shadow: 0 0 0 0 color-mix(in srgb, var(--primary) 0%, transparent); }
  }

  .tb-btn.close:hover:not(:disabled) {
    background: #e5484d;
    color: #fff;
  }

  .tb-btn.close:active:not(:disabled) {
    transform: none;
    background: #c93b40;
    color: #fff;
  }

  @media (max-width: 1140px) {
    .tb-ver {
      display: none;
    }

    .tb-status {
      padding: 0 7px;
    }

    .tb-update {
      padding: 0 8px;
    }
  }

  @media (max-width: 1040px) {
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
    position: relative;
    justify-content: flex-start;
    gap: 10px;
    background: transparent;
    border: none;
    color: var(--muted);
    padding: 9px 11px;
    border-radius: 12px;
    font-weight: 550;
    font-size: calc(12.5px * var(--ui-scale));
    width: 100%;
  }

  .nav-item:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text);
  }

  .nav-item:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
    color: var(--text-strong);
  }

  .nav-item.active {
    background: var(--card-2);
    color: var(--text-strong);
  }

  .nav-item.active::before {
    content: '';
    position: absolute;
    left: 2px;
    top: 50%;
    transform: translateY(-50%);
    width: 3px;
    height: 16px;
    border-radius: 999px;
    background: var(--primary);
    animation: nav-pill-in 0.24s var(--ease-bounce) both;
  }

  @keyframes nav-pill-in {
    from {
      opacity: 0;
      transform: translateY(-50%) scaleY(0.35);
    }
    to {
      opacity: 1;
      transform: translateY(-50%) scaleY(1);
    }
  }

  .nav-item:hover:not(:disabled) :global(.icon) {
    transform: scale(1.08);
  }

  .nav-item :global(.icon) {
    transition: transform 0.18s var(--ease-bounce), color 0.14s ease;
  }

  :global(html[data-theme='light']) .nav-item.active {
    background: var(--card);
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.05);
  }

  .nav-item.active :global(.icon) {
    color: var(--primary);
  }

  .shell.collapsed .nav-item {
    justify-content: center;
    padding: 8px 0;
  }

  .shell.collapsed .nav-item.active::before {
    left: 0;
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

  .page-stage {
    display: flex;
    flex-direction: column;
    flex: 1 0 auto;
    width: 100%;
    animation: page-in 0.2s var(--ease-spring) backwards;
  }

  @keyframes page-in {
    from {
      opacity: 0;
      transform: translateY(6px);
    }
    to {
      opacity: 1;
      transform: none;
    }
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
    scrollbar-gutter: stable;
    background: color-mix(in srgb, var(--card) 92%, transparent);
    backdrop-filter: blur(18px) saturate(1.2);
    color: var(--text);
    border: 1px solid var(--line-strong);
    border-radius: 20px;
    padding: 16px;
    box-shadow: var(--shadow);
    z-index: var(--z-popover-panel);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .appearance-head {
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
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
    background: rgba(8, 10, 18, 0.52);
    backdrop-filter: blur(5px);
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
    background: rgba(8, 10, 18, 0.52);
    border-color: transparent;
    transform: none;
    filter: none;
  }

  :global(html[data-theme='light']) .close-backdrop,
  :global(html[data-theme='light']) .frame > button.close-backdrop:hover:not(:disabled),
  :global(html[data-theme='light']) .frame > button.close-backdrop:active:not(:disabled) {
    background: rgba(20, 26, 48, 0.28);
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
    width: min(432px, calc(100vw - 32px));
    background: color-mix(in srgb, var(--card) 94%, transparent);
    backdrop-filter: blur(18px) saturate(1.2);
    color: var(--text);
    border: 1px solid var(--line-strong);
    border-radius: 22px;
    padding: 20px 20px 18px;
    box-shadow: var(--shadow);
    z-index: var(--z-modal);
    display: flex;
    flex-direction: column;
    gap: 14px;
    outline: none;
  }

  .close-x {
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

  .close-x:hover:not(:disabled) {
    background: var(--card-hover);
    color: var(--text);
  }

  .close-hero {
    display: flex;
    align-items: center;
    gap: 12px;
    padding-right: 34px;
  }

  .close-ico {
    width: 42px;
    height: 42px;
    border-radius: 14px;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--primary-soft);
    color: var(--primary);
  }

  .close-titles {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .close-titles h2 {
    margin: 0;
    font-size: calc(15.5px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  .close-titles p {
    margin: 0;
    line-height: 1.45;
  }

  .remember-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 12px;
    border-radius: 14px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .remember-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .remember-text strong {
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text);
  }

  .close-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    flex-wrap: wrap;
    padding-top: 2px;
  }

  .close-actions .pill-cancel,
  .close-actions .pill-danger,
  .close-actions .pill-primary {
    height: 36px;
    padding: 0 15px;
    border: none;
    border-radius: 999px;
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
  }

  .close-actions .pill-cancel {
    background: var(--card-2);
    color: var(--text);
    margin-right: auto;
  }

  .close-actions .pill-cancel:hover:not(:disabled) {
    background: var(--card-hover);
  }

  .close-actions .pill-danger {
    background: var(--bad-soft);
    color: var(--bad);
  }

  .close-actions .pill-danger:hover:not(:disabled) {
    background: #e5484d;
    color: #ffffff;
  }

  .close-actions .pill-primary {
    background: var(--primary);
    color: var(--on-primary);
  }

  .close-actions .pill-primary:hover:not(:disabled) {
    background: var(--primary-container);
    color: var(--on-primary-container);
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
  }

  /* ---- floating toast ---- */
  .toast {
    --toast-tone: var(--primary);
    position: fixed;
    right: 20px;
    bottom: 20px;
    min-width: 240px;
    max-width: min(440px, calc(100vw - 40px));
    max-height: min(210px, calc(100vh - 80px));
    padding: 11px 12px 13px;
    border-radius: 16px;
    font-size: calc(12.5px * var(--ui-scale));
    box-shadow: 0 16px 38px rgba(0, 0, 0, 0.22), 0 2px 8px rgba(0, 0, 0, 0.12);
    border: 1px solid color-mix(in srgb, var(--toast-tone) 26%, var(--line-strong));
    background: color-mix(in srgb, var(--card) 86%, transparent);
    backdrop-filter: blur(18px) saturate(1.25);
    color: var(--text);
    z-index: var(--z-toast);
    display: flex;
    align-items: flex-start;
    gap: 10px;
    overflow: hidden;
  }

  .toast.ok { --toast-tone: var(--ok); }
  .toast.err { --toast-tone: var(--bad); }
  .toast.info { --toast-tone: var(--primary); }

  .toast-ico {
    width: 26px;
    height: 26px;
    border-radius: 999px;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in srgb, var(--toast-tone) 15%, transparent);
    color: var(--toast-tone);
  }

  .toast-body {
    flex: 1;
    min-width: 0;
    max-height: 100%;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    gap: 3px;
    padding-top: 2px;
  }

  .toast-text {
    font-weight: 600;
    line-height: 1.38;
    color: var(--text-strong);
    max-height: 76px;
    overflow-y: auto;
    overflow-wrap: anywhere;
    word-break: break-word;
    scrollbar-width: thin;
  }

  .toast-detail {
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.4;
    color: var(--muted);
    max-height: 84px;
    overflow-y: auto;
    overflow-wrap: anywhere;
    word-break: break-word;
    scrollbar-width: thin;
  }

  .toast-badges {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 3px;
  }

  .toast-close {
    width: 22px;
    height: 22px;
    padding: 0;
    flex: none;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--muted);
  }

  .toast-close:hover:not(:disabled) {
    background: var(--card-2);
    color: var(--text-strong);
  }

  .toast-bar {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: 2.5px;
    background: var(--toast-tone);
    opacity: 0.72;
    transform-origin: left center;
    animation: toast-bar linear forwards;
  }

  .toast:hover .toast-bar {
    animation-play-state: paused;
  }

  @keyframes toast-bar {
    from { transform: scaleX(1); }
    to { transform: scaleX(0); }
  }
</style>
