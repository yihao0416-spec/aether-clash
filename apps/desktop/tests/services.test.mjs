import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';

const source = readFileSync(new URL('../src/lib/services.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const {
  DEFAULT_SERVICES,
  DEFAULT_PINNED_SERVICES,
  MAX_PINNED_SERVICES,
  serviceHost,
  normalizeServiceUrl,
  sanitizeServicePrefs,
  resolveVisibleServices,
  resolvePinnedServices,
} = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);

test('DEFAULT_SERVICES ships 12 built-in connectivity targets', () => {
  assert.equal(DEFAULT_SERVICES.length, 12);
  const ids = new Set(DEFAULT_SERVICES.map((s) => s.id));
  assert.equal(ids.size, 12);
  for (const id of DEFAULT_PINNED_SERVICES) {
    assert.ok(ids.has(id));
  }
});

test('serviceHost extracts clean host without leading www', () => {
  assert.equal(serviceHost('https://www.google.com/generate_204'), 'google.com');
  assert.equal(serviceHost('https://github.com'), 'github.com');
  assert.equal(serviceHost('https://gemini.google.com'), 'gemini.google.com');
  assert.equal(serviceHost('not a url'), 'not a url');
});

test('normalizeServiceUrl validates http(s) and bare hostnames', () => {
  assert.equal(normalizeServiceUrl('example.com'), 'https://example.com/');
  assert.equal(normalizeServiceUrl('https://claude.ai/'), 'https://claude.ai/');
  assert.equal(normalizeServiceUrl('http://api.example.org:8080/ping'), 'http://api.example.org:8080/ping');
  assert.equal(normalizeServiceUrl(''), null);
  assert.equal(normalizeServiceUrl('ftp://example.com'), null);
  assert.equal(normalizeServiceUrl('javascript:alert(1)'), null);
  assert.equal(normalizeServiceUrl('localhost'), null);
});

test('sanitizeServicePrefs handles corrupt input, deduplication and pin cap', () => {
  const fallback = sanitizeServicePrefs(null);
  assert.deepEqual(fallback.pinned, [...DEFAULT_PINNED_SERVICES]);
  assert.deepEqual(fallback.hidden, []);
  assert.deepEqual(fallback.custom, []);

  const cleaned = sanitizeServicePrefs({
    pinned: ['claude', 'claude', 'gemini', 'netflix', 'spotify', 'discord'],
    hidden: ['google', 'google', 'missing-id'],
    custom: [
      { id: 'c1', label: 'My API', url: 'example.com/health' },
      { id: 'c1', label: 'Dup', url: 'dup.com' },
      { id: 'google', label: 'Shadow builtin', url: 'evil.com' },
      { id: 'c2', label: 'Bad URL', url: 'javascript:void(0)' },
    ],
  });
  assert.equal(cleaned.pinned.length, MAX_PINNED_SERVICES);
  assert.deepEqual(cleaned.pinned, ['claude', 'gemini', 'netflix', 'spotify']);
  assert.deepEqual(cleaned.hidden, ['google']);
  assert.equal(cleaned.custom.length, 1);
  assert.equal(cleaned.custom[0].id, 'c1');
  assert.equal(cleaned.custom[0].url, 'https://example.com/health');

  const visible = resolveVisibleServices(cleaned);
  assert.equal(visible.length, 12); // 11 built-ins + 1 custom
  assert.equal(visible.some((s) => s.id === 'google'), false);
  assert.equal(visible.some((s) => s.id === 'c1'), true);
});

test('resolvePinnedServices backfills up to 4 from visible services', () => {
  const prefs = sanitizeServicePrefs({
    pinned: ['claude', 'netflix'],
    hidden: ['google'],
    custom: [],
  });
  const pinned = resolvePinnedServices(prefs);
  assert.equal(pinned.length, 4);
  assert.deepEqual(
    pinned.map((s) => s.id),
    ['claude', 'netflix', 'github', 'youtube'],
  );
});
