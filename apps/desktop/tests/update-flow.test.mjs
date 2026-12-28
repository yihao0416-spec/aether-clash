import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';

const source = readFileSync(new URL('../src/lib/update-flow.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const { shouldPollAppUpdateStatus, failedCheckSnapshot, SingleFlight } = await import(
  `data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`
);

test('shouldPollAppUpdateStatus polls checking and downloading only', () => {
  assert.equal(shouldPollAppUpdateStatus('checking'), true);
  assert.equal(shouldPollAppUpdateStatus('downloading'), true);
  for (const s of ['idle', 'available', 'ready', 'up_to_date', 'error', 'applying', '', null, undefined]) {
    assert.equal(shouldPollAppUpdateStatus(s), false, `status=${String(s)}`);
  }
});

test('failedCheckSnapshot never leaves status stuck in checking', () => {
  const checking = { status: 'checking', error: '', message: '正在检查…' };
  const manual = failedCheckSnapshot(checking, 'network down', false);
  assert.equal(manual.status, 'error');
  assert.equal(manual.error, 'network down');
  assert.match(manual.message, /network down/);

  const silentChecking = failedCheckSnapshot(checking, 'timeout', true);
  assert.equal(silentChecking.status, 'idle');

  const prevAvail = { status: 'available', error: '', message: '发现新版本' };
  const silentAvail = failedCheckSnapshot(prevAvail, 'timeout', true);
  assert.equal(silentAvail.status, 'available');

  assert.equal(failedCheckSnapshot(null, 'boom', false), null);
});

test('SingleFlight coalesces silent and manual update checks onto one real IPC result', async () => {
  const gate = new SingleFlight();
  let calls = 0;
  let resolveReal;
  const factory = () => {
    calls += 1;
    return new Promise((resolve) => {
      resolveReal = resolve;
    });
  };

  const silentCall = gate.run(factory);
  assert.equal(gate.inFlight, true);
  const manualCall = gate.run(factory);
  assert.equal(calls, 1, 'concurrent callers must share one IPC request');

  resolveReal({ status: 'available', latestVersion: '0.1.8' });
  const [r1, r2] = await Promise.all([silentCall, manualCall]);
  assert.deepEqual(r1, { status: 'available', latestVersion: '0.1.8' });
  assert.deepEqual(r2, { status: 'available', latestVersion: '0.1.8' });
  assert.equal(gate.inFlight, false);

  const next = await gate.run(async () => {
    calls += 1;
    return { status: 'up_to_date' };
  });
  assert.equal(calls, 2);
  assert.deepEqual(next, { status: 'up_to_date' });
});
