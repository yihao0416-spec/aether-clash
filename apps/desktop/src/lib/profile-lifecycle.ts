// Pure profile/kernel state predicates and testable profile lifecycle flows.
import { slugifyId } from './format.ts';
import { isPendingDiscovered } from './profile-filter.ts';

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

/**
 * Pick the profile `kernelStart` should start:
 * usable active profile → usable own profile (not an unadopted discovery) →
 * any other usable profile → null. Never returns an unusable profile.
 */
export function pickKernelStartProfile(profiles: ProfileSummary[]): ProfileSummary | null {
  const usable = profiles.filter(hasUsableVersion);
  return (
    usable.find((p) => p.meta.active) ??
    usable.find((p) => !isPendingDiscovered(p)) ??
    usable[0] ??
    null
  );
}

/**
 * Profile to show in "current subscription" UI slots. Never falls back to an
 * unadopted auto-discovered VPN config just because it happens to be first.
 */
export function pickDisplayProfile(profiles: ProfileSummary[]): ProfileSummary | null {
  return profiles.find((p) => p.meta.active) ?? profiles.find((p) => !isPendingDiscovered(p)) ?? null;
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
  const makeId = deps.makeId ?? slugifyId;

  async function refreshAll(): Promise<void> {
    await Promise.all([deps.refreshProfiles(), deps.refreshStatus()]);
  }

  /** Notify an applied UpdateReport with explicit next-step guidance. */
  function notifyApplied(r: UpdateReport, label: string, displayName: string): void {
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

  async function importProfile(
    name: string,
    label: '订阅导入' | '粘贴导入',
    save: (id: string) => Promise<UpdateReport>,
  ): Promise<boolean> {
    const success = await deps.runExclusive(label, async () => {
      const existing = deps.getProfiles().map((p) => p.meta.id);
      const id = makeId(name, existing);
      if (existing.includes(id)) {
        deps.notify('err', '配置 ID 已存在，请重试');
        return false;
      }
      let report: UpdateReport | null = null;
      let error: string | null = null;
      try {
        report = await save(id);
      } catch (e) {
        error = errMessage(e);
      }
      if (report) deps.setLastReport(report);
      if (report?.outcome.ok) {
        await refreshAll();
        const finalName = deps.getProfiles().find((p) => p.meta.id === id)?.meta.name ?? name;
        notifyApplied(report, label, finalName);
        return true;
      }
      const fromUrl = label === '订阅导入';
      const fallback = fromUrl ? '拉取或校验失败' : '配置解析或校验失败';
      let detail = fromUrl ? '已清理未成功的导入记录，请检查链接或网络后重试'
        : '已清理未成功的导入记录，请检查 YAML / 节点链接格式后重试';
      try {
        await deps.api.removeProfile(id);
      } catch (e) {
        detail = '导入记录未能清理：' + errMessage(e);
      }
      await refreshAll();
      deps.notify('err', label + '失败：' + (error ?? reportError(report, fallback)), {
        detail, badges: report ? reportBadges(report) : undefined, durationMs: 6500,
      });
      return false;
    });
    return success === true;
  }

  async function importUrlProfile(input: { name: string; url: string; userAgent?: string }): Promise<boolean> {
    const url = input.url.trim();
    const explicitName = input.name.trim();
    if (!url) {
      deps.notify('err', '请输入订阅链接');
      return false;
    }
    return importProfile(explicitName || '订阅', '订阅导入', async (id) => {
      await deps.api.saveProfile(id, explicitName, url, input.userAgent?.trim() || null);
      return deps.api.refreshProfile(id);
    });
  }

  async function editProfile(input: {
    id: string;
    name: string;
    url?: string | null;
    userAgent?: string | null;
    refreshAfter?: boolean;
  }): Promise<boolean> {
    const name = input.name.trim();
    if (!name) {
      deps.notify('err', '请输入订阅名称');
      return false;
    }
    const res = await deps.runExclusive('编辑订阅', async () => {
      try {
        await deps.api.saveProfile(
          input.id,
          name,
          input.url === undefined ? null : input.url,
          input.userAgent === undefined ? null : input.userAgent,
        );
        await deps.refreshProfiles();
        return { ok: true as const };
      } catch (e) {
        return { ok: false as const, error: errMessage(e) };
      }
    });
    if (!res) return false;
    if (!res.ok) {
      deps.notify('err', `保存订阅失败：${res.error}`);
      return false;
    }

    const nextUrl = typeof input.url === 'string' ? input.url.trim() : '';
    if (input.refreshAfter && nextUrl) {
      const latest = deps.getProfiles().find((p) => p.meta.id === input.id);
      if (latest?.meta.active) {
        await refreshProfileContent(input.id);
        return true;
      }
      if (deps.api.refreshProfileMetadata) {
        const metaRes = await deps.runExclusive('刷新订阅信息', async () => {
          try {
            const updated = await deps.api.refreshProfileMetadata!(input.id);
            await deps.refreshProfiles();
            return { ok: true as const, updated };
          } catch (e) {
            await deps.refreshProfiles();
            return { ok: false as const, error: errMessage(e) };
          }
        });
        if (metaRes && !metaRes.ok) {
          deps.notify('err', `已保存「${name}」，但刷新失败：${metaRes.error}`, { durationMs: 6000 });
        } else if (metaRes?.updated) {
          deps.notify('ok', `已保存并刷新「${name}」订阅信息`, {
            detail: '未切换当前正在使用的订阅',
          });
        } else {
          deps.notify('ok', `已更新「${name}」`);
        }
        return true;
      }
    }

    deps.notify('ok', `已更新「${name}」`);
    return true;
  }

  async function importPastedProfile(input: { name: string; content: string }): Promise<boolean> {
    const content = input.content.trim();
    const name = input.name.trim() || '本地导入';
    if (!content) {
      deps.notify('err', '请粘贴订阅内容（Clash YAML / Base64 / 节点链接）');
      return false;
    }
    return importProfile(name, '粘贴导入', (id) => deps.api.importPasted(id, name, content));
  }

  async function applyAndRefresh(label: string, apply: () => Promise<UpdateReport>) {
    return deps.runExclusive(label, async () => {
      try {
        const report = await apply();
        deps.setLastReport(report);
        return { report, error: null };
      } catch (e) {
        return { report: null, error: errMessage(e) };
      } finally {
        await refreshAll();
      }
    });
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

    const res = await applyAndRefresh('切换订阅', () => deps.api.switchProfile(id));
    if (!res) return false;
    if (!res.report) {
      deps.notify('err', '切换订阅失败：' + res.error, { durationMs: 6500 });
      return false;
    }
    notifyApplied(res.report, '切换到「' + p.meta.name + '」', p.meta.name);
    return res.report.outcome.ok;
  }

  /** Refresh/reload a profile by its source (prefer URL for live traffic balance). */
  async function refreshProfileContent(id: string): Promise<boolean> {
    const p = deps.getProfiles().find((x) => x.meta.id === id);
    if (!p) {
      deps.notify('err', '该配置已不存在');
      await deps.refreshProfiles();
      return false;
    }

    if (p.meta.url) {
      const wasActive = p.meta.active;
      const res = await applyAndRefresh('刷新订阅', () => deps.api.refreshProfile(id));
      if (!res) return false;
      const { report } = res;
      const label = '刷新「' + p.meta.name + '」';
      if (!report) {
        deps.notify('err', label + '失败：' + res.error);
        return false;
      }
      const status = deps.getStatus();
      if (report.outcome.ok && !wasActive && isKernelServing(status)) {
        const step = nextStepHint(status);
        const engaged = isProxyEngaged(status);
        deps.notify(
          engaged ? 'ok' : 'info',
          engaged ? '已刷新并切换到「' + p.meta.name + '」' : '已刷新并应用「' + p.meta.name + '」（' + step.text + '）',
          { detail: step.detail, badges: reportBadges(report) },
        );
      } else {
        notifyApplied(report, label, p.meta.name);
      }
      return report.outcome.ok;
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
    const res = await applyAndRefresh(label, () => deps.api.reapplyProfile(id));
    if (!res) return false;
    if (!res.report) {
      deps.notify('err', label + '失败：' + res.error);
      return false;
    }
    notifyApplied(res.report, label, name);
    return res.report.outcome.ok;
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
    editProfile,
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
