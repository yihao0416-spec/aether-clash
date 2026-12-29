// Pure profile/kernel state predicates and testable profile lifecycle flows.
// Only type imports so Node's test runner can load this module directly.

import type {
  CoreStatus,
  LocalImportReport,
  ProfileSummary,
  ProxyMode,
  UpdateReport,
} from './ipc';

export interface ToastBadge {
  label: string;
  ok: boolean;
  title?: string;
}

/** Kernel process is up, verified, and allowed to serve proxy traffic. */
export function isKernelServing(status: CoreStatus | null | undefined): boolean {
  return status?.kernel_state === 'running' && status.proxy_allowed !== false;
}

/** Kernel is in a transitional state (starting / verifying / reloading / rolling back). */
export function isKernelTransitioning(status: CoreStatus | null | undefined): boolean {
  const s = status?.kernel_state;
  return s === 'starting' || s === 'verifying' || s === 'reloading' || s === 'rolling_back';
}

/**
 * Traffic from normal apps is actually proxied: kernel is serving AND system
 * proxy or TUN is enabled. `mode === 'direct'` means apps connect directly even
 * while the kernel process is running.
 */
export function isProxyEngaged(status: CoreStatus | null | undefined): boolean {
  return isKernelServing(status) && (status?.mode === 'system_proxy' || status?.mode === 'tun' || status?.mode === 'both');
}

/**
 * Whether a proxy-mode toggle should read as ON. The mode machine may still
 * hold `system_proxy` / `tun` while the kernel is `starting` / `verifying` (or
 * `running` without `proxy_allowed` yet); in those phases the proxy is not
 * actually serving traffic, so the toggle must not claim 「已开启」.
 */
export function proxySwitchActive(
  status: CoreStatus | null | undefined,
  mode: 'system_proxy' | 'tun',
): boolean {
  if (!status) return false;
  const selected = isKernelServing(status) ? status.mode : status.preferred_mode;
  return selected === mode || selected === 'both';
}

const KERNEL_PHASE_LABEL: Record<string, string> = {
  stopped: '已停止',
  starting: '启动中',
  verifying: '验证中',
  running: '运行中',
  reloading: '重载中',
  rolling_back: '回滚中',
  failed: '失败',
};

/** Connection banner label: never reports connected / direct-serving during starting or verifying. */
export function kernelStatusText(status: CoreStatus | null | undefined): string {
  if (!status) return '未连接';
  if (isProxyEngaged(status)) return '已连接';
  if (isKernelServing(status)) return '直连未代理';
  if (status.kernel_state === 'stopped') return '未连接';
  if (status.kernel_state === 'running') return '未就绪';
  return KERNEL_PHASE_LABEL[status.kernel_state] ?? status.kernel_state;
}

/** Whether probing the public egress IP would measure the proxy exit. */
export function canProbeProxyEgress(
  status: CoreStatus | null | undefined,
  ruleMode: string,
): boolean {
  return isProxyEngaged(status) && ruleMode !== 'direct';
}

/** Whether this profile has a version that `reapply` can render. */
export function hasUsableVersion(p: ProfileSummary): boolean {
  return !!p.queued_version || !!p.last_good || !!p.local_source?.pending_version;
}

function isPendingDiscoveredLocal(p: ProfileSummary): boolean {
  return (
    p.local_source !== null &&
    !p.local_source.adopted &&
    !p.meta.active &&
    p.last_good === null &&
    p.local_source.applied_version === null
  );
}

/**
 * Pick the profile `kernelStart` should start:
 * usable active profile → usable own profile (not an unadopted discovery) →
 * any other usable profile → null. Never returns an unusable profile.
 */
export function pickKernelStartProfile(profiles: ProfileSummary[]): ProfileSummary | null {
  const usable = profiles.filter(hasUsableVersion);
  return (
    usable.find((p) => p.meta.active) ??
    usable.find((p) => !isPendingDiscoveredLocal(p)) ??
    usable[0] ??
    null
  );
}

/**
 * Profile to show in "current subscription" UI slots. Never falls back to an
 * unadopted auto-discovered VPN config just because it happens to be first.
 */
export function pickDisplayProfile(profiles: ProfileSummary[]): ProfileSummary | null {
  return profiles.find((p) => p.meta.active) ?? profiles.find((p) => !isPendingDiscoveredLocal(p)) ?? null;
}

function nextStepHint(status: CoreStatus | null | undefined): { text: string; detail: string } {
  if (isProxyEngaged(status)) {
    return { text: '', detail: '系统代理 / 虚拟网卡已开启，流量正通过代理转发。' };
  }
  if (isKernelServing(status)) {
    return {
      text: '内核运行中（未开代理）',
      detail: '当前模式为直连：请在仪表盘开启「系统代理」或「虚拟网卡」后流量才会走代理。',
    };
  }
  return {
    text: '内核未运行',
    detail: '点击电源键启动内核，并在仪表盘开启「系统代理」或「虚拟网卡」后即可使用代理。',
  };
}

function defaultMakeId(name: string, existingIds: string[]): string {
  const base =
    name
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 24)
      .replace(/-+$/g, '') || 'p';
  const taken = new Set(existingIds);
  const stamp = Date.now().toString(36);
  for (let i = 0; i < 100; i += 1) {
    const rand = Math.floor(Math.random() * 36 ** 5)
      .toString(36)
      .padStart(5, '0');
    const id = `${base}-${stamp}-${rand}`.slice(0, 64);
    if (!taken.has(id)) return id;
  }
  return `${base}-${stamp}-${Date.now().toString(36)}`.slice(0, 64);
}

export interface ProfileActionDeps {
  runExclusive<T>(label: string, fn: () => Promise<T>): Promise<T | null>;
  api: {
    saveProfile(id: string, name: string, url?: string | null, userAgent?: string | null): Promise<void>;
    importPasted(id: string, name: string, content: string): Promise<UpdateReport>;
    refreshProfile(id: string): Promise<UpdateReport>;
    refreshProfileMetadata?: (id: string) => Promise<boolean>;
    switchProfile(id: string): Promise<UpdateReport>;
    reapplyProfile(id: string): Promise<UpdateReport>;
    syncLocalFile(id: string): Promise<LocalImportReport>;
    adoptLocalProfile(id: string): Promise<void>;
    removeProfile(id: string): Promise<void>;
  };
  getProfiles(): ProfileSummary[];
  getStatus(): CoreStatus | null;
  refreshProfiles(): Promise<void>;
  refreshStatus(): Promise<void>;
  notify(
    kind: 'ok' | 'err' | 'info',
    text: string,
    opts?: { detail?: string; badges?: ToastBadge[]; durationMs?: number },
  ): void;
  setLastReport(report: UpdateReport | null): void;
  makeId?: (name: string, existingIds: string[]) => string;
}

function reportBadges(r: UpdateReport): ToastBadge[] {
  return r.outcome.gates.map((g) => ({ label: g.gate, ok: g.ok, title: g.detail }));
}

function reportError(r: UpdateReport | null | undefined, fallback: string): string {
  if (!r) return fallback;
  return r.error ?? r.outcome.error ?? fallback;
}

function errMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** True when this profile is actively serving right now (not just flagged active). */
export function isProfileServing(p: ProfileSummary, status: CoreStatus | null | undefined): boolean {
  return p.meta.active && isKernelServing(status);
}

/**
 * Best human-facing version label for a profile card or details drawer.
 * Falls back through active, last-good, queued, pending local, and newest version.
 */
export function profileDisplayVersion(p: ProfileSummary): string | null {
  return (
    p.active_version ??
    p.last_good ??
    p.queued_version ??
    p.local_source?.pending_version ??
    p.versions[p.versions.length - 1] ??
    null
  );
}

/**
 * True only when the currently serving profile has a newer local-source version
 * waiting to be applied on top of its running configuration.
 */
export function hasActivePendingLocalUpdate(
  p: ProfileSummary,
  status: CoreStatus | null | undefined,
): boolean {
  return (
    isProfileServing(p, status) &&
    !!p.local_source?.pending_version &&
    hasUsableVersion(p) &&
    p.local_source.pending_version !== p.last_good
  );
}

export function createProfileActions(deps: ProfileActionDeps) {
  const makeId = deps.makeId ?? defaultMakeId;

  async function refreshAll(): Promise<void> {
    await Promise.all([deps.refreshProfiles(), deps.refreshStatus()]);
  }

  /** Notify an applied UpdateReport with explicit next-step guidance. */
  function notifyApplied(r: UpdateReport, label: string, displayName: string): void {
    deps.setLastReport(r);
    if (!r.outcome.ok) {
      deps.notify('err', `${label}失败`, {
        detail: reportError(r, '未知错误'),
        badges: reportBadges(r),
        durationMs: 6500,
      });
      return;
    }
    const status = deps.getStatus();
    const step = nextStepHint(status);
    if (!isKernelServing(status)) {
      deps.notify('info', `已选择「${displayName}」`, { detail: step.detail });
    } else if (isProxyEngaged(status)) {
      deps.notify('ok', `${label}成功：代理已生效`, {
        detail: `「${displayName}」· 版本 ${r.version ?? '—'} · ${step.detail}`,
        badges: reportBadges(r),
      });
    } else {
      deps.notify('ok', `${label}成功（${step.text}）`, {
        detail: `「${displayName}」已应用（${r.version ?? '—'}）。${step.detail}`,
        badges: reportBadges(r),
        durationMs: 6000,
      });
    }
  }

  async function importUrlProfile(input: {
    name: string;
    url: string;
    userAgent?: string;
  }): Promise<boolean> {
    const url = input.url.trim();
    const name = input.name.trim() || '订阅';
    const userAgent = input.userAgent?.trim() || null;
    if (!url) {
      deps.notify('err', '请输入订阅链接');
      return false;
    }
    const id = makeId(name, deps.getProfiles().map((p) => p.meta.id));
    const result = await deps.runExclusive('订阅导入', async () => {
      let r: UpdateReport | null = null;
      let failure: string | null = null;
      try {
        await deps.api.saveProfile(id, name, url, userAgent);
        r = await deps.api.refreshProfile(id);
      } catch (e) {
        failure = errMessage(e);
      }
      if (r) deps.setLastReport(r);
      const ok = !failure && !!r?.outcome.ok;
      if (!ok) {
        await deps.api.removeProfile(id).catch(() => {});
      }
      await refreshAll();
      if (!ok) {
        return {
          ok: false as const,
          error: failure ?? reportError(r, '拉取或校验失败'),
          report: r,
        };
      }
      return { ok: true as const, report: r as UpdateReport };
    });
    if (!result) return false; // exclusive gate refused: no side effects happened
    if (!result.ok) {
      deps.notify('err', `订阅导入失败：${result.error}`, {
        detail: '已清理未成功的导入记录，原有订阅不受影响；请检查链接或网络后重试',
        badges: result.report ? reportBadges(result.report) : undefined,
        durationMs: 6500,
      });
      return false;
    }
    const finalName = deps.getProfiles().find((p) => p.meta.id === id)?.meta.name ?? name;
    notifyApplied(result.report, '订阅导入', finalName);
    return true;
  }

  async function importPastedProfile(input: { name: string; content: string }): Promise<boolean> {
    const content = input.content.trim();
    const name = input.name.trim() || '本地导入';
    if (!content) {
      deps.notify('err', '请粘贴订阅内容（Clash YAML / Base64 / 节点链接）');
      return false;
    }
    const id = makeId(name || 'paste', deps.getProfiles().map((p) => p.meta.id));
    const result = await deps.runExclusive('粘贴导入', async () => {
      let r: UpdateReport | null = null;
      let failure: string | null = null;
      try {
        r = await deps.api.importPasted(id, name, content);
      } catch (e) {
        failure = errMessage(e);
      }
      if (r) deps.setLastReport(r);
      const ok = !failure && !!r?.outcome.ok;
      if (!ok) {
        await deps.api.removeProfile(id).catch(() => {});
      }
      await refreshAll();
      if (!ok) {
        return {
          ok: false as const,
          error: failure ?? reportError(r, '配置解析或校验失败'),
          report: r,
        };
      }
      return { ok: true as const, report: r as UpdateReport };
    });
    if (!result) return false;
    if (!result.ok) {
      deps.notify('err', `粘贴导入失败：${result.error}`, {
        detail: '已清理未成功的导入记录，原有订阅不受影响；请检查 YAML / 节点链接格式后重试',
        badges: result.report ? reportBadges(result.report) : undefined,
        durationMs: 6500,
      });
      return false;
    }
    const finalName = deps.getProfiles().find((p) => p.meta.id === id)?.meta.name ?? name;
    notifyApplied(result.report, '粘贴导入', finalName);
    return true;
  }

  async function switchProfileById(id: string): Promise<boolean> {
    const p = deps.getProfiles().find((x) => x.meta.id === id);
    if (!p) {
      await deps.refreshProfiles();
      deps.notify('err', '该配置已不存在', { detail: '列表已刷新，请重新选择' });
      return false;
    }
    const status = deps.getStatus();
    if (isProfileServing(p, status) && !p.local_source?.pending_version) {
      deps.notify('info', `「${p.meta.name}」正在使用中`);
      return true;
    }

    if (!hasUsableVersion(p)) {
      if (p.meta.url) {
        return refreshProfileContent(id);
      }
      deps.notify('err', `「${p.meta.name}」没有可用配置`, {
        detail: p.local_source
          ? '请点击卡片上的「同步」从本地文件重新读取后再启用，或删除后重新导入。'
          : '请重新粘贴导入有效配置。',
      });
      return false;
    }

    const res = await deps.runExclusive('切换订阅', async () => {
      let r: UpdateReport | null = null;
      let failure: string | null = null;
      try {
        r = await deps.api.switchProfile(id);
      } catch (e) {
        failure = errMessage(e);
      }
      if (r) deps.setLastReport(r);
      await refreshAll();
      return { r, failure };
    });
    if (!res) return false;
    if (res.failure) {
      deps.notify('err', `切换订阅失败：${res.failure}`, { durationMs: 6500 });
      return false;
    }
    if (res.r) {
      notifyApplied(res.r, `切换到「${p.meta.name}」`, p.meta.name);
      return res.r.outcome.ok;
    }
    return false;
  }

  /** Refresh/reload a profile by its source (prefer URL for live traffic balance). */
  async function refreshProfileContent(id: string): Promise<boolean> {
    const p = deps.getProfiles().find((x) => x.meta.id === id);
    if (!p) {
      deps.notify('err', '该配置已不存在');
      await deps.refreshProfiles();
      return false;
    }

    async function refreshViaUrl(wasActive: boolean): Promise<boolean> {
      const res = await deps.runExclusive('刷新订阅', async () => {
        try {
          const r = await deps.api.refreshProfile(id);
          deps.setLastReport(r);
          await refreshAll();
          return { r, failure: null as string | null };
        } catch (e) {
          await refreshAll();
          return { r: null, failure: errMessage(e) };
        }
      });
      if (!res) return false;
      if (res.failure || !res.r) {
        deps.notify('err', `刷新「${p!.meta.name}」失败：${res.failure ?? '未知错误'}`);
        return false;
      }
      if (res.r.outcome.ok && !wasActive && isKernelServing(deps.getStatus())) {
        deps.setLastReport(res.r);
        const step = nextStepHint(deps.getStatus());
        deps.notify(
          isProxyEngaged(deps.getStatus()) ? 'ok' : 'info',
          isProxyEngaged(deps.getStatus())
            ? `已刷新并切换到「${p!.meta.name}」`
            : `已刷新并应用「${p!.meta.name}」（${step.text}）`,
          { detail: step.detail, badges: reportBadges(res.r) },
        );
        return true;
      }
      notifyApplied(res.r, `刷新「${p!.meta.name}」`, p!.meta.name);
      return res.r.outcome.ok;
    }

    if (p.meta.url) {
      return refreshViaUrl(p.meta.active);
    }

    if (p.local_source) {
      const res = await deps.runExclusive('刷新本地配置', async () => {
        try {
          const sync = await deps.api.syncLocalFile(id);
          if (sync.error) {
            await refreshAll();
            return { kind: 'sync-error' as const, error: sync.error };
          }
          await deps.refreshProfiles();
          const refreshed = deps.getProfiles().find((x) => x.meta.id === id);
          if (refreshed?.meta.url) {
            const r = await deps.api.refreshProfile(id);
            deps.setLastReport(r);
            await refreshAll();
            return { kind: 'report' as const, r };
          }
          if (!sync.changed && !sync.pending && isProfileServing(p, deps.getStatus()) && !p.local_source?.pending_version) {
            await deps.refreshStatus();
            return { kind: 'unchanged' as const };
          }
          const r = await deps.api.reapplyProfile(id);
          deps.setLastReport(r);
          await refreshAll();
          return { kind: 'report' as const, r };
        } catch (e) {
          await refreshAll();
          return { kind: 'sync-error' as const, error: errMessage(e) };
        }
      });
      if (!res) return false;
      if (res.kind === 'sync-error') {
        deps.notify('err', `刷新「${p.meta.name}」失败`, { detail: res.error });
        return false;
      }
      if (res.kind === 'unchanged') {
        deps.notify('info', `「${p.meta.name}」配置未变化，已在正常运行`);
        return true;
      }
      notifyApplied(res.r, `刷新「${p.meta.name}」`, p.meta.name);
      return res.r.outcome.ok;
    }

    // Pasted / manual profile with no URL: re-apply existing content instead
    // of calling `refreshProfile` which fails with "profile has no subscription url".
    return reapplyById(id, `重新应用「${p.meta.name}」`);
  }

  async function reapplyById(id: string, label = '重新应用'): Promise<boolean> {
    const p = deps.getProfiles().find((x) => x.meta.id === id);
    const name = p?.meta.name ?? id;
    if (p && !hasUsableVersion(p)) {
      deps.notify('err', `「${name}」没有可应用的版本`, {
        detail: p.meta.url
          ? '请先点击刷新拉取订阅，或重新导入。'
          : p.local_source
            ? '请先点击同步从本地文件读取配置。'
            : '请重新粘贴导入配置。',
      });
      return false;
    }
    const res = await deps.runExclusive(label, async () => {
      try {
        const r = await deps.api.reapplyProfile(id);
        deps.setLastReport(r);
        await refreshAll();
        return { r, failure: null as string | null };
      } catch (e) {
        await refreshAll();
        return { r: null, failure: errMessage(e) };
      }
    });
    if (!res) return false;
    if (res.failure || !res.r) {
      deps.notify('err', `${label}失败：${res.failure ?? '未知错误'}`);
      return false;
    }
    notifyApplied(res.r, label, name);
    return res.r.outcome.ok;
  }

  async function adoptById(id: string, name: string): Promise<boolean> {
    const res = await deps.runExclusive('同步到我的订阅', async () => {
      try {
        await deps.api.adoptLocalProfile(id);
        await deps.refreshProfiles();
        return { ok: true as const };
      } catch (e) {
        await deps.refreshProfiles();
        return { ok: false as const, error: errMessage(e) };
      }
    });
    if (!res || !res.ok) {
      if (res && !res.ok) deps.notify('err', `同步失败：${res.error}`);
      return false;
    }
    deps.notify('ok', `已将「${name}」同步到我的订阅`, {
      detail: '已保留在上方列表，点击该卡片即可启用。',
    });
    return true;
  }

  return {
    importUrlProfile,
    importPastedProfile,
    switchProfileById,
    refreshProfileContent,
    reapplyById,
    adoptById,
  };
}

export type ProfileActions = ReturnType<typeof createProfileActions>;

/** Human-readable label for the proxy mode. */
export function proxyModeLabel(mode: ProxyMode | string | undefined): string {
  if (mode === 'both') return '系统代理 + TUN';
  if (mode === 'system_proxy') return '系统代理';
  if (mode === 'tun') return 'TUN';
  return '直连';
}
