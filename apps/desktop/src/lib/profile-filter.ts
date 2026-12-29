// Pure profile filtering and local-VPN deduplication helpers.
// Kept free of Svelte runes, DOM globals, and Tauri imports so Node can unit test it directly.

import type { ProfileSummary } from './ipc';

const GENERIC_NAME_PATTERNS = [
  /^vpn\s+[a-z0-9_-]+$/i,
  /^sub[-_]/i,
];

function normalizeName(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const cleaned = raw.trim().toLowerCase().replace(/\s+/g, ' ');
  if (!cleaned) return null;
  if (GENERIC_NAME_PATTERNS.some((re) => re.test(cleaned))) return null;
  return cleaned;
}

function normalizeUrl(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    const scheme = parsed.protocol.toLowerCase();
    const host = parsed.host.toLowerCase();
    const pathname = parsed.pathname.replace(/\/+$/, '');
    return `${scheme}//${host}${pathname}${parsed.search}`;
  } catch {
    return trimmed.toLowerCase().replace(/\/+$/, '');
  }
}

/**
 * `true` when a profile was auto-discovered from another local VPN and has not
 * yet been explicitly synced into `我的订阅` or applied by the user.
 */
export function isPendingDiscovered(p: ProfileSummary): boolean {
  return (
    p.local_source !== null &&
    !p.local_source.adopted &&
    !p.meta.active &&
    p.last_good === null &&
    p.local_source.applied_version === null
  );
}

/** Normalize each saved profile once, including when many plans share a quota. */
function indexProfiles(mine: ProfileSummary[]) {
  const ids = new Set<string>();
  const names = new Set<string>();
  const urls = new Set<string>();
  const expiries = new Map<number, number[]>();
  for (const { meta } of mine) {
    ids.add(meta.id);
    const name = normalizeName(meta.name);
    const url = normalizeUrl(meta.url);
    if (name) names.add(name);
    if (url) urls.add(url);
    const { total, expire } = meta.userinfo ?? {};
    if (!total || total <= 0 || !expire || expire <= 0) continue;
    const dates = expiries.get(total);
    if (dates) dates.push(expire);
    else expiries.set(total, [expire]);
  }
  for (const dates of expiries.values()) dates.sort((a, b) => a - b);

  return ({ meta }: ProfileSummary): boolean => {
    if (ids.has(meta.id) || names.has(normalizeName(meta.name) ?? '')) return true;
    if (urls.has(normalizeUrl(meta.url) ?? '')) return true;
    const { total, expire } = meta.userinfo ?? {};
    const dates = expiries.get(total ?? 0);
    if (!dates || !expire || expire <= 0) return false;
    // Find the earliest date in the inclusive ±24 hour interval.
    let lo = 0;
    let hi = dates.length;
    while (lo < hi) {
      const mid = Math.floor((lo + hi) / 2);
      if (dates[mid] < expire - 86400) lo = mid + 1;
      else hi = mid;
    }
    return lo < dates.length && dates[lo] <= expire + 86400;
  };
}

export function isDuplicateOfMine(candidate: ProfileSummary, mine: ProfileSummary[]): boolean {
  return indexProfiles(mine)(candidate);
}

export function partitionProfiles(profiles: ProfileSummary[]): {
  mine: ProfileSummary[];
  discovered: ProfileSummary[];
  skippedDuplicates: ProfileSummary[];
} {
  const mine: ProfileSummary[] = [];
  const pending: ProfileSummary[] = [];

  for (const p of profiles) {
    if (isPendingDiscovered(p)) pending.push(p);
    else mine.push(p);
  }

  const discovered: ProfileSummary[] = [];
  const skippedDuplicates: ProfileSummary[] = [];
  if (!pending.length || !mine.length) return { mine, discovered: pending, skippedDuplicates };

  const duplicate = indexProfiles(mine);
  for (const p of pending) {
    if (duplicate(p)) skippedDuplicates.push(p);
    else discovered.push(p);
  }

  return { mine, discovered, skippedDuplicates };
}
