<script lang="ts">
  import { onMount } from 'svelte';
  import Drawer from './Drawer.svelte';
  import Flag from './Flag.svelte';
  import Icon from './Icon.svelte';
  import { store } from './store.svelte';
  import { detectCountryCode, stripFlagEmoji } from './flags';
  import { formatAgo, formatBytes, scrubIndex } from './format';
  import { standaloneNodeNames } from './outbound';
  import {
    formatSecondarySpeed,
    formatSpeed,
    isSpeedTestRunning,
    speedCurve,
    speedTestPhaseLabel,
    splitSpeed,
    validateSpeedTestUrl,
    type SpeedTestHistoryItem,
  } from './speedtest';
  import type { SpeedTestRequest } from './ipc';

  interface Props {
    targetKind?: 'current_exit' | 'node' | 'direct';
    nodeName?: string | null;
    profileId?: string | null;
    onclose: () => void;
  }

  let { targetKind = 'current_exit', nodeName = null, profileId = null, onclose }: Props = $props();

  let settingsOpen = $state(false);
  let selectedTarget = $state<'current_exit' | 'node' | 'direct'>('current_exit');
  let selectedNode = $state<string>('');
  let selectedProfileId = $state<string | null>(null);
  let nodeQuery = $state('');
  let chartTab = $state<'download' | 'upload'>('download');
  let hoverIdx = $state<number | null>(null);
  let formError = $state<string | null>(null);

  // Sync incoming trigger props whenever the drawer is opened with a new node/mode.
  $effect(() => {
    selectedTarget = targetKind;
    selectedNode = nodeName ?? '';
    selectedProfileId = profileId ?? null;
    if (targetKind === 'node' && nodeName) {
      nodeQuery = '';
    }
  });

  let snap = $derived(store.speedTest);
  let prefs = $derived(store.speedTestPrefs);
  let running = $derived(isSpeedTestRunning(snap?.status));
  let kernelRunning = $derived(store.kernelIsRunning());
  let outbound = $derived(store.outbound);
  let allNodes = $derived(standaloneNodeNames(store.proxyCatalog, ''));
  let filteredNodes = $derived.by(() => {
    const q = nodeQuery.trim().toLowerCase();
    if (!q) return allNodes.slice(0, 60);
    return allNodes.filter((n) => n.toLowerCase().includes(q)).slice(0, 60);
  });

  let activeProfileId = $derived(
    selectedProfileId ??
      (kernelRunning ? null : store.proxyPreviewId) ??
      store.profiles.find((p) => p.meta.active)?.meta.id ??
      null,
  );

  // Auto-follow the active waveform phase while a test is running.
  $effect(() => {
    if (snap?.status === 'download') {
      chartTab = 'download';
      hoverIdx = null;
    } else if (snap?.status === 'upload') {
      chartTab = 'upload';
      hoverIdx = null;
    }
  });

  let currentExitNode = $derived(outbound.node ?? null);
  let currentExitFlag = $derived.by(() => {
    if (store.egress?.country_code) return store.egress.country_code.toUpperCase();
    return currentExitNode ? detectCountryCode(currentExitNode) : null;
  });

  let targetFlag = $derived(selectedNode ? detectCountryCode(selectedNode) : null);

  let subtitle = $derived.by(() => {
    if (running) return speedTestPhaseLabel(snap?.status);
    if (snap?.physical_interface && snap.status === 'done') {
      return `独立通道 · 已绕过 TUN（${snap.physical_interface}）`;
    }
    return '独立通道 · 不影响当前连接与流量统计';
  });

  let canStart = $derived.by(() => {
    if (running) return false;
    if (selectedTarget === 'current_exit') return kernelRunning && !!currentExitNode;
    if (selectedTarget === 'node') return !!selectedNode.trim();
    return true;
  });

  let phaseStep = $derived.by(() => {
    switch (snap?.status) {
      case 'preparing':
        return 0;
      case 'ping':
        return 1;
      case 'download':
        return 2;
      case 'upload':
        return 3;
      case 'done':
        return 4;
      default:
        return -1;
    }
  });

  let maxDurationMs = $derived(prefs.preset === 'standard' ? 8000 : 5000);
  let downCurve = $derived(speedCurve(snap?.down_samples ?? [], maxDurationMs));
  let upCurve = $derived(speedCurve(snap?.up_samples ?? [], maxDurationMs));
  let activeCurve = $derived(chartTab === 'download' ? downCurve : upCurve);

  let hoverPoint = $derived(
    hoverIdx !== null && activeCurve.coords[hoverIdx] ? activeCurve.coords[hoverIdx] : null,
  );

  let shownDownBps = $derived(
    snap
      ? snap.status === 'download'
        ? snap.down_current_bps
        : snap.down_avg_bps
      : null,
  );
  let shownUpBps = $derived(
    snap
      ? snap.status === 'upload'
        ? snap.up_current_bps
        : snap.up_avg_bps
      : null,
  );
  let downSplit = $derived(splitSpeed(shownDownBps, prefs.unit));
  let upSplit = $derived(splitSpeed(shownUpBps, prefs.unit));

  async function handleStart(): Promise<void> {
    if (running || !canStart) return;
    formError = null;
    if (prefs.endpointKind === 'custom') {
      if (!validateSpeedTestUrl(prefs.customDownUrl)) {
        formError = '请先在右上角设置有效的自定义下行测速地址（http/https）';
        settingsOpen = true;
        return;
      }
      if (prefs.customUpUrl.trim() && !validateSpeedTestUrl(prefs.customUpUrl)) {
        formError = '自定义上行测速地址格式无效（http/https）';
        settingsOpen = true;
        return;
      }
    }
    const target: SpeedTestRequest['target'] =
      selectedTarget === 'current_exit'
        ? { kind: 'current_exit', resolved_node: currentExitNode }
        : selectedTarget === 'node'
          ? { kind: 'node', name: selectedNode.trim(), profile_id: activeProfileId }
          : { kind: 'direct' };

    const req: SpeedTestRequest = {
      target,
      preset: prefs.preset,
      threads: prefs.threads,
      endpoint_kind: prefs.endpointKind,
      custom_down_url: prefs.endpointKind === 'custom' ? prefs.customDownUrl.trim() : null,
      custom_up_url:
        prefs.endpointKind === 'custom' && prefs.customUpUrl.trim()
          ? prefs.customUpUrl.trim()
          : null,
    };
    hoverIdx = null;
    await store.startSpeedTest(req);
  }

  function handleStop(): void {
    void store.cancelSpeedTest();
  }

  function pickHistory(item: SpeedTestHistoryItem): void {
    if (running) return;
    if (item.targetKind === 'node') {
      selectedTarget = 'node';
      selectedNode = item.targetName;
    } else if (item.targetKind === 'direct') {
      selectedTarget = 'direct';
    } else {
      selectedTarget = 'current_exit';
    }
  }

  onMount(() => {
    void store.refreshSpeedTestStatus();
  });
</script>

<Drawer title="带宽测速" {subtitle} {onclose}>
  {#snippet actions()}
    <button
      type="button"
      class={settingsOpen ? 'on' : ''}
      title={settingsOpen ? '收起测速设置' : '测速源与单位设置'}
      aria-label="测速源与单位设置"
      aria-pressed={settingsOpen}
      onclick={() => (settingsOpen = !settingsOpen)}
    >
      <Icon name="settings" size={15} />
    </button>
  {/snippet}

  {#if settingsOpen}
    <section class="st-settings">
      <div class="st-set-row">
        <span class="st-label">速率单位</span>
        <div class="seg sm" role="group" aria-label="速率单位">
          <button
            type="button"
            class={prefs.unit === 'MBps' ? 'active' : ''}
            onclick={() => store.setSpeedTestPrefs({ unit: 'MBps' })}
          >
            MB/s
          </button>
          <button
            type="button"
            class={prefs.unit === 'Mbps' ? 'active' : ''}
            onclick={() => store.setSpeedTestPrefs({ unit: 'Mbps' })}
          >
            Mbps
          </button>
        </div>
      </div>

      <div class="st-set-row">
        <span class="st-label">测速源</span>
        <div class="seg sm" role="group" aria-label="测速源">
          <button
            type="button"
            class={prefs.endpointKind === 'cloudflare' ? 'active' : ''}
            onclick={() => {
              formError = null;
              store.setSpeedTestPrefs({ endpointKind: 'cloudflare' });
            }}
          >
            Cloudflare
          </button>
          <button
            type="button"
            class={prefs.endpointKind === 'custom' ? 'active' : ''}
            onclick={() => store.setSpeedTestPrefs({ endpointKind: 'custom' })}
          >
            自定义
          </button>
        </div>
      </div>

      {#if prefs.endpointKind === 'custom'}
        <div class="st-custom-fields">
          <input
            type="text"
            placeholder="下行地址（必填，https://…）"
            aria-label="自定义下行测速地址"
            value={prefs.customDownUrl}
            oninput={(e) => {
              formError = null;
              store.setSpeedTestPrefs({ customDownUrl: (e.currentTarget as HTMLInputElement).value });
            }}
          />
          <input
            type="text"
            placeholder="上行地址（可选，留空仅测下行）"
            aria-label="自定义上行测速地址"
            value={prefs.customUpUrl}
            oninput={(e) => {
              formError = null;
              store.setSpeedTestPrefs({ customUpUrl: (e.currentTarget as HTMLInputElement).value });
            }}
          />
        </div>
      {/if}
    </section>
  {/if}

  <!-- Target selector -->
  <section class="st-card">
    <div class="seg sm" role="group" aria-label="测速对象">
      <button
        type="button"
        disabled={running}
        class={selectedTarget === 'current_exit' ? 'active' : ''}
        onclick={() => (selectedTarget = 'current_exit')}
      >
        当前出口
      </button>
      <button
        type="button"
        disabled={running}
        class={selectedTarget === 'node' ? 'active' : ''}
        onclick={() => (selectedTarget = 'node')}
      >
        指定节点
      </button>
      <button
        type="button"
        disabled={running}
        class={selectedTarget === 'direct' ? 'active' : ''}
        onclick={() => (selectedTarget = 'direct')}
      >
        本地直连
      </button>
    </div>

    {#if selectedTarget === 'current_exit'}
      <div class="st-target-info">
        {#if kernelRunning && currentExitNode}
          <span class="st-target-main">
            {#if currentExitFlag}
              <Flag code={currentExitFlag} size={15} shape="rect" />
            {/if}
            <strong class="ellipsis" title={currentExitNode}>{stripFlagEmoji(currentExitNode)}</strong>
          </span>
          <span class="badge soft-accent tiny">独立通道</span>
        {:else}
          <span class="muted small">当前内核未运行或无活跃出口，可启动内核或切换为「指定节点 / 本地直连」。</span>
        {/if}
      </div>
    {:else if selectedTarget === 'node'}
      <div class="st-node-picker">
        {#if selectedNode}
          <div class="st-selected-node">
            {#if targetFlag}
              <Flag code={targetFlag} size={14} shape="rect" />
            {/if}
            <span class="ellipsis" title={selectedNode}>{stripFlagEmoji(selectedNode)}</span>
            <span class="spacer"></span>
            <span class="badge soft-accent tiny">已选</span>
          </div>
        {/if}
        <div class="st-search">
          <Icon name="search" size={13} />
          <input
            type="text"
            placeholder="搜索节点名称…"
            disabled={running}
            bind:value={nodeQuery}
            aria-label="搜索测速节点"
          />
          {#if nodeQuery}
            <button
              type="button"
              class="round-btn xs"
              title="清空搜索"
              aria-label="清空搜索"
              onclick={() => (nodeQuery = '')}
            >
              <Icon name="x" size={11} />
            </button>
          {/if}
        </div>
        {#if filteredNodes.length}
          <div class="st-node-list scroll">
            {#each filteredNodes as name (name)}
              {@const code = detectCountryCode(name)}
              <button
                type="button"
                class="st-node-opt"
                class:active={selectedNode === name}
                disabled={running}
                onclick={() => (selectedNode = name)}
              >
                {#if code}
                  <Flag {code} size={13} shape="rect" />
                {/if}
                <span class="ellipsis">{stripFlagEmoji(name)}</span>
                {#if selectedNode === name}
                  <Icon name="check" size={12} />
                {/if}
              </button>
            {/each}
          </div>
        {:else}
          <span class="muted small">未找到可用节点，请先加载订阅。</span>
        {/if}
      </div>
    {:else}
      <div class="st-target-info">
        <span class="muted small">绕过代理直连测速源，用于对比本地宽带上限。</span>
      </div>
    {/if}

    <div class="st-opts">
      <div class="st-opt-group">
        <span class="faint small">档位</span>
        <div class="seg xs" role="group" aria-label="流量档位">
          <button
            type="button"
            disabled={running}
            class={prefs.preset === 'light' ? 'active' : ''}
            title="最多约 5s / 下行 30 MB + 上行 15 MB"
            onclick={() => store.setSpeedTestPrefs({ preset: 'light' })}
          >
            轻量 ≤45MB
          </button>
          <button
            type="button"
            disabled={running}
            class={prefs.preset === 'standard' ? 'active' : ''}
            title="最多约 8s / 下行 100 MB + 上行 50 MB"
            onclick={() => store.setSpeedTestPrefs({ preset: 'standard' })}
          >
            标准 ≤150MB
          </button>
        </div>
      </div>

      <div class="st-opt-group">
        <span class="faint small">并发</span>
        <div class="seg xs" role="group" aria-label="并发模式">
          <button
            type="button"
            disabled={running}
            class={prefs.threads === 'multi' ? 'active' : ''}
            onclick={() => store.setSpeedTestPrefs({ threads: 'multi' })}
          >
            多线程
          </button>
          <button
            type="button"
            disabled={running}
            class={prefs.threads === 'single' ? 'active' : ''}
            onclick={() => store.setSpeedTestPrefs({ threads: 'single' })}
          >
            单线程
          </button>
        </div>
      </div>
    </div>
  </section>

  <!-- Result & Live Waveform Hero -->
  <section class="st-hero">
    <div class="st-phases" aria-label="测速阶段">
      {#each [['ping', '延迟'], ['download', '下行'], ['upload', '上行']] as [id, label], idx (id)}
        <span
          class="st-phase"
          class:active={snap?.status === id}
          class:done={phaseStep > idx + 1}
        >
          <span class="st-phase-dot"></span>{label}
        </span>
      {/each}
      <span class="spacer"></span>
      <span class="muted small num">{snap ? `${snap.progress}%` : '—'}</span>
    </div>

    <div class="st-progress" aria-hidden="true">
      <div
        class="st-progress-fill"
        class:up={snap?.status === 'upload'}
        style={`width:${snap?.progress ?? 0}%`}
      ></div>
    </div>

    <div class="st-metrics num">
      <div class="st-metric">
        <span class="faint small">延迟 / 抖动</span>
        <strong class="st-val">
          {snap?.ping_ms != null ? `${Math.round(snap.ping_ms)}` : '—'}
          {#if snap?.ping_ms != null}<small>ms</small>{/if}
        </strong>
        <span class="muted tiny">
          {snap?.jitter_ms != null ? `抖动 ${snap.jitter_ms.toFixed(1)} ms` : '等待探测'}
        </span>
      </div>

      <div class="st-metric" class:highlight={snap?.status === 'download'}>
        <span class="faint small">
          <Icon name="download" size={11} />下行{snap?.status === 'download' ? '实时' : '均值'}
        </span>
        <strong class="st-val down">
          {downSplit.value}
          {#if downSplit.unit}<small>{downSplit.unit}</small>{/if}
        </strong>
        <span class="muted tiny">
          {#if (snap?.down_bytes ?? 0) > 0}
            {formatSecondarySpeed(shownDownBps, prefs.unit)} · 峰 {formatSpeed(snap?.down_peak_bps, prefs.unit)}
          {:else}
            —
          {/if}
        </span>
      </div>

      <div class="st-metric" class:highlight={snap?.status === 'upload'}>
        <span class="faint small">
          <Icon name="upload" size={11} />上行{snap?.status === 'upload' ? '实时' : '均值'}
        </span>
        <strong class="st-val up">
          {upSplit.value}
          {#if upSplit.unit}<small>{upSplit.unit}</small>{/if}
        </strong>
        <span class="muted tiny">
          {#if (snap?.up_bytes ?? 0) > 0}
            {formatSecondarySpeed(shownUpBps, prefs.unit)} · 峰 {formatSpeed(snap?.up_peak_bps, prefs.unit)}
          {:else}
            —
          {/if}
        </span>
      </div>
    </div>

    <div class="st-chart-head">
      <div class="st-chart-tabs" role="tablist" aria-label="速率曲线">
        <button
          type="button"
          role="tab"
          aria-selected={chartTab === 'download'}
          class={chartTab === 'download' ? 'active down' : ''}
          onclick={() => {
            chartTab = 'download';
            hoverIdx = null;
          }}
        >
          下行曲线
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={chartTab === 'upload'}
          class={chartTab === 'upload' ? 'active up' : ''}
          onclick={() => {
            chartTab = 'upload';
            hoverIdx = null;
          }}
        >
          上行曲线
        </button>
      </div>
      <span class="muted tiny num">
        {#if hoverPoint}
          {(hoverPoint.elapsedMs / 1000).toFixed(1)}s · {formatSpeed(hoverPoint.bps, prefs.unit)}
        {:else if activeCurve.peakBps > 0}
          峰值 {formatSpeed(activeCurve.peakBps, prefs.unit)}
        {:else}
          {snap?.endpoint_label ?? (prefs.endpointKind === 'cloudflare' ? 'Cloudflare' : '自定义源')}
        {/if}
      </span>
    </div>

    <div
      class="st-chart"
      role="presentation"
      onpointermove={(e) => (hoverIdx = scrubIndex(e, activeCurve.coords.length))}
      onpointerleave={() => (hoverIdx = null)}
    >
      <svg viewBox="0 0 100 44" preserveAspectRatio="none" aria-hidden="true">
        <defs>
          <linearGradient id="stDownGrad" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="var(--ok)" stop-opacity="0.28" />
            <stop offset="100%" stop-color="var(--ok)" stop-opacity="0.01" />
          </linearGradient>
          <linearGradient id="stUpGrad" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="var(--primary)" stop-opacity="0.28" />
            <stop offset="100%" stop-color="var(--primary)" stop-opacity="0.01" />
          </linearGradient>
        </defs>
        <line x1="0" y1="42" x2="100" y2="42" stroke="var(--line)" stroke-width="0.6" vector-effect="non-scaling-stroke" />
        {#if activeCurve.line}
          <path
            d={activeCurve.area}
            fill={chartTab === 'download' ? 'url(#stDownGrad)' : 'url(#stUpGrad)'}
          />
          <path
            d={activeCurve.line}
            fill="none"
            stroke={chartTab === 'download' ? 'var(--ok)' : 'var(--primary)'}
            stroke-width="2"
            stroke-linecap="round"
            vector-effect="non-scaling-stroke"
          />
          {#if hoverPoint}
            <line
              x1={hoverPoint.x}
              y1="2"
              x2={hoverPoint.x}
              y2="42"
              stroke="var(--line-strong)"
              stroke-width="1"
              stroke-dasharray="2 2"
              vector-effect="non-scaling-stroke"
            />
          {/if}
        {/if}
      </svg>
      {#if !activeCurve.line}
        <span class="st-chart-empty faint small">点击下方按钮开始真实上下行测速</span>
      {/if}
    </div>

    <div class="st-foot num">
      <span class="muted tiny">
        本次消耗：↓ {formatBytes(snap?.down_bytes ?? 0)} · ↑ {formatBytes(snap?.up_bytes ?? 0)} · 合计 {formatBytes(snap?.total_bytes ?? 0)}
      </span>
      {#if snap?.physical_interface}
        <span class="badge soft-ok tiny">物理网卡 {snap.physical_interface}</span>
      {/if}
    </div>

    {#if snap?.upload_skipped_reason}
      <p class="st-note muted small">{snap.upload_skipped_reason}</p>
    {/if}
    {#if formError || (snap?.status === 'error' && snap.error)}
      <div class="st-err">
        <Icon name="alert" size={14} />
        <span>{formError ?? snap?.error}</span>
      </div>
    {/if}
  </section>

  <!-- Primary CTA -->
  <div class="st-cta">
    {#if running}
      <button type="button" class="pill-stop" onclick={handleStop}>
        <Icon name="stop" size={13} />停止测速
      </button>
    {:else}
      <button
        type="button"
        class="pill-start"
        disabled={!canStart}
        onclick={() => void handleStart()}
      >
        <Icon name="gauge" size={15} />开始独立通道测速
      </button>
    {/if}
  </div>

  <!-- Recent history -->
  {#if store.speedTestHistory.length}
    <section class="st-history">
      <div class="st-hist-head">
        <span class="faint small">最近记录（{store.speedTestHistory.length}）</span>
        <span class="spacer"></span>
        <button type="button" class="ghost xs" onclick={() => store.clearSpeedTestHistory()}>
          清空
        </button>
      </div>
      <div class="st-hist-list">
        {#each store.speedTestHistory as item (`${item.runId}-${item.finishedAt}-${item.targetName}`)}
          <button
            type="button"
            class="st-hist-row"
            disabled={running}
            title="点击回填该测速对象"
            onclick={() => pickHistory(item)}
          >
            <div class="st-hist-main">
              <strong class="ellipsis">{stripFlagEmoji(item.targetName)}</strong>
              <span class="faint tiny num">
                {formatAgo(item.finishedAt)} · {item.preset === 'standard' ? '标准' : '轻量'} · {formatBytes(item.totalBytes)}
              </span>
            </div>
            <div class="st-hist-vals num">
              <span class="down">↓ {formatSpeed(item.downAvgBps, prefs.unit)}</span>
              <span class="up">↑ {formatSpeed(item.upAvgBps, prefs.unit)}</span>
            </div>
          </button>
        {/each}
      </div>
    </section>
  {/if}
</Drawer>

<style>
  .st-settings {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 13px;
    border-radius: 16px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .st-set-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }

  .st-label {
    font-size: calc(12px * var(--ui-scale));
    color: var(--muted);
    white-space: nowrap;
  }

  .st-custom-fields {
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .st-card,
  .st-hero {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 13px;
    border-radius: 18px;
    background: var(--card-2);
    border: 1px solid var(--line);
  }

  .seg.sm {
    min-height: 30px;
  }

  .seg.sm > button {
    font-size: calc(11.5px * var(--ui-scale));
    padding: 4px 10px;
  }

  .seg.xs {
    min-height: 26px;
  }

  .seg.xs > button {
    font-size: calc(11px * var(--ui-scale));
    padding: 3px 8px;
  }

  .st-target-info {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 24px;
  }

  .st-target-main {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    color: var(--text-strong);
    font-size: calc(13px * var(--ui-scale));
  }

  .st-node-picker {
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .st-selected-node {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    border-radius: 11px;
    background: color-mix(in srgb, var(--primary-soft) 55%, var(--card));
    border: 1px solid var(--primary-ring);
    font-size: calc(12px * var(--ui-scale));
    font-weight: 600;
    color: var(--text-strong);
    min-width: 0;
  }

  .st-search {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0 8px 0 10px;
    min-height: 30px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line);
    color: var(--muted);
  }

  .st-search input {
    border: none;
    background: transparent;
    padding: 4px 0;
    font-size: calc(12px * var(--ui-scale));
    box-shadow: none;
  }

  .round-btn.xs {
    width: 20px;
    height: 20px;
  }

  .st-node-list {
    display: flex;
    flex-direction: column;
    gap: 3px;
    max-height: 132px;
    overflow-y: auto;
    padding-right: 2px;
  }

  .st-node-opt {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    padding: 6px 9px;
    border: 1px solid transparent;
    border-radius: 10px;
    background: transparent;
    color: var(--text);
    font-size: calc(11.5px * var(--ui-scale));
    text-align: left;
  }

  .st-node-opt:hover:not(:disabled) {
    background: var(--card);
  }

  .st-node-opt.active {
    background: var(--primary-soft);
    color: var(--primary);
    font-weight: 600;
  }

  .st-opts {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
    padding-top: 4px;
    border-top: 1px dashed var(--line);
  }

  .st-opt-group {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .st-phases {
    display: flex;
    align-items: center;
    gap: 12px;
  }

  .st-phase {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: calc(11.5px * var(--ui-scale));
    color: var(--faint);
    white-space: nowrap;
  }

  .st-phase-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--line-strong);
  }

  .st-phase.active {
    color: var(--text-strong);
    font-weight: 600;
  }

  .st-phase.active .st-phase-dot {
    background: var(--primary);
    box-shadow: 0 0 0 3px var(--primary-soft);
  }

  .st-phase.done {
    color: var(--ok);
  }

  .st-phase.done .st-phase-dot {
    background: var(--ok);
  }

  .st-progress {
    height: 4px;
    border-radius: 999px;
    background: var(--card);
    overflow: hidden;
  }

  .st-progress-fill {
    height: 100%;
    border-radius: 999px;
    background: var(--ok);
    transition: width 0.2s ease, background 0.2s ease;
  }

  .st-progress-fill.up {
    background: var(--primary);
  }

  .st-metrics {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 7px;
  }

  .st-metric {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 9px 10px;
    border-radius: 13px;
    background: var(--card);
    border: 1px solid var(--line);
    min-width: 0;
  }

  .st-metric.highlight {
    border-color: var(--primary-ring);
  }

  .st-metric > span:first-child {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    white-space: nowrap;
  }

  .st-val {
    font-size: calc(17px * var(--ui-scale));
    font-weight: 700;
    line-height: 1.2;
    color: var(--text-strong);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .st-val small {
    font-size: calc(10.5px * var(--ui-scale));
    font-weight: 600;
    color: var(--muted);
    margin-left: 2px;
  }

  .st-val.down {
    color: var(--ok);
  }

  .st-val.up {
    color: var(--primary);
  }

  .tiny {
    font-size: calc(10.5px * var(--ui-scale));
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .st-chart-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .st-chart-tabs {
    display: inline-flex;
    gap: 4px;
  }

  .st-chart-tabs > button {
    padding: 2px 8px;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--muted);
    font-size: calc(11px * var(--ui-scale));
  }

  .st-chart-tabs > button.active.down {
    background: var(--ok-soft);
    color: var(--ok);
    font-weight: 600;
  }

  .st-chart-tabs > button.active.up {
    background: var(--primary-soft);
    color: var(--primary);
    font-weight: 600;
  }

  .st-chart {
    position: relative;
    height: 92px;
    border-radius: 12px;
    background: var(--card);
    border: 1px solid var(--line);
    overflow: hidden;
  }

  .st-chart svg {
    width: 100%;
    height: 100%;
    display: block;
  }

  .st-chart-empty {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    pointer-events: none;
  }

  .st-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }

  .st-note {
    margin: 0;
    line-height: 1.4;
  }

  .st-err {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 8px 10px;
    border-radius: 11px;
    background: var(--bad-soft);
    color: var(--bad);
    font-size: calc(11.5px * var(--ui-scale));
    line-height: 1.4;
    word-break: break-word;
  }

  .st-cta {
    display: flex;
  }

  .pill-start,
  .pill-stop {
    width: 100%;
    height: 40px;
    border: none;
    border-radius: 999px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 7px;
    font-size: calc(13px * var(--ui-scale));
    font-weight: 650;
  }

  .pill-start {
    background: var(--primary);
    color: var(--on-primary);
  }

  .pill-start:hover:not(:disabled) {
    background: var(--primary-container);
    color: var(--on-primary-container);
  }

  .pill-stop {
    background: var(--bad-soft);
    color: var(--bad);
    border: 1px solid color-mix(in srgb, var(--bad) 35%, transparent);
  }

  .st-history {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-top: 4px;
    border-top: 1px dashed var(--line-strong);
  }

  .st-hist-head {
    display: flex;
    align-items: center;
  }

  .ghost.xs {
    padding: 2px 7px;
    font-size: calc(11px * var(--ui-scale));
  }

  .st-hist-list {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .st-hist-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    width: 100%;
    padding: 8px 11px;
    border-radius: 12px;
    background: var(--card-2);
    border: 1px solid transparent;
    color: var(--text);
    text-align: left;
  }

  .st-hist-row:hover:not(:disabled) {
    background: var(--card-hover);
    border-color: var(--line-strong);
  }

  .st-hist-main {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
    flex: 1;
  }

  .st-hist-main strong {
    font-size: calc(12px * var(--ui-scale));
    color: var(--text-strong);
  }

  .st-hist-vals {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 1px;
    font-size: calc(11px * var(--ui-scale));
    font-weight: 600;
    flex: none;
    white-space: nowrap;
  }

  .st-hist-vals .down {
    color: var(--ok);
  }

  .st-hist-vals .up {
    color: var(--primary);
  }

  .badge.tiny {
    flex: none;
    padding: 1px 6px;
    font-size: calc(10px * var(--ui-scale));
    white-space: nowrap;
  }
</style>
