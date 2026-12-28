// Tiny formatting helpers shared by the views (no dependencies).

export function formatBytes(n: number | null | undefined): string {
  if (n === null || n === undefined || Number.isNaN(n)) return '—';
  if (n < 1024) return `${n} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v >= 100 ? 0 : v >= 10 ? 1 : 2)} ${units[i]}`;
}

/** `{ value, unit }` split — for the big "1.2 KB/s" figures (number + small unit). */
export function splitBytes(n: number | null | undefined): { value: string; unit: string } {
  if (n === null || n === undefined || Number.isNaN(n)) return { value: '—', unit: '' };
  if (n < 1024) return { value: String(Math.round(n)), unit: 'B' };
  const units = ['KB', 'MB', 'GB', 'TB'];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return { value: v.toFixed(v >= 100 ? 0 : v >= 10 ? 1 : 2), unit: units[i] };
}

export function formatRate(bytesPerSec: number): string {
  return `${formatBytes(bytesPerSec)}/s`;
}

/**
 * Ultra-compact rate for the 60 px floating ball: `0B`, `388K`, `1.2M`.
 * No spaces and at most two decimals so it never overflows the sphere.
 */
export function formatCompactRate(bytesPerSec: number): string {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec <= 0) return '0B';
  if (bytesPerSec < 1024) return `${Math.round(bytesPerSec)}B`;
  const units = ['K', 'M', 'G', 'T'];
  let v = bytesPerSec / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  const text =
    v >= 100
      ? String(Math.round(v))
      : v >= 10
        ? v.toFixed(1).replace(/\.0$/, '')
        : v.toFixed(2).replace(/0+$/, '').replace(/\.$/, '');
  return `${text}${units[i]}`;
}

/**
 * Split rate for the cat-ear floating monitor (`{ value: "12.8", unit: "MB/s" }`).
 * Keeps one decimal below 100 to avoid horizontal layout jitter.
 */
export function splitCompactRate(bytesPerSec: number): { value: string; unit: string } {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec <= 0) {
    return { value: '0', unit: 'B/s' };
  }
  if (bytesPerSec < 1024) {
    return { value: String(Math.round(bytesPerSec)), unit: 'B/s' };
  }
  const units = ['KB/s', 'MB/s', 'GB/s', 'TB/s'];
  let v = bytesPerSec / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  const value = v >= 100 ? String(Math.round(v)) : v.toFixed(1);
  return { value, unit: units[i] };
}

/** `HH:MM:SS` wall-clock uptime (the status card shows a running clock). */
export function formatClock(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) {
    return '—';
  }
  const s = Math.floor(seconds);
  const pad = (x: number) => String(x).padStart(2, '0');
  return `${pad(Math.floor(s / 3600))}:${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`;
}

/** "3 分钟前" / "2 天前" from a unix timestamp (seconds). */
export function formatAgo(sec: number | null | undefined): string {
  if (!sec) return '—';
  const ms = Date.now() - sec * 1000;
  if (!Number.isFinite(ms) || ms < 0) return '刚刚';
  const min = Math.floor(ms / 60_000);
  if (min < 1) return '刚刚';
  if (min < 60) return `${min} 分钟前`;
  const h = Math.floor(min / 60);
  if (h < 24) return `${h} 小时前`;
  return `${Math.floor(h / 24)} 天前`;
}

/** First character of a name, upper-cased — the tile badge in group lists. */
export function initialOf(name: string): string {
  const t = name.trim();
  if (!t) return '?';
  // Skip a leading emoji / symbol run so "🚀 节点选择" shows "节".
  const m = t.match(/[\p{L}\p{N}]/u);
  return (m ? m[0] : t[0]).toUpperCase();
}

export function formatDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return '—';
  const s = Math.floor(seconds);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${s % 60}s`;
  const h = Math.floor(m / 60);
  return `${h}h ${m % 60}m`;
}

export function formatUnixTime(sec: number | null | undefined): string {
  if (!sec) return '—';
  const d = new Date(sec * 1000);
  if (Number.isNaN(d.getTime())) return '—';
  const pad = (x: number) => String(x).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function daysUntil(sec: number | null | undefined): number | null {
  if (!sec) return null;
  const ms = sec * 1000 - Date.now();
  if (ms <= 0) return 0;
  return Math.ceil(ms / 86_400_000);
}

// ---- Subscription quota (shared by dashboard, profiles page and drawer) ----

/** Used share of a quota, 0–100 and never rounded to whole percent. */
export function quotaPercent(used: number, total: number): number {
  if (!Number.isFinite(used) || !Number.isFinite(total) || total <= 0 || used <= 0) return 0;
  return Math.min(100, (used / total) * 100);
}

/**
 * Width (%) of a quota bar: the real percentage, except that any non-zero
 * usage keeps a visible sliver (≥ 2%) — 1.13 GB of 1 TB is 0.11%, which would
 * otherwise round to a 0 px bar.
 */
export function quotaBarWidth(used: number, total: number): number {
  const pct = quotaPercent(used, total);
  return pct > 0 ? Math.max(2, pct) : 0;
}

/** `0.1%` / `<0.1%` / `37%` / `0%` / `—` — fresh usage never reads as 0%. */
export function formatQuotaPercent(used: number, total: number): string {
  if (!Number.isFinite(total) || total <= 0) return '—';
  const pct = quotaPercent(used, total);
  if (pct <= 0) return '0%';
  if (pct < 1) return pct < 0.1 ? '<0.1%' : `${pct.toFixed(1)}%`;
  if (pct < 10) return `${pct.toFixed(1)}%`;
  return `${Math.round(pct)}%`;
}

/**
 * 5-point binomial smoothing for the live traffic sparkline. A single noisy
 * 12 KB/s sample between idle ticks must read as a soft mound, not a needle.
 * Returns a copy; arrays shorter than 3 samples are returned unchanged.
 */
export function smoothTraffic(values: number[]): number[] {
  if (values.length < 3) return values.slice();
  const weights = [1, 4, 6, 4, 1];
  return values.map((_, i) => {
    let sum = 0;
    let wsum = 0;
    for (let k = -2; k <= 2; k += 1) {
      const j = i + k;
      if (j < 0 || j >= values.length) continue;
      const w = weights[k + 2];
      sum += values[j] * w;
      wsum += w;
    }
    return sum / wsum;
  });
}

/** Latency colour bucket: green < 150ms, amber < 400ms, red otherwise. */
export function delayClass(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || ms <= 0) return 'delay-none';
  if (ms < 150) return 'delay-good';
  if (ms < 400) return 'delay-mid';
  return 'delay-bad';
}

/**
 * Generate a unique profile id (`^[A-Za-z0-9_-]{1,64}$`).
 *
 * Uses the full millisecond timestamp in base36 plus random suffix characters
 * (never `slice(-4)` of `Date.now()`, which repeats every ~28 minutes) and skips
 * ids already present in `existingIds` so a non-ASCII name or rapid repeat can
 * never overwrite an existing subscription.
 */
export function slugifyId(
  name: string,
  existingIds?: Iterable<string>,
  random: () => number = Math.random,
  nowMs: number = Date.now(),
): string {
  const base = name
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 24)
    .replace(/-+$/g, '');
  const taken = new Set(existingIds ?? []);
  const stamp = Math.max(0, Math.floor(nowMs)).toString(36);
  const head = base || 'p';
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const rand = Math.floor(random() * 36 ** 5)
      .toString(36)
      .padStart(5, '0')
      .slice(0, 5);
    const extra = attempt > 0 ? attempt.toString(36) : '';
    const id = `${head}-${stamp}-${rand}${extra}`.slice(0, 64);
    if (!taken.has(id)) return id;
  }
  // Deterministic fallback if `random` is stubbed to a constant and collides.
  return `${head}-${stamp}-${Math.floor(Math.random() * 36 ** 6).toString(36).padStart(6, '0')}`.slice(0, 64);
}
