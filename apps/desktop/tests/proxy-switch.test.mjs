// Regression tests for the race-safe node-switch coordinator
// (`src/lib/proxy-switch.ts`).
//
// These cover the two timing failures from review:
//   A. the first readback throws after a successful switch — retry, never
//      compare against the stale pre-switch map;
//   B. a slow readback from click #1 arrives after click #2 — it must be
//      dropped, leaving click #2's selection and toast intact.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';

const source = readFileSync(new URL('../src/lib/proxy-switch.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const { verifyProxyReadback, ProxySwitchCoordinator } = await import(
  `data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`
);

const map = (now, extra = {}) => ({
  GLOBAL: { type: 'Selector', now, all: [now, '新加坡', '东京', ...Object.keys(extra)] },
  ...extra,
});

const flush = async () => {
  for (let i = 0; i < 12; i += 1) await Promise.resolve();
};

test('A: a failed first readback is retried instead of using the stale cache', async () => {
  let calls = 0;
  const result = await verifyProxyReadback({
    group: 'GLOBAL',
    expected: '东京',
    isCurrent: () => true,
    sleep: async () => {},
    list: async () => {
      calls += 1;
      if (calls === 1) throw new Error('transient list_proxies failure');
      return map('东京');
    },
  });
  assert.equal(calls, 2);
  assert.equal(result.status, 'confirmed');
  assert.equal(result.actual, '东京');
  assert.equal(result.matches, true);
});

test('A2: if every readback fails, report unconfirmed without a cached map', async () => {
  let calls = 0;
  const result = await verifyProxyReadback({
    group: 'GLOBAL',
    expected: '东京',
    isCurrent: () => true,
    retries: 2,
    retryDelayMs: 0,
    sleep: async () => {},
    list: async () => {
      calls += 1;
      throw new Error('kernel still restarting');
    },
  });
  assert.equal(calls, 3);
  assert.deepEqual(result, { status: 'unconfirmed', map: null });
});

test('readback reports the actual node when the kernel re-picks (url-test)', async () => {
  const result = await verifyProxyReadback({
    group: 'GLOBAL',
    expected: '东京',
    isCurrent: () => true,
    list: async () => map('新加坡'),
  });
  assert.equal(result.status, 'confirmed');
  assert.equal(result.actual, '新加坡');
  assert.equal(result.matches, false);
});

test('a missing now is retried, then reported as unconfirmed with the latest valid map', async () => {
  let calls = 0;
  const result = await verifyProxyReadback({
    group: 'GLOBAL',
    expected: '东京',
    isCurrent: () => true,
    retries: 1,
    retryDelayMs: 0,
    sleep: async () => {},
    list: async () => {
      calls += 1;
      return calls === 1 ? { GLOBAL: { type: 'Selector' } } : map('东京');
    },
  });
  assert.equal(calls, 2);
  assert.equal(result.status, 'confirmed');

  let calls2 = 0;
  const valid = map('东京');
  const unconfirmed = await verifyProxyReadback({
    group: 'MISSING',
    expected: '东京',
    isCurrent: () => true,
    retries: 1,
    retryDelayMs: 0,
    sleep: async () => {},
    list: async () => {
      calls2 += 1;
      return valid;
    },
  });
  assert.equal(calls2, 2);
  assert.equal(unconfirmed.status, 'unconfirmed');
  assert.equal(unconfirmed.map, valid);
});

test('B: a late readback from the first click cannot overwrite the second click', async () => {
  const listResolvers = [];
  const coordinator = new ProxySwitchCoordinator({
    session: () => 7,
    select: async () => true,
    list: () =>
      new Promise((resolve) => {
        listResolvers.push(resolve);
      }),
    retryDelayMs: 0,
    sleep: async () => {},
  });

  const first = coordinator.pick('GLOBAL', '新加坡');
  await flush();
  assert.equal(listResolvers.length, 1, 'first readback is in flight');

  const second = coordinator.pick('GLOBAL', '东京');
  await flush();
  assert.equal(listResolvers.length, 2, 'second readback is in flight');

  // Second click completes first (110 ms later in the real repro).
  listResolvers[1](map('东京'));
  const r2 = await second;
  assert.equal(r2.status, 'confirmed');
  assert.equal(r2.actual, '东京');
  assert.equal(r2.matches, true);

  // First readback arrives 540 ms later with the old Singapore snapshot.
  listResolvers[0](map('新加坡'));
  const r1 = await first;
  assert.deepEqual(r1, { status: 'stale' });
});

test('a readback from a previous kernel session is dropped', async () => {
  let session = 1;
  let resolveList;
  const coordinator = new ProxySwitchCoordinator({
    session: () => session,
    select: async () => true,
    list: () =>
      new Promise((resolve) => {
        resolveList = resolve;
      }),
  });
  const p = coordinator.pick('GLOBAL', '东京');
  await flush();
  session = 2; // kernel restarted while list_proxies was in flight
  resolveList(map('东京'));
  assert.deepEqual(await p, { status: 'stale' });
});

test('a newer reload invalidates an in-flight pick readback', async () => {
  let resolveList;
  const coordinator = new ProxySwitchCoordinator({
    session: () => 0,
    select: async () => true,
    list: () =>
      new Promise((resolve) => {
        resolveList = resolve;
      }),
  });
  const p = coordinator.pick('GLOBAL', '东京');
  await flush();
  const reload = coordinator.beginMapRead();
  assert.equal(reload.isCurrent(), true);
  resolveList(map('东京'));
  assert.deepEqual(await p, { status: 'stale' });
});

test('select calls are applied in click order so the last click wins', async () => {
  let current = '旧节点';
  const selectResolvers = [];
  const coordinator = new ProxySwitchCoordinator({
    session: () => 0,
    select: (group, name) =>
      new Promise((resolve) => {
        selectResolvers.push(() => {
          current = name;
          resolve(true);
        });
      }),
    list: async () => map(current),
    retryDelayMs: 0,
    sleep: async () => {},
  });

  const first = coordinator.pick('GLOBAL', '新加坡');
  await flush();
  assert.equal(selectResolvers.length, 1);

  const second = coordinator.pick('GLOBAL', '东京');
  await flush();
  assert.equal(selectResolvers.length, 1, 'second select waits for the first select');

  selectResolvers[0]();
  await flush();
  assert.equal(selectResolvers.length, 2, 'second select runs after the first finishes');
  selectResolvers[1]();

  const r2 = await second;
  const r1 = await first;
  assert.equal(r2.status, 'confirmed');
  assert.equal(r2.actual, '东京');
  assert.deepEqual(r1, { status: 'stale' });
  assert.equal(current, '东京');
});

test('a failed select reports failed and never starts a readback', async () => {
  let lists = 0;
  const coordinator = new ProxySwitchCoordinator({
    session: () => 0,
    select: async () => false,
    list: async () => {
      lists += 1;
      return map('东京');
    },
  });
  assert.deepEqual(await coordinator.pick('GLOBAL', '东京'), { status: 'failed' });
  assert.equal(lists, 0);
});

test('a queued select is dropped before calling select when kernel session changes', async () => {
  let session = 1;
  const called = [];
  const selectResolvers = [];
  const coordinator = new ProxySwitchCoordinator({
    session: () => session,
    select: (group, name) => {
      called.push({ session, group, name });
      return new Promise((resolve) => {
        selectResolvers.push(() => resolve(true));
      });
    },
    list: async () => map('东京'),
    retryDelayMs: 0,
    sleep: async () => {},
  });

  const first = coordinator.pick('GLOBAL', '新加坡');
  await flush();
  assert.equal(called.length, 1);

  // Queue a second select while the first is still running, then restart kernel.
  const second = coordinator.pick('GLOBAL', '东京');
  await flush();
  assert.equal(called.length, 1, 'second select is queued behind the first');

  session = 2; // new kernel session before second select dequeues
  selectResolvers[0]();
  await flush();

  const [r1, r2] = await Promise.all([first, second]);
  assert.deepEqual(r1, { status: 'stale' });
  assert.deepEqual(r2, { status: 'stale' });
  assert.equal(called.length, 1, 'queued select must not fire into the new session');
});
