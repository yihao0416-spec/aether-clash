import test from 'node:test';
import assert from 'node:assert/strict';
import {
  defaultSpeedTestPrefs,
  formatSecondarySpeed,
  formatSpeed,
  isSpeedTestRunning,
  sanitizeSpeedTestHistory,
  sanitizeSpeedTestPrefs,
  speedCurve,
  SPEEDTEST_HISTORY_LIMIT,
  splitSpeed,
  validateSpeedTestUrl,
} from '../src/lib/speedtest.ts';

test('splitSpeed and formatSpeed format MB/s and Mbps cleanly', () => {
  assert.deepEqual(splitSpeed(null, 'MBps'), { value: '—', unit: '' });
  assert.deepEqual(splitSpeed(-1, 'Mbps'), { value: '—', unit: '' });
  assert.equal(formatSpeed(0, 'MBps'), '0 B/s');
  assert.equal(formatSpeed(10 * 1024 * 1024, 'MBps'), '10.0 MB/s');
  assert.equal(formatSpeed(12_500_000, 'Mbps'), '100 Mbps');
  assert.equal(formatSpeed(1_500_000, 'Mbps'), '12.0 Mbps');
  assert.equal(formatSecondarySpeed(12_500_000, 'MBps'), '100 Mbps');
});

test('validateSpeedTestUrl accepts http/https only', () => {
  assert.equal(validateSpeedTestUrl(' https://speed.cloudflare.com/__down?bytes=1000 '), 'https://speed.cloudflare.com/__down?bytes=1000');
  assert.equal(validateSpeedTestUrl('http://127.0.0.1:8080/test.bin'), 'http://127.0.0.1:8080/test.bin');
  assert.equal(validateSpeedTestUrl('ftp://example.com/file'), null);
  assert.equal(validateSpeedTestUrl('not a url'), null);
  assert.equal(validateSpeedTestUrl(''), null);
});

test('sanitizeSpeedTestPrefs normalizes corrupt input', () => {
  assert.deepEqual(sanitizeSpeedTestPrefs(null), defaultSpeedTestPrefs());
  assert.deepEqual(
    sanitizeSpeedTestPrefs({
      unit: 'Mbps',
      preset: 'standard',
      threads: 'single',
      endpointKind: 'custom',
      customDownUrl: 'https://example.com/down',
      customUpUrl: 123,
    }),
    {
      unit: 'Mbps',
      preset: 'standard',
      threads: 'single',
      endpointKind: 'custom',
      customDownUrl: 'https://example.com/down',
      customUpUrl: '',
    },
  );
});

test('sanitizeSpeedTestHistory deduplicates and caps at limit', () => {
  const raw = Array.from({ length: 8 }, (_, i) => ({
    runId: i + 1,
    finishedAt: 1700000000 + i,
    targetKind: i % 2 === 0 ? 'node' : 'current_exit',
    targetName: `Node ${i + 1}`,
    preset: 'light',
    threads: 'multi',
    endpointLabel: 'Cloudflare',
    pingMs: 42,
    jitterMs: 3.1,
    downAvgBps: 1000 * (i + 1),
    downPeakBps: 1200 * (i + 1),
    upAvgBps: 500 * (i + 1),
    upPeakBps: 600 * (i + 1),
    totalBytes: 1024 * 1024,
  }));
  // Duplicate first item + invalid item should be dropped.
  const cleaned = sanitizeSpeedTestHistory([raw[0], raw[0], { bad: true }, ...raw.slice(1)]);
  assert.equal(cleaned.length, SPEEDTEST_HISTORY_LIMIT);
  assert.equal(cleaned[0].targetName, 'Node 1');
  assert.equal(cleaned[1].targetName, 'Node 2');
});

test('speedCurve and isSpeedTestRunning behave accurately', () => {
  assert.equal(speedCurve([]).line, '');
  const curve = speedCurve(
    [
      { elapsed_ms: 0, bytes_per_sec: 0 },
      { elapsed_ms: 500, bytes_per_sec: 2_000_000 },
      { elapsed_ms: 1000, bytes_per_sec: 5_000_000 },
      { elapsed_ms: 1500, bytes_per_sec: 4_500_000 },
    ],
    5000,
  );
  assert.ok(curve.line.startsWith('M'));
  assert.ok(curve.area.endsWith('Z'));
  assert.equal(curve.coords.length, 4);
  assert.equal(curve.peakBps, 5_000_000);

  assert.equal(isSpeedTestRunning('preparing'), true);
  assert.equal(isSpeedTestRunning('ping'), true);
  assert.equal(isSpeedTestRunning('download'), true);
  assert.equal(isSpeedTestRunning('upload'), true);
  assert.equal(isSpeedTestRunning('done'), false);
  assert.equal(isSpeedTestRunning('idle'), false);
  assert.equal(isSpeedTestRunning('cancelled'), false);
  assert.equal(isSpeedTestRunning('error'), false);
});
