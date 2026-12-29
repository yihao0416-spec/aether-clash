import type { SubscriptionUserinfo } from './ipc';

export function formatBytes(n: number | null | undefined): string {
  if (n === null || n === undefined || Number.isNaN(n)) return '—';
  if (n < 1024) return `${n} B`;
  const { value, unit } = splitBytes(n);
  return value + ' ' + unit;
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

export function expireDate(ts: number | null | undefined): string {
  return ts ? new Date(ts * 1000).toLocaleDateString('sv-SE') : '';
}

export function quotaOf(info: SubscriptionUserinfo | null) {
  if (!info) return null;
  const used = (info.upload ?? 0) + (info.download ?? 0);
  const total = info.total ?? 0;
  return {
    used, total,
    pct: quotaPercent(used, total),
    width: quotaBarWidth(used, total),
    pctText: formatQuotaPercent(used, total),
    days: daysUntil(info.expire),
  };
}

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

export function clamp(v: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, v));
}

/**
 * Catmull-Rom → cubic Bézier (tension 1/6) with control points clamped to
 * each segment's y-range: smooth curves, but never a dip below zero or an
 * overshoot above a neighbour that would draw a phantom spike.
 */
function smoothPath(pts: { x: number; y: number }[]): string {
  if (pts.length < 2) return '';
  let d = `M${pts[0].x.toFixed(2)},${pts[0].y.toFixed(2)}`;
  for (let i = 0; i < pts.length - 1; i += 1) {
    const p0 = pts[i - 1] ?? pts[i];
    const p1 = pts[i];
    const p2 = pts[i + 1];
    const p3 = pts[i + 2] ?? p2;
    const lo = Math.min(p1.y, p2.y);
    const hi = Math.max(p1.y, p2.y);
    const c1x = p1.x + (p2.x - p0.x) / 6;
    const c1y = clamp(p1.y + (p2.y - p0.y) / 6, lo, hi);
    const c2x = p2.x - (p3.x - p1.x) / 6;
    const c2y = clamp(p2.y - (p3.y - p1.y) / 6, lo, hi);
    d += ` C${c1x.toFixed(2)},${c1y.toFixed(2)} ${c2x.toFixed(2)},${c2y.toFixed(2)} ${p2.x.toFixed(2)},${p2.y.toFixed(2)}`;
  }
  return d;
}

export function scrubIndex(e: PointerEvent, count: number): number | null {
  if (count < 2) return null;
  const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
  if (rect.width <= 0) return null;
  const ratio = clamp((e.clientX - rect.left) / rect.width, 0, 1);
  return Math.round(ratio * (count - 1));
}

/** Both live charts use a 100 × 40 viewBox with slightly different baselines. */
export function trafficChart(samples: readonly { up: number; down: number }[], baseline: number) {
  let peakUp = 0;
  let peakDown = 0;
  for (const sample of samples) {
    peakUp = Math.max(peakUp, sample.up);
    peakDown = Math.max(peakDown, sample.down);
  }
  const peak = Math.max(peakUp, peakDown);
  const maxRate = samples.length < 2 ? 1024 : Math.max(1024, peak * 1.3);

  function track(direction: 'up' | 'down') {
    const raw = samples.length < 2 ? [] : samples.map((point) => point[direction]);
    const coords = smoothTraffic(raw).map((value, i) => ({
      x: 1 + (i / (raw.length - 1)) * 98,
      y: baseline - Math.min(1, value / maxRate) * 29,
      raw: raw[i],
    }));
    const line = smoothPath(coords);
    const area = line ? line + ' L99.00,40 L1.00,40 Z' : '';
    return { line, area, coords, tip: coords.at(-1) ?? null };
  }

  return { up: track('up'), down: track('down'), peakUp, peakDown, maxRate, hasFlow: peak > 0 };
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
  const stamp = clamp(Math.floor(nowMs), 0, Number.MAX_SAFE_INTEGER).toString(36);
  const head = base || 'p';
  const rand = Math.floor(random() * 36 ** 5).toString(36).padStart(5, '0').slice(0, 5);
  const prefix = `${head}-${stamp}-${rand}`;
  let id = prefix;
  for (let i = 1; taken.has(id); i++) id = prefix + i.toString(36);
  return id;
}
