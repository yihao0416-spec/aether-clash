// Service connectivity catalog and pure preference helpers (node-testable).

export interface ServiceDef {
  id: string;
  label: string;
  url: string;
  builtin?: boolean;
}

export interface ServicePrefs {
  pinned: string[];
  hidden: string[];
  custom: ServiceDef[];
}

export const MAX_PINNED_SERVICES = 4;

export const DEFAULT_SERVICES: readonly ServiceDef[] = [
  { id: 'google', label: 'Google', url: 'https://www.google.com/generate_204', builtin: true },
  { id: 'github', label: 'GitHub', url: 'https://github.com', builtin: true },
  { id: 'youtube', label: 'YouTube', url: 'https://www.youtube.com/generate_204', builtin: true },
  { id: 'chatgpt', label: 'ChatGPT', url: 'https://chatgpt.com', builtin: true },
  { id: 'claude', label: 'Claude', url: 'https://claude.ai', builtin: true },
  { id: 'gemini', label: 'Gemini', url: 'https://gemini.google.com', builtin: true },
  { id: 'netflix', label: 'Netflix', url: 'https://www.netflix.com', builtin: true },
  { id: 'disney', label: 'Disney+', url: 'https://www.disneyplus.com', builtin: true },
  { id: 'prime', label: 'Prime Video', url: 'https://www.primevideo.com', builtin: true },
  { id: 'spotify', label: 'Spotify', url: 'https://www.spotify.com', builtin: true },
  { id: 'tiktok', label: 'TikTok', url: 'https://www.tiktok.com', builtin: true },
  { id: 'discord', label: 'Discord', url: 'https://discord.com', builtin: true },
];

export const DEFAULT_PINNED_SERVICES: readonly string[] = ['google', 'github', 'youtube', 'chatgpt'];

export function defaultServicePrefs(): ServicePrefs {
  return {
    pinned: [...DEFAULT_PINNED_SERVICES],
    hidden: [],
    custom: [],
  };
}

export function serviceHost(url: string): string {
  try {
    const u = new URL(url);
    return u.hostname.replace(/^www\./i, '');
  } catch {
    return url.trim();
  }
}

export function normalizeServiceUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const candidate = /^[a-z][a-z0-9+.-]*:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
  try {
    const u = new URL(candidate);
    if (u.protocol !== 'https:' && u.protocol !== 'http:') return null;
    if (!u.hostname || !u.hostname.includes('.')) return null;
    return u.toString();
  } catch {
    return null;
  }
}

export function sanitizeServicePrefs(raw: unknown): ServicePrefs {
  if (!raw || typeof raw !== 'object') return defaultServicePrefs();
  const obj = raw as Partial<ServicePrefs>;
  const builtinIds = new Set(DEFAULT_SERVICES.map((s) => s.id));

  const custom: ServiceDef[] = [];
  const seenCustom = new Set<string>();
  if (Array.isArray(obj.custom)) {
    for (const item of obj.custom) {
      if (!item || typeof item !== 'object') continue;
      const id = typeof item.id === 'string' ? item.id.trim() : '';
      const label = typeof item.label === 'string' ? item.label.trim() : '';
      const url = typeof item.url === 'string' ? normalizeServiceUrl(item.url) : null;
      if (!id || !label || !url || builtinIds.has(id) || seenCustom.has(id)) continue;
      seenCustom.add(id);
      custom.push({ id, label: label.slice(0, 32), url, builtin: false });
    }
  }

  const allIds = new Set<string>([...builtinIds, ...seenCustom]);

  const hidden: string[] = [];
  const hiddenSet = new Set<string>();
  if (Array.isArray(obj.hidden)) {
    for (const id of obj.hidden) {
      if (typeof id !== 'string') continue;
      if (!allIds.has(id) || hiddenSet.has(id)) continue;
      hiddenSet.add(id);
      hidden.push(id);
    }
  }
  // Always keep at least one visible service.
  if (hidden.length >= allIds.size) {
    hidden.splice(0, hidden.length);
    hiddenSet.clear();
  }

  const pinned: string[] = [];
  const pinnedSet = new Set<string>();
  if (Array.isArray(obj.pinned)) {
    for (const id of obj.pinned) {
      if (typeof id !== 'string') continue;
      if (!allIds.has(id) || hiddenSet.has(id) || pinnedSet.has(id)) continue;
      pinnedSet.add(id);
      pinned.push(id);
      if (pinned.length >= MAX_PINNED_SERVICES) break;
    }
  }

  if (!pinned.length) {
    for (const id of DEFAULT_PINNED_SERVICES) {
      if (!hiddenSet.has(id)) {
        pinned.push(id);
        pinnedSet.add(id);
      }
      if (pinned.length >= MAX_PINNED_SERVICES) break;
    }
  }

  return { pinned, hidden, custom };
}

export function resolveAllServices(prefs: ServicePrefs): ServiceDef[] {
  return [...DEFAULT_SERVICES, ...prefs.custom];
}

export function resolveVisibleServices(prefs: ServicePrefs): ServiceDef[] {
  const hidden = new Set(prefs.hidden);
  return resolveAllServices(prefs).filter((s) => !hidden.has(s.id));
}

export function resolvePinnedServices(prefs: ServicePrefs): ServiceDef[] {
  const visible = resolveVisibleServices(prefs);
  const byId = new Map(visible.map((s) => [s.id, s]));
  const out: ServiceDef[] = [];
  const seen = new Set<string>();
  for (const id of prefs.pinned) {
    const svc = byId.get(id);
    if (svc && !seen.has(svc.id)) {
      out.push(svc);
      seen.add(svc.id);
    }
    if (out.length >= MAX_PINNED_SERVICES) return out;
  }
  for (const svc of visible) {
    if (!seen.has(svc.id)) {
      out.push(svc);
      seen.add(svc.id);
    }
    if (out.length >= MAX_PINNED_SERVICES) break;
  }
  return out;
}
