import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';

const source = readFileSync(new URL('../src/lib/health-banner.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const {
  RULE_PROVIDER_WARNING_KEY,
  healthWarningKey,
  initialHealthAlertState,
  beginHealthCheck,
  applyHealthCheckResult,
  dismissHealthAlert,
  hydrateRuleWarningAck,
} = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);

test('healthWarningKey groups rule-provider warnings and keeps critical messages distinct', () => {
  assert.equal(
    healthWarningKey('有 5 个在线规则集尚未加载，部分分流可能受影响。正在自动重试，请检查规则源和网络连接。'),
    RULE_PROVIDER_WARNING_KEY,
  );
  assert.equal(
    healthWarningKey('有 1 个在线规则集尚未加载，部分分流可能受影响。正在自动重试，请检查规则源和网络连接。'),
    RULE_PROVIDER_WARNING_KEY,
  );
  const fatal = '内核似乎已异常退出，正在自动恢复系统代理…';
  assert.equal(healthWarningKey(fatal), fatal);
});

test('dismissing rule-provider warning stays hidden when count changes, but never hides critical alerts', () => {
  let state = initialHealthAlertState();
  let req;

  ({ state, req } = beginHealthCheck(state));
  let res = applyHealthCheckResult(
    state,
    req,
    '有 5 个在线规则集尚未加载，部分分流可能受影响。正在自动重试，请检查规则源和网络连接。',
  );
  state = res.state;
  assert.equal(res.refresh, true);
  assert.match(state.visible, /5 个/);

  // Count drops while banner is visible: update text without triggering refresh.
  ({ state, req } = beginHealthCheck(state));
  res = applyHealthCheckResult(
    state,
    req,
    '有 4 个在线规则集尚未加载，部分分流可能受影响。正在自动重试，请检查规则源和网络连接。',
  );
  state = res.state;
  assert.equal(res.refresh, false);
  assert.match(state.visible, /4 个/);

  // User clicks 「知道了」.
  state = dismissHealthAlert(state);
  assert.equal(state.visible, null);
  assert.equal(state.acked, RULE_PROVIDER_WARNING_KEY);

  // Count drops to 1: stays hidden.
  ({ state, req } = beginHealthCheck(state));
  res = applyHealthCheckResult(
    state,
    req,
    '有 1 个在线规则集尚未加载，部分分流可能受影响。正在自动重试，请检查规则源和网络连接。',
  );
  state = res.state;
  assert.equal(state.visible, null);
  assert.equal(res.refresh, false);

  // Critical alert still surfaces immediately.
  const fatal = '内核似乎已异常退出，正在自动恢复系统代理…';
  ({ state, req } = beginHealthCheck(state));
  res = applyHealthCheckResult(state, req, fatal);
  state = res.state;
  assert.equal(state.visible, fatal);
  assert.equal(res.refresh, true);
});

test('hydrateRuleWarningAck suppresses across restarts until recovery clears it', () => {
  let state = hydrateRuleWarningAck(initialHealthAlertState(), true);
  assert.equal(state.acked, RULE_PROVIDER_WARNING_KEY);

  let req;
  ({ state, req } = beginHealthCheck(state));
  let res = applyHealthCheckResult(
    state,
    req,
    '有 1 个在线规则集尚未加载，部分分流可能受影响。正在自动重试，请检查规则源和网络连接。',
  );
  state = res.state;
  assert.equal(state.visible, null);
  assert.equal(res.refresh, false);

  // Recovery clears acknowledgement.
  ({ state, req } = beginHealthCheck(state));
  res = applyHealthCheckResult(state, req, null);
  state = res.state;
  assert.equal(state.acked, null);
  assert.equal(state.probeActive, false);

  // Relapse alerts again.
  ({ state, req } = beginHealthCheck(state));
  res = applyHealthCheckResult(
    state,
    req,
    '有 2 个在线规则集尚未加载，部分分流可能受影响。正在自动重试，请检查规则源和网络连接。',
  );
  state = res.state;
  assert.match(state.visible, /2 个/);
  assert.equal(res.refresh, true);

  // Clearing acked flag explicitly resets only rule-provider ack.
  state = hydrateRuleWarningAck({ ...initialHealthAlertState(), acked: RULE_PROVIDER_WARNING_KEY }, false);
  assert.equal(state.acked, null);
});
