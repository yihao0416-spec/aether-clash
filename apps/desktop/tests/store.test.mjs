import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

// Exercise the real Svelte runes and IPC wrappers without a WebView or a kernel.
const [bundle] = await build({
  root: fileURLToPath(new URL('..', import.meta.url)),
  logLevel: 'silent',
  build: {
    write: false,
    lib: { entry: 'src/lib/store.svelte.ts', formats: ['es'], fileName: 'store' },
  },
});
const code = bundle.output.find((file) => file.type === 'chunk' && file.isEntry).code;
const { store } = await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
const running = { kernel_state: 'running', proxy_allowed: true, mode: 'direct', last_good: 'v0001' };
const storage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');

afterEach(() => {
  store.stopAllUpdateTimers();
  store.stopPolling();
  store.dismissToast();
  store.setPollSurface('main');
  store.go('dashboard');
  delete globalThis.window;
  if (storage) Object.defineProperty(globalThis, 'localStorage', storage);
  else delete globalThis.localStorage;
});

test('a live push wins over an older traffic ring and stats cannot roll back after reset', async () => {
  const ring = Promise.withResolvers();
  const oldStats = Promise.withResolvers();
  let stats = oldStats.promise;
  const invoke = async (key) => {
    if (key === 'traffic_recent') return ring.promise;
    if (key === 'traffic_stats') return stats;
    if (key === 'reset_traffic_stats') stats = { total: { up: 0 } };
  };
  globalThis.window = { __TAURI_INTERNALS__: { invoke } };
  store.status = running;
  const reads = [store.refreshTraffic(), store.refreshStats()];
  store.pushLiveTraffic({ up: 2, down: 3 });
  await store.resetStats();
  store.dismissToast();
  ring.resolve([{ up: 20, down: 30 }]);
  oldStats.resolve({ total: { up: 50 } });
  await Promise.all(reads);
  assert.deepEqual([store.totalUp, store.totalDown, store.stats.total.up], [2, 3, 0]);
});

test('stopping while the status read is pending prevents follow-up dashboard reads', async (t) => {
  const status = Promise.withResolvers();
  const calls = [];
  const invoke = async (key) => {
    calls.push(key);
    if (key === 'core_status') return status.promise;
    return [];
  };
  globalThis.window = { __TAURI_INTERNALS__: { invoke } };
  t.mock.timers.enable({ apis: ['setInterval'] });
  store.startPolling();
  t.mock.timers.tick(2000);
  store.stopPolling();
  status.resolve(running);
  await new Promise(setImmediate);
  assert.deepEqual(calls, ['core_status']);
});

test('one burst of node measurements shares a cache write and preserves all results', async () => {
  const writes = [];
  globalThis.localStorage = { getItem: () => null, setItem: (_, value) => writes.push(JSON.parse(value)) };
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (_, args) => Number(args.name) } };
  store.status = running;
  store.profiles = [{ meta: { id: 'one', active: true } }];
  const names = Array.from({ length: 100 }, (_, index) => String(index));
  const results = await store.testNodeDelays(names);
  assert.deepEqual(Object.keys(results), names);
  assert.deepEqual(writes.at(-1).delays, { ...results });
  assert.equal(writes.length, 1);
});

test('fast results are published while another node is pending, respecting newer shared results', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const slow = Promise.withResolvers();
  const invoke = async (_, args) => args.name === 'slow' ? slow.promise : 30;
  globalThis.window = { __TAURI_INTERNALS__: { invoke } };
  globalThis.localStorage = { getItem: () => null, setItem() {} };
  store.status = running;
  store.profiles = [{ meta: { id: 'two', active: true } }];
  const result = store.testNodeDelays(['fast', 'another', 'slow']);
  await new Promise(setImmediate);
  t.mock.timers.tick(50);
  store.setProxyDelay('another', 15);
  t.mock.timers.tick(50);
  assert.equal(store.proxyDelays.fast, 30);
  assert.equal(store.proxyDelays.another, 15);
  store.stopPolling();
  slow.resolve(90);
  assert.equal(await result, null);
  assert.equal(store.proxyDelays.slow, undefined);
});

test('dashboard and floating views use counts for the full snapshot, requests get every row', async () => {
  const rows = Array.from({ length: 300 }, (_, id) => ({ id, metadata: { network: 'tcp' } }));
  const invoke = async (cmd, args) => {
    assert.equal(cmd, 'connections');
    const limit = args?.limit;
    return limit == null ? { connections: rows } : { connections: rows.slice(0, limit), total: 300, tcp: 300 };
  };
  globalThis.window = { __TAURI_INTERNALS__: { invoke } };
  store.status = running;
  await store.refreshConnections();
  assert.equal(store.connections.length, 200);
  assert.equal(store.tcpCount, 300);
  store.go('logs');
  await store.refreshConnections();
  assert.equal(store.connections.length, 300);
  store.setPollSurface('floating-expanded');
  await store.refreshConnections();
  assert.equal(store.connections.length, 0);
  assert.equal(store.connectionCount, 300);
  store.status = null;
  await store.refreshConnections();
  assert.equal(store.connectionCount, 0);
});

test('the collapsed ball loads the active exit without running dashboard-only commands', async () => {
  const calls = [];
  const replies = {
    core_status: running,
    list_profiles: [{ meta: { id: 'one', active: true }, versions: ['v0001'] }],
    list_proxies: { GLOBAL: { type: 'Selector', now: 'JP', all: ['JP'] }, JP: { type: 'ss' } },
    get_rule_mode: 'global',
    traffic_recent: [{ up: 11, down: 23 }],
    app_prefs_get: {},
  };
  const invoke = async (command) => {
    calls.push(command);
    return replies[command];
  };
  globalThis.window = { __TAURI_INTERNALS__: { invoke } };
  store.setPollSurface('floating-collapsed');
  await store.bootstrap();
  assert.equal(store.outbound.node, 'JP');
  assert.equal(store.totalDown, 23);
  assert.deepEqual(calls.sort(), Object.keys(replies).sort());
  store.setPollSurface('floating-expanded');
  await store.refreshStatus();
  assert.ok(calls.includes('runtime_metrics'));
  assert.ok(calls.includes('mode_switch_active'));
});

test('a confirmed child selection does not imply its parent was switched', async () => {
  store.status = running;
  store.ruleMode = 'global';
  const map = {
    GLOBAL: { type: 'Selector', now: 'DIRECT', all: ['DIRECT', 'Sub'] },
    Sub: { type: 'Selector', now: 'JP', all: ['JP'] },
  };
  const child = { status: 'confirmed', matches: true, actual: 'JP', map };
  for (const parent of [
    { status: 'stale' },
    { status: 'failed' },
    { status: 'unconfirmed', map: null },
    { status: 'confirmed', matches: false, actual: 'DIRECT', map },
  ]) {
    const pick = async (group) => group === 'Sub' ? child : parent;
    const result = await store.pickAndRouteProxy('Sub', 'JP', { pick });
    assert.equal(result.status, parent.status);
    assert.equal(result.matches, false);
  }
  store.ruleMode = 'rule';
});

test('proxy polling reuses only a confirmed catalog, including after a selection or forced reload', async () => {
  store.status = running;
  const first = { GLOBAL: { type: 'Selector', now: 'A', all: ['A', 'B'] } };
  const next = { GLOBAL: { type: 'Selector', now: 'B', all: ['B', 'A'] } };
  const revisions = [];
  let reply = [1, first];
  const invoke = async (command, args) => {
    if (command === 'list_proxies') {
      revisions.push(args.revision);
      return reply;
    }
  };
  globalThis.window = { __TAURI_INTERNALS__: { invoke } };
  await store.refreshProxies(true);
  reply = [1, null];
  await store.refreshProxies();
  assert.equal(store.proxies, first);
  reply = [2, next];
  await store.refreshProxies();
  assert.equal(store.proxies, next);
  const old = Promise.withResolvers();
  reply = old.promise;
  const pending = store.refreshProxies();
  store.applyProxies(first);
  old.resolve([3, next]);
  await pending;
  assert.equal(store.proxies, first);
  reply = [4, {}];
  await store.refreshProxies();
  assert.equal(store.hasRecentProxies(), false);
  await store.refreshProxies(true);
  assert.deepEqual(revisions, [0, 1, 1, 2, 0, 0]);
});

test('manual checks joining a failed background update surface the failure once', async () => {
  const pending = new Map();
  const invoke = (key) => {
    assert.ok(!pending.has(key));
    pending.set(key, Promise.withResolvers());
    return pending.get(key).promise;
  };
  globalThis.window = { __TAURI_INTERNALS__: { invoke } };
  store.appUpdate = { status: 'idle', error: '', message: '' };
  const checks = [
    store.checkKernelUpdates({ silent: true }), store.checkKernelUpdates(),
    store.checkAppUpdates({ silent: true }), store.checkAppUpdates(),
  ];
  assert.equal(pending.size, 2);
  for (const request of pending.values()) request.reject(new Error('offline'));
  await Promise.all(checks);
  store.dismissToast();
  assert.equal(store.kernelUpdateError, 'offline');
  assert.equal(store.appUpdate.status, 'error');
  assert.equal(store.appUpdate.error, 'offline');
});

test('a stopped update timer stays stopped when an in-flight check completes', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const check = Promise.withResolvers();
  let checks = 0;
  const invoke = async (key) => {
    if (key === 'kernel_check_update') {
      checks++;
      return check.promise;
    }
    return {};
  };
  globalThis.window = { __TAURI_INTERNALS__: { invoke } };
  store.startAutoKernelUpdateLoop();
  t.mock.timers.tick(3500);
  store.stopAllUpdateTimers();
  check.resolve({ has_update: false });
  await new Promise(setImmediate);
  t.mock.timers.tick(3_600_000);
  assert.equal(checks, 1);
});
