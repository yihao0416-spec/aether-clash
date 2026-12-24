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

function hasSameUserinfoFingerprint(a: ProfileSummary, b: ProfileSummary): boolean {
  const ua = a.meta.userinfo;
  const ub = b.meta.userinfo;
  if (!ua || !ub) return false;
  const totalA = ua.total ?? 0;
  const totalB = ub.total ?? 0;
  const expireA = ua.expire ?? 0;
  const expireB = ub.expire ?? 0;
  if (totalA <= 0 || totalB <= 0 || expireA <= 0 || expireB <= 0) return false;
  return totalA === totalB && Math.abs(expireA - expireB) <= 86400;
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

/**
 * `true` when an auto-discovered local VPN profile matches one that is already
 * in `我的订阅` (by non-generic name, normalized URL, or `(total, expire)` fingerprint).
 */
export function isDuplicateOfMine(candidate: ProfileSummary, mine: ProfileSummary[]): boolean {
  const candName = normalizeName(candidate.meta.name);
  const candUrl = normalizeUrl(candidate.meta.url);

  return mine.some((m) => {
    if (m.meta.id === candidate.meta.id) return true;
    const mineName = normalizeName(m.meta.name);
    if (candName && mineName && candName === mineName) return true;
    const mineUrl = normalizeUrl(m.meta.url);
    if (candUrl && mineUrl && candUrl === mineUrl) return true;
    if (hasSameUserinfoFingerprint(candidate, m)) return true;
    return false;
  });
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

  for (const p of pending) {
    if (isDuplicateOfMine(p, mine)) skippedDuplicates.push(p);
    else discovered.push(p);
  }

  return { mine, discovered, skippedDuplicates };
}
