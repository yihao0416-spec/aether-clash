<script lang="ts">
  import Drawer from './Drawer.svelte';
  import Flag from './Flag.svelte';
  import Icon from './Icon.svelte';
  import ServiceIcon from './ServiceIcon.svelte';
  import { store } from './store.svelte';
  import { detectCountryCode, stripFlagEmoji } from './flags';
  import { delayClass } from './format';
  import { formatSpeed } from './speedtest';
  import {
    MAX_PINNED_SERVICES,
    resolveAllServices,
    serviceHost,
    type ServiceDef,
  } from './services';

  interface Props {
    onclose: () => void;
  }

  let { onclose }: Props = $props();

  let manageMode = $state(false);
  let customLabel = $state('');
  let customUrl = $state('');

  let kernelRunning = $derived(store.kernelIsRunning());
  let outbound = $derived(store.outbound);
  let probeTarget = $derived(outbound.probe);
  let visible = $derived(store.visibleServices);
  let allServices = $derived(resolveAllServices(store.servicePrefs));
  let pinnedSet = $derived(new Set(store.pinnedServices.map((s) => s.id)));
  let hiddenSet = $derived(new Set(store.servicePrefs.hidden));
  let testingAll = $derived(
    store.serviceBatchTesting ||
      (visible.length > 0 && visible.some((s) => store.serviceTestingIds[s.id])),
  );
  let latestSpeed = $derived(store.speedTestHistory[0] ?? null);

  let exitFlagCode = $derived.by(() => {
    if (store.egress?.country_code) return store.egress.country_code.toUpperCase();
    return outbound.node ? detectCountryCode(outbound.node) : null;
  });

  let exitText = $derived.by(() => {
    if (store.egress?.ip) return store.egress.ip;
    if (outbound.node) return stripFlagEmoji(outbound.node);
    return probeTarget ?? '当前出口';
  });

  let subtitle = $derived.by(() => {
    if (manageMode) {
      return `已置顶 ${store.pinnedServices.length} / ${MAX_PINNED_SERVICES} 项到仪表盘卡片`;
    }
    if (!kernelRunning) return '内核未运行';
    if (outbound.node) return `经由 ${stripFlagEmoji(outbound.node)}`;
    return `${visible.length} 项服务`;
  });

  function statusOf(svc: ServiceDef): {
    dotCls: string;
    label: string;
    ms: number | null;
    testing: boolean;
  } {
    const testing = !!store.serviceTestingIds[svc.id];
    if (testing) {
      return { dotCls: 'probing', label: '检测中…', ms: null, testing: true };
    }
    const ms = store.serviceDelayFor(svc.id);
    if (ms === null) {
      return { dotCls: 'idle', label: '待检测', ms: null, testing: false };
    }
    if (ms < 0) {
      return { dotCls: 'bad', label: '检测失败', ms, testing: false };
    }
    return { dotCls: delayClass(ms).replace('delay-', ''), label: `${ms} ms`, ms, testing: false };
  }

  function handleProbeAll(): void {
    if (!kernelRunning || !probeTarget || testingAll) return;
    void store.probeServices(visible.map((s) => s.id));
  }

  function handleProbeOne(id: string): void {
    if (!kernelRunning || !probeTarget || store.serviceTestingIds[id]) return;
    void store.probeService(id);
  }

  function handleAddCustom(ev: SubmitEvent): void {
    ev.preventDefault();
    const ok = store.addCustomService(customLabel, customUrl);
    if (ok) {
      customLabel = '';
      customUrl = '';
    }
  }
</script>

<Drawer title="服务状态" {subtitle} {onclose}>
  {#snippet actions()}
    <div class="head-pill">
      <button
        type="button"
        class="pill-ico"
        title="上下行带宽测速（独立通道）"
        aria-label="上下行带宽测速"
        onclick={() => store.openDrawer({ kind: 'speedtest', targetKind: 'current_exit' })}
      >
        <Icon name="gauge" size={15} />
      </button>
      <button
        type="button"
        class="pill-ico"
        title="检测全部服务"
        aria-label="检测全部服务"
        disabled={!kernelRunning || !probeTarget || testingAll}
        onclick={handleProbeAll}
      >
        <Icon name={testingAll ? 'refresh' : 'zap'} size={15} class={testingAll ? 'spin' : ''} />
      </button>
      <button
        type="button"
        class="pill-ico"
        class:on={manageMode}
        title={manageMode ? '返回列表' : '管理与自定义服务'}
        aria-label={manageMode ? '返回列表' : '管理与自定义服务'}
        aria-pressed={manageMode}
        onclick={() => (manageMode = !manageMode)}
      >
        <Icon name="settings" size={15} />
      </button>
    </div>
  {/snippet}

  {#if !manageMode}
    <button
      type="button"
      class="bw-entry"
      onclick={() => store.openDrawer({ kind: 'speedtest', targetKind: 'current_exit' })}
    >
      <span class="bw-ico" aria-hidden="true">
        <Icon name="gauge" size={16} />
      </span>
      <span class="bw-main">
        <strong>上下行带宽测速</strong>
        <span class="muted small ellipsis">
          {#if latestSpeed}
            上次：↓ {formatSpeed(latestSpeed.downAvgBps, store.speedTestPrefs.unit)} · ↑ {formatSpeed(latestSpeed.upAvgBps, store.speedTestPrefs.unit)}
          {:else}
            独立通道 · 当前出口或指定节点
          {/if}
        </span>
      </span>
      <Icon name="chevron-right" size={14} />
    </button>

    {#if !kernelRunning || !probeTarget}
      <div class="svc-notice">
        <Icon name="info" size={14} />
        <span>
          {!kernelRunning
            ? '内核未运行，启动内核后可一键检测全部服务连通性。'
            : '当前没有可用的出口节点，请先在代理页选择节点。'}
        </span>
      </div>
    {/if}

    <div class="svc-list">
      {#each visible as svc, i (svc.id)}
        {@const st = statusOf(svc)}
        {@const pinned = pinnedSet.has(svc.id)}
        <button
          type="button"
          class="svc-row"
          style={`--i:${i}`}
          disabled={!kernelRunning || !probeTarget}
          title={kernelRunning ? `点击检测 ${svc.label}` : `${svc.label}（内核未运行）`}
          onclick={() => handleProbeOne(svc.id)}
        >
          <span class="svc-avatar">
            <ServiceIcon id={svc.id} size={19} />
            <span class="svc-dot {st.dotCls}" aria-hidden="true"></span>
          </span>

          <span class="svc-main">
            <span class="svc-name-row">
              <strong class="ellipsis">{svc.label}</strong>
              {#if pinned}
                <span class="svc-pin-tag">卡片</span>
              {/if}
            </span>
            <span class="svc-sub">
              {#if st.testing}
                <span class="muted ellipsis">正在检测 {serviceHost(svc.url)}…</span>
              {:else if st.ms !== null && st.ms >= 0}
                <span class="svc-exit">
                  {#if exitFlagCode}
                    <Flag code={exitFlagCode} size={13} shape="rect" />
                  {/if}
                  <span class="exit-text num ellipsis">{exitText}</span>
                </span>
              {:else if st.ms !== null && st.ms < 0}
                <span class="muted ellipsis">{serviceHost(svc.url)} · 连接超时</span>
              {:else}
                <span class="muted ellipsis">{serviceHost(svc.url)}</span>
              {/if}
            </span>
          </span>

          <span class="svc-right">
            {#if st.testing}
              <span class="muted small">检测中…</span>
            {:else if st.ms !== null && st.ms >= 0}
              <span class="svc-ms num {delayClass(st.ms)}">{st.label}</span>
            {:else if st.ms !== null && st.ms < 0}
              <span class="svc-fail">检测失败</span>
            {:else}
              <span class="svc-idle">待检测</span>
            {/if}
          </span>
        </button>
      {/each}
    </div>
  {:else}
    <div class="manage-wrap">
      <p class="hint" style="margin:0">
        最多可将 {MAX_PINNED_SERVICES} 项服务置顶到仪表盘「服务连通性」卡片，也可以添加自定义探测地址。
      </p>

      <form class="add-card" onsubmit={handleAddCustom}>
        <strong class="add-title">添加自定义服务</strong>
        <div class="add-fields">
          <input
            type="text"
            placeholder="名称（如 X / Reddit）"
            maxlength="32"
            bind:value={customLabel}
          />
          <input
            type="text"
            placeholder="https://example.com"
            bind:value={customUrl}
          />
        </div>
        <button
          type="submit"
          class="primary sm"
          disabled={!customLabel.trim() || !customUrl.trim()}
        >
          <Icon name="plus" size={13} />添加到列表
        </button>
      </form>

      <div class="manage-list">
        {#each allServices as svc (svc.id)}
          {@const pinned = pinnedSet.has(svc.id)}
          {@const isHidden = hiddenSet.has(svc.id)}
          <div class="manage-row" class:dim={isHidden}>
            <span class="manage-ico">
              <ServiceIcon id={svc.id} size={17} />
            </span>
            <div class="manage-info">
              <strong class="ellipsis">{svc.label}</strong>
              <span class="muted small ellipsis">{serviceHost(svc.url)}</span>
            </div>
            <div class="manage-actions">
              <button
                type="button"
                class="pin-btn"
                class:active={pinned}
                disabled={isHidden}
                title={pinned ? '取消置顶到卡片' : '置顶到仪表盘卡片'}
                onclick={() => store.toggleServicePin(svc.id)}
              >
                <Icon name="pin" size={12} />{pinned ? '已置顶' : '置顶'}
              </button>
              {#if !svc.builtin}
                <button
                  type="button"
                  class="round-btn sm del-btn"
                  title="删除自定义服务"
                  aria-label="删除 {svc.label}"
                  onclick={() => store.removeCustomService(svc.id)}
                >
                  <Icon name="trash" size={13} />
                </button>
              {/if}
              <label class="switch" title={isHidden ? '显示此服务' : '隐藏此服务'}>
                <input
                  type="checkbox"
                  checked={!isHidden}
                  aria-label="{isHidden ? '显示' : '隐藏'} {svc.label}"
                  onchange={() => store.toggleServiceHidden(svc.id)}
                />
                <span class="track"></span>
              </label>
            </div>
          </div>
        {/each}
      </div>

      <div class="manage-foot">
        <button type="button" class="ghost sm" onclick={() => store.resetServicePrefs()}>
          <Icon name="reset" size={13} />恢复默认列表
        </button>
      </div>
    </div>
  {/if}
</Drawer>

<style>
  .head-pill {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 3px;
    border-radius: 999px;
    background: var(--well);
    border: 1px solid var(--line);
  }

  .pill-ico {
    width: 30px;
    height: 30px;
    padding: 0;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--muted);
  }

  .pill-ico:hover:not(:disabled) {
    background: var(--card);
    color: var(--text-strong);
  }

  .pill-ico.on {
    background: var(--primary);
    color: var(--on-primary);
  }

  .pill-ico.on:hover:not(:disabled) {
    background: var(--primary);
    color: var(--on-primary);
    filter: brightness(0.95);
  }

  .bw-entry {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 11px;
    padding: 10px 12px;
    margin-bottom: 10px;
    border-radius: 14px;
    background: var(--card-2);
    border: 1px solid var(--line);
    color: var(--text);
    text-align: left;
    transition: background 0.15s ease, border-color 0.15s ease;
  }

  .bw-entry:hover:not(:disabled) {
    background: var(--card-hover);
    border-color: var(--primary-ring);
  }

  .bw-ico {
    width: 34px;
    height: 34px;
    border-radius: 11px;
    background: var(--primary-soft);
    color: var(--primary);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .bw-main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .bw-main strong {
    font-size: calc(13px * var(--ui-scale));
    font-weight: 650;
    color: var(--text-strong);
  }

  .svc-notice {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 10px;
    padding: 9px 12px;
    border-radius: 13px;
    background: var(--card-2);
    border: 1px solid var(--line);
    color: var(--muted);
    font-size: calc(12px * var(--ui-scale));
    line-height: 1.45;
  }

  .svc-list {
    display: flex;
    flex-direction: column;
  }

  .svc-row {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 12px;
    padding: 12px 10px;
    border: none;
    border-bottom: 1px solid var(--line);
    border-radius: 12px;
    background: transparent;
    color: var(--text);
    text-align: left;
    white-space: normal;
    animation: card-enter 0.22s var(--ease-spring) backwards;
    animation-delay: calc(var(--i, 0) * 18ms);
    transition: background 0.14s ease;
  }

  .svc-row:last-child {
    border-bottom: none;
  }

  .svc-row:hover:not(:disabled) {
    background: var(--card-2);
  }

  .svc-row:active:not(:disabled) {
    transform: none;
    background: var(--card-hover);
  }

  .svc-row:disabled {
    opacity: 0.72;
  }

  .svc-avatar {
    position: relative;
    width: 38px;
    height: 38px;
    border-radius: 12px;
    background: var(--card-2);
    color: var(--text-strong);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .svc-dot {
    position: absolute;
    right: -2px;
    bottom: -2px;
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--faint);
    border: 2px solid var(--card);
  }

  .svc-dot.good {
    background: var(--ok);
  }

  .svc-dot.mid {
    background: var(--warn);
  }

  .svc-dot.bad {
    background: var(--bad);
  }

  .svc-dot.probing {
    background: var(--primary);
    animation: dot-pulse 1.2s ease-out infinite;
  }

  .svc-main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .svc-name-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .svc-name-row strong {
    font-size: calc(13.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
  }

  .svc-pin-tag {
    flex: none;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--primary-soft);
    color: var(--primary);
    font-size: calc(10px * var(--ui-scale));
    font-weight: 650;
    line-height: 1.5;
  }

  .svc-sub {
    display: flex;
    align-items: center;
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.3;
    min-width: 0;
  }

  .svc-exit {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    max-width: 100%;
  }

  .exit-text {
    color: var(--ok);
    font-weight: 550;
  }

  .svc-right {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: flex-end;
    min-width: 58px;
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 600;
    white-space: nowrap;
  }

  .svc-fail {
    color: var(--bad);
    font-weight: 600;
  }

  .svc-idle {
    color: var(--muted);
    font-size: calc(12px * var(--ui-scale));
    font-weight: 500;
  }

  /* ---- customize view ---- */
  .manage-wrap {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .add-card {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px 13px;
    border-radius: 16px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .add-title {
    font-size: calc(12.5px * var(--ui-scale));
    color: var(--text-strong);
  }

  .add-fields {
    display: grid;
    grid-template-columns: 1fr 1.4fr;
    gap: 7px;
  }

  .add-fields input {
    min-width: 0;
    padding: 7px 10px;
    font-size: calc(12px * var(--ui-scale));
    background: var(--card);
  }

  .add-card button[type='submit'] {
    align-self: flex-end;
  }

  .manage-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .manage-row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 9px 11px;
    border-radius: 14px;
    background: var(--card-2);
    border: 1px solid transparent;
    transition: opacity 0.16s ease, border-color 0.16s ease;
  }

  .manage-row.dim {
    opacity: 0.55;
  }

  .manage-ico {
    width: 30px;
    height: 30px;
    border-radius: 9px;
    background: var(--card);
    color: var(--text-strong);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .manage-info {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .manage-info strong {
    font-size: calc(12.5px * var(--ui-scale));
    color: var(--text-strong);
  }

  .manage-actions {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .pin-btn {
    height: 24px;
    padding: 0 8px;
    gap: 3px;
    border: 1px solid var(--line);
    border-radius: 999px;
    background: var(--card);
    color: var(--muted);
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
  }

  .pin-btn.active {
    background: var(--primary-soft);
    border-color: var(--primary-ring);
    color: var(--primary);
  }

  .del-btn:hover:not(:disabled) {
    background: var(--bad-soft);
    color: var(--bad);
  }

  .manage-foot {
    display: flex;
    justify-content: center;
    padding-top: 2px;
  }

  :global(html[data-motion='reduced']) .svc-row,
  :global(html[data-motion='reduced']) .svc-dot.probing {
    animation: none;
  }
</style>
