// Pure speedtest helpers (formatting, validation, preferences, history, curve).
// Kept free of Svelte runes, DOM globals, and Tauri imports so Node can unit test it directly.

import { clamp, smoothTraffic } from './format.ts';

export type SpeedUnit = 'MBps' | 'Mbps';
export type SpeedTestPreset = 'light' | 'standard';
export type SpeedTestThreads = 'multi' | 'single';
export type SpeedTestEndpointKind = 'cloudflare' | 'custom';
export type SpeedTestStatus =
  | 'idle'
  | 'preparing'
  | 'ping'
  | 'download'
  | 'upload'
  | 'done'
  | 'cancelled'
  | 'error';

export interface SpeedTestPrefs {
  unit: SpeedUnit;
  preset: SpeedTestPreset;
  threads: SpeedTestThreads;
  endpointKind: SpeedTestEndpointKind;
  customDownUrl: string;
  customUpUrl: string;
}

export interface SpeedTestHistoryItem {
  runId: number;
  finishedAt: number;
  targetKind: 'current_exit' | 'node' | 'direct';
  targetName: string;
  preset: SpeedTestPreset;
  threads: SpeedTestThreads;
  endpointLabel: string;
  pingMs: number | null;
  jitterMs: number | null;
  downAvgBps: number;
  downPeakBps: number;
  upAvgBps: number;
  upPeakBps: number;
  totalBytes: number;
}

export interface SpeedTestSamplePoint {
  elapsed_ms: number;
  bytes_per_sec: number;
}

export const SPEEDTEST_HISTORY_LIMIT = 5;

export function defaultSpeedTestPrefs(): SpeedTestPrefs {
  return {
    unit: 'MBps',
    preset: 'light',
    threads: 'multi',
    endpointKind: 'cloudflare',
    customDownUrl: '',
    customUpUrl: '',
  };
}

export function isSpeedTestRunning(status: string | null | undefined): boolean {
  return status === 'preparing' || status === 'ping' || status === 'download' || status === 'upload';
}

export function speedTestPhaseLabel(status: string | null | undefined): string {
  switch (status) {
    case 'preparing':
      return '正在准备独立通道…';
    case 'ping':
      return '正在测试延迟与抖动…';
    case 'download':
      return '正在测试下行带宽…';
    case 'upload':
      return '正在测试上行带宽…';
    case 'done':
      return '测速完成';
    case 'cancelled':
      return '已停止';
    case 'error':
      return '测速失败';
    default:
      return '等待测速';
  }
}

export function splitSpeed(
  bytesPerSec: number | null | undefined,
  unit: SpeedUnit,
): { value: string; unit: string } {
  if (bytesPerSec === null || bytesPerSec === undefined || !Number.isFinite(bytesPerSec) || bytesPerSec < 0) {
    return { value: '—', unit: '' };
  }
  if (unit === 'Mbps') {
    const bits = bytesPerSec * 8;
    if (bits < 1_000) return { value: String(Math.round(bits)), unit: 'bps' };
    if (bits < 1_000_000) {
      const k = bits / 1_000;
      return { value: k >= 100 ? String(Math.round(k)) : k.toFixed(1), unit: 'Kbps' };
    }
    if (bits < 1_000_000_000) {
      const m = bits / 1_000_000;
      return { value: m >= 100 ? String(Math.round(m)) : m >= 10 ? m.toFixed(1) : m.toFixed(2), unit: 'Mbps' };
    }
    const g = bits / 1_000_000_000;
    return { value: g >= 10 ? g.toFixed(1) : g.toFixed(2), unit: 'Gbps' };
  }

  if (bytesPerSec < 1024) return { value: String(Math.round(bytesPerSec)), unit: 'B/s' };
  const units = ['KB/s', 'MB/s', 'GB/s'];
  let v = bytesPerSec / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return {
    value: v >= 100 ? String(Math.round(v)) : v >= 10 ? v.toFixed(1) : v.toFixed(2),
    unit: units[i],
  };
}

export function formatSpeed(bytesPerSec: number | null | undefined, unit: SpeedUnit): string {
  const { value, unit: u } = splitSpeed(bytesPerSec, unit);
  return u ? `${value} ${u}` : value;
}

export function formatSecondarySpeed(bytesPerSec: number | null | undefined, unit: SpeedUnit): string {
  const alt: SpeedUnit = unit === 'MBps' ? 'Mbps' : 'MBps';
  return formatSpeed(bytesPerSec, alt);
}

export function validateSpeedTestUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (/\s/.test(trimmed)) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    if (!parsed.hostname) return null;
    return trimmed;
  } catch {
    return null;
  }
}

export function sanitizeSpeedTestPrefs(raw: unknown): SpeedTestPrefs {
  const base = defaultSpeedTestPrefs();
  if (!raw || typeof raw !== 'object') return base;
  const o = raw as Record<string, unknown>;
  return {
    unit: o.unit === 'Mbps' ? 'Mbps' : 'MBps',
    preset: o.preset === 'standard' ? 'standard' : 'light',
    threads: o.threads === 'single' ? 'single' : 'multi',
    endpointKind: o.endpointKind === 'custom' ? 'custom' : 'cloudflare',
    customDownUrl: typeof o.customDownUrl === 'string' ? o.customDownUrl.slice(0, 512) : '',
    customUpUrl: typeof o.customUpUrl === 'string' ? o.customUpUrl.slice(0, 512) : '',
  };
}

export function sanitizeSpeedTestHistory(raw: unknown): SpeedTestHistoryItem[] {
  if (!Array.isArray(raw)) return [];
  const out: SpeedTestHistoryItem[] = [];
  const seen = new Set<string>();
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue;
    const o = item as Record<string, unknown>;
    const runId = typeof o.runId === 'number' && Number.isFinite(o.runId) ? o.runId : 0;
    const finishedAt = typeof o.finishedAt === 'number' && Number.isFinite(o.finishedAt) ? o.finishedAt : 0;
    const targetName = typeof o.targetName === 'string' ? o.targetName.trim() : '';
    if (!targetName || finishedAt <= 0) continue;
    const key = `${runId}-${finishedAt}-${targetName}`;
    if (seen.has(key)) continue;
    seen.add(key);
    const kind =
      o.targetKind === 'node' || o.targetKind === 'direct' ? o.targetKind : 'current_exit';
    out.push({
      runId,
      finishedAt,
      targetKind: kind,
      targetName,
      preset: o.preset === 'standard' ? 'standard' : 'light',
      threads: o.threads === 'single' ? 'single' : 'multi',
      endpointLabel: typeof o.endpointLabel === 'string' && o.endpointLabel.trim() ? o.endpointLabel : 'Cloudflare',
      pingMs: typeof o.pingMs === 'number' && Number.isFinite(o.pingMs) ? o.pingMs : null,
      jitterMs: typeof o.jitterMs === 'number' && Number.isFinite(o.jitterMs) ? o.jitterMs : null,
      downAvgBps: typeof o.downAvgBps === 'number' && Number.isFinite(o.downAvgBps) ? Math.max(0, o.downAvgBps) : 0,
      downPeakBps: typeof o.downPeakBps === 'number' && Number.isFinite(o.downPeakBps) ? Math.max(0, o.downPeakBps) : 0,
      upAvgBps: typeof o.upAvgBps === 'number' && Number.isFinite(o.upAvgBps) ? Math.max(0, o.upAvgBps) : 0,
      upPeakBps: typeof o.upPeakBps === 'number' && Number.isFinite(o.upPeakBps) ? Math.max(0, o.upPeakBps) : 0,
      totalBytes: typeof o.totalBytes === 'number' && Number.isFinite(o.totalBytes) ? Math.max(0, o.totalBytes) : 0,
    });
    if (out.length >= SPEEDTEST_HISTORY_LIMIT) break;
  }
  return out;
}

function buildSmoothPath(pts: { x: number; y: number }[]): string {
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

/** Smooth SVG waveform in a `100 × 44` viewBox for download / upload progress curves. */
export function speedCurve(
  samples: readonly SpeedTestSamplePoint[],
  maxDurationMs?: number,
): {
  line: string;
  area: string;
  coords: { x: number; y: number; elapsedMs: number; bps: number }[];
  peakBps: number;
  tip: { x: number; y: number; elapsedMs: number; bps: number } | null;
} {
  if (samples.length < 2) {
    return { line: '', area: '', coords: [], peakBps: 0, tip: null };
  }
  const rawBps = samples.map((s) => Math.max(0, s.bytes_per_sec));
  const peakBps = rawBps.reduce((m, v) => Math.max(m, v), 0);
  const maxRate = Math.max(1024, peakBps * 1.18);
  const lastElapsed = Math.max(1, samples[samples.length - 1].elapsed_ms);
  const spanMs = Math.max(lastElapsed, maxDurationMs ?? 0);
  const smoothed = smoothTraffic(rawBps);
  const coords = samples.map((s, i) => ({
    x: 1 + clamp(s.elapsed_ms / spanMs, 0, 1) * 98,
    y: 40 - Math.min(1, smoothed[i] / maxRate) * 34,
    elapsedMs: s.elapsed_ms,
    bps: rawBps[i],
  }));
  const line = buildSmoothPath(coords);
  const lastX = coords[coords.length - 1].x.toFixed(2);
  const area = line ? `${line} L${lastX},42 L${coords[0].x.toFixed(2)},42 Z` : '';
  return { line, area, coords, peakBps, tip: coords[coords.length - 1] ?? null };
}
