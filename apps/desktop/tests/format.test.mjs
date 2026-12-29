// Regression tests for the pure formatting helpers (`src/lib/format.ts`).

import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  formatCompactRate,
  splitCompactRate,
  splitBytes,
  formatBytes,
  delayClass,
  quotaPercent,
  quotaBarWidth,
  formatQuotaPercent,
  smoothTraffic,
  trafficChart,
  slugifyId,
} from '../src/lib/format.ts';

test('traffic charts share a scale and preserve the raw readings at both baselines', () => {
  const points = [{ up: 0, down: 20 }, { up: 2048, down: 10 }, { up: 0, down: 0 }];
  const dashboard = trafficChart(points, 35);
  const traffic = trafficChart(points, 34.5);
  assert.equal(dashboard.maxRate, 2048 * 1.3);
  assert.equal(traffic.down.coords[1].raw, 10);
  assert.equal(dashboard.up.tip.x, 99);
  assert.equal(dashboard.up.tip.y - traffic.up.tip.y, 0.5);
  assert.equal(trafficChart(points.slice(0, 1), 35).up.line, '');
  assert.equal(trafficChart([], 35).down.tip, null);
});

test('formatCompactRate keeps the floating ball read-out short and bounded', () => {
  // Invalid / idle samples always read as zero — never "NaN", "-1B" or "∞".
  for (const bad of [0, -1, -1024, Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
    assert.equal(formatCompactRate(bad), '0B');
  }
  assert.equal(formatCompactRate(1), '1B');
  assert.equal(formatCompactRate(512), '512B');
  assert.equal(formatCompactRate(1023), '1023B');
});

test('slugifyId never collides for Chinese names at the same millisecond and respects existing ids', () => {
  const now = 1_750_000_000_000;
  const a = slugifyId('我的机场', [], () => 0.1, now);
  const b = slugifyId('另一个中文名', [a], () => 0.1, now);
  assert.notEqual(a, b, 'same-ms constant random must still produce distinct id when first is taken');
  const ids = new Set([a]);
  const c = slugifyId('第三个', ids, () => 0.1, now);
  assert.ok(!ids.has(c));
  for (const id of [a, b, c, slugifyId('Airport 01!!', undefined, Math.random, now), slugifyId('!!!')]) {
    assert.match(id, /^[A-Za-z0-9_-]{1,64}$/);
  }
  // Two random draws with real Math.random at identical Date.now() are distinct.
  const r1 = slugifyId('p', [], undefined, now);
  const r2 = slugifyId('p', [], undefined, now);
  assert.notEqual(r1, r2);
});

test('formatCompactRate uses K / M / G with at most one decimal above 10', () => {
  assert.equal(formatCompactRate(1024), '1K');
  assert.equal(formatCompactRate(1.5 * 1024), '1.5K');
  assert.equal(formatCompactRate(10 * 1024), '10K');
  assert.equal(formatCompactRate(10.5 * 1024), '10.5K');
  // The sphere is only 60 px wide: 388 KB/s must not grow a decimal.
  assert.equal(formatCompactRate(388 * 1024), '388K');
  assert.equal(formatCompactRate(1024 * 1024), '1M');
  assert.equal(formatCompactRate(1.2 * 1024 * 1024), '1.2M');
  assert.equal(formatCompactRate(1024 * 1024 * 1024), '1G');
  // Even absurd samples stay in the compact shape.
  assert.equal(formatCompactRate(5 * 1024 ** 4), '5T');
});

test('formatCompactRate never exceeds five characters for realistic rates', () => {
  for (const bytes of [0, 999, 1024, 12_345, 99_999, 388 * 1024, 9.9 * 1024 ** 2, 250 * 1024 ** 2]) {
    const text = formatCompactRate(bytes);
    assert.match(text, /^\d+(\.\d)?[BKMGT]$/);
    assert.ok(text.length <= 5, `${bytes} -> ${text}`);
  }
});

test('splitCompactRate formats split numeric and unit parts for the cat-ear widget', () => {
  for (const bad of [0, -1, -1024, Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
    assert.deepEqual(splitCompactRate(bad), { value: '0', unit: 'B/s' });
  }
  assert.deepEqual(splitCompactRate(128), { value: '128', unit: 'B/s' });
  assert.deepEqual(splitCompactRate(1024), { value: '1.0', unit: 'KB/s' });
  assert.deepEqual(splitCompactRate(1.5 * 1024), { value: '1.5', unit: 'KB/s' });
  assert.deepEqual(splitCompactRate(388 * 1024), { value: '388', unit: 'KB/s' });
  assert.deepEqual(splitCompactRate(12.8 * 1024 ** 2), { value: '12.8', unit: 'MB/s' });
  assert.deepEqual(splitCompactRate(86.4 * 1024 ** 2), { value: '86.4', unit: 'MB/s' });
  assert.deepEqual(splitCompactRate(1.2 * 1024 ** 3), { value: '1.2', unit: 'GB/s' });
  assert.deepEqual(splitCompactRate(2.5 * 1024 ** 4), { value: '2.5', unit: 'TB/s' });
});

test('formatBytes / splitBytes keep their existing contracts', () => {
  assert.equal(formatBytes(null), '—');
  assert.equal(formatBytes(512), '512 B');
  assert.equal(formatBytes(1536), '1.50 KB');
  assert.deepEqual(splitBytes(512), { value: '512', unit: 'B' });
  assert.deepEqual(splitBytes(1536), { value: '1.50', unit: 'KB' });
});

test('quota helpers agree on fractional usage and keep a visible sliver', () => {
  const GB = 1024 ** 3;
  const TB = 1024 ** 4;
  const used = 1.13 * GB;
  // Dashboard showed 0.1% while 配置 rounded the bar width to 0% -> 0 px.
  assert.ok(Math.abs(quotaPercent(used, TB) - (1.13 / 1024) * 100) < 1e-9);
  assert.equal(formatQuotaPercent(used, TB), '0.1%');
  assert.equal(quotaBarWidth(used, TB), 2);
});

test('quota helpers cover empty, tiny, normal and invalid values', () => {
  assert.equal(quotaPercent(0, 1000), 0);
  assert.equal(quotaPercent(-5, 1000), 0);
  assert.equal(quotaPercent(5, 0), 0);
  assert.equal(quotaPercent(Number.NaN, 1000), 0);
  assert.equal(quotaPercent(2000, 1000), 100);
  assert.equal(quotaBarWidth(0, 1000), 0);
  assert.equal(quotaBarWidth(5, 1000), 2); // 0.5% -> min sliver
  assert.equal(quotaBarWidth(250, 1000), 25); // normal value untouched
  assert.equal(quotaBarWidth(2000, 1000), 100);
  assert.equal(formatQuotaPercent(0, 1000), '0%');
  assert.equal(formatQuotaPercent(0.4, 1000), '<0.1%');
  assert.equal(formatQuotaPercent(5, 1000), '0.5%');
  assert.equal(formatQuotaPercent(25, 1000), '2.5%');
  assert.equal(formatQuotaPercent(250, 1000), '25%');
  assert.equal(formatQuotaPercent(250, 0), '—');
});

test('smoothTraffic turns a lone low-rate sample into a soft mound', () => {
  // Short series are returned as a copy, never mutated.
  const two = [0, 12288];
  assert.deepEqual(smoothTraffic(two), two);
  assert.notEqual(smoothTraffic(two), two);

  const ring = Array.from({ length: 60 }, () => 0);
  ring[30] = 12288; // one 12 KB/s sample between idle ticks
  const smoothed = smoothTraffic(ring);
  assert.equal(smoothed.length, 60);
  // Peak is spread over neighbours and no longer touches 12288.
  assert.ok(Math.abs(smoothed[30] - 12288 * (6 / 16)) < 1e-6);
  assert.ok(Math.abs(smoothed[29] - 12288 * (4 / 16)) < 1e-6);
  assert.ok(Math.abs(smoothed[28] - 12288 * (1 / 16)) < 1e-6);
  assert.ok(Math.max(...smoothed) < 12288 / 2);
  // Non-negative input stays non-negative everywhere.
  assert.ok(smoothed.every((v) => v >= 0));
  // A flat series stays flat.
  assert.deepEqual(smoothTraffic([500, 500, 500, 500]), [500, 500, 500, 500]);
});

test('delayClass thresholds are unchanged', () => {
  assert.equal(delayClass(undefined), 'delay-none');
  assert.equal(delayClass(null), 'delay-none');
  assert.equal(delayClass(0), 'delay-none');
  assert.equal(delayClass(-1), 'delay-none');
  assert.equal(delayClass(80), 'delay-good');
  assert.equal(delayClass(149), 'delay-good');
  assert.equal(delayClass(150), 'delay-mid');
  assert.equal(delayClass(300), 'delay-mid');
  assert.equal(delayClass(400), 'delay-bad');
  assert.equal(delayClass(900), 'delay-bad');
});
