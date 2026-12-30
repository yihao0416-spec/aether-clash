import test from 'node:test';
import assert from 'node:assert/strict';
import {
  canProbeProxyEgress,
  createProfileActions,
  hasActivePendingLocalUpdate,
  hasUsableVersion,
  isKernelServing,
  isKernelTransitioning,
  isProfileServing,
  isProxyEngaged,
  kernelStatusText,
  pickDisplayProfile,
  pickKernelStartProfile,
  profileDisplayVersion,
  proxySwitchActive,
} from '../src/lib/profile-lifecycle.ts';
import {
  applyHealthCheckResult,
  applyStatusPoll,
  beginHealthCheck,
  dismissHealthAlert,
  initialHealthAlertState,
  resetHealthContext,
} from '../src/lib/health-banner.ts';

function makeProfile(overrides = {}) {
  const meta = {
    id: 'p-' + Math.random().toString(36).slice(2, 8),
    name: 'Test',
    url: null,
    user_agent: null,
    updated_at: 1700000000,
    userinfo: null,
    active: false,
    last_error: null,
    ...(overrides.meta ?? {}),
  };
  return {
    meta,
    versions: ['v0001'],
    active_version: null,
    last_good: null,
    local_source: null,
    ...overrides,
    meta,
  };
}

function makeDiscovered(overrides = {}) {
  return makeProfile({
    versions: ['v0001'],
    last_good: null,
    ...overrides,
    local_source: {
      source_path: 'C:/vpn/config.yaml',
      digest: 'abc',
      pending_version: 'v0001',
      applied_version: null,
      applied_digest: null,
      imported_at: 1700000000,
      synced_at: 1700000000,
      adopted: false,
      ...(overrides.local_source ?? {}),
    },
  });
}

function statusOf(kernel_state, mode = 'direct', proxy_allowed = true) {
  return {
    kernel_state,
    mode,
    proxy_allowed,
    last_good_valid: true,
    last_good: 'v0001',
    pending_mode: null,
  };
}

function makeReport(ok, error = null, profileId = 'p') {
  return {
    profile_id: profileId,
    version: ok ? 'v0002' : null,
    kind: 'clash_yaml',
    outcome: {
      ok,
      version: ok ? 'v0002' : null,
      gates: [
        { gate: 'G1', ok, detail: ok ? 'pass' : 'fetch failed' },
      ],
      error: ok ? null : error,
      rollback_failed: false,
    },
    error: ok ? null : error,
  };
}

/** Build mock deps with controllable exclusive lock and in-memory profile list. */
function makeDeps(initial = [], initialStatus = statusOf('stopped', 'direct', false)) {
  const calls = [];
  const notes = [];
  const state = {
    profiles: initial.slice(),
    status: initialStatus,
    lastReport: null,
  };
  let lockHeld = false;
  let nextUrlResult = () => makeReport(true);
  let nextPasteResult = () => makeReport(true);
  let nextSwitchResult = () => makeReport(true);
  const deps = {
    calls,
    notes,
    state,
    lockHeld,
    nextUrlResult: (fn) => (nextUrlResult = fn),
    nextPasteResult: (fn) => (nextPasteResult = fn),
    nextSwitchResult: (fn) => (nextSwitchResult = fn),
    runExclusive: async (label, fn) => {
      calls.push(['runExclusive', label]);
      if (lockHeld) return null;
      lockHeld = true;
      try {
        return await fn();
      } finally {
        lockHeld = false;
      }
    },
    api: {
      saveProfile: async (id, name, url, userAgent) => {
        assert.equal(lockHeld, true, 'saveProfile must run inside exclusive lock');
        calls.push(['saveProfile', id, name, url, userAgent]);
        state.profiles.push(makeProfile({ meta: { id, name, url, user_agent: userAgent } }));
      },
      importPasted: async (id, name) => {
        assert.equal(lockHeld, true, 'importPasted must run inside exclusive lock');
        calls.push(['importPasted', id, name]);
        state.profiles.push(makeProfile({ meta: { id, name } }));
        return nextPasteResult();
      },
      refreshProfile: async (id) => {
        calls.push(['refreshProfile', id]);
        return nextUrlResult();
      },
      switchProfile: async (id) => {
        assert.equal(lockHeld, true, 'switchProfile must run inside exclusive lock');
        calls.push(['switchProfile', id]);
        return nextSwitchResult();
      },
      reapplyProfile: async (id) => {
        calls.push(['reapplyProfile', id]);
        return makeReport(true);
      },
      syncLocalFile: async (id) => {
        calls.push(['syncLocalFile', id]);
        return { profile_id: id, version: 'v0002', kind: 'clash_yaml', digest: 'x', changed: true, pending: true, error: null };
      },
      adoptLocalProfile: async (id) => {
        calls.push(['adoptLocalProfile', id]);
      },
      removeProfile: async (id) => {
        calls.push(['removeProfile', id]);
        state.profiles = state.profiles.filter((p) => p.meta.id !== id);
      },
    },
    getProfiles: () => state.profiles,
    getStatus: () => state.status,
    refreshProfiles: async () => {
      calls.push(['refreshProfiles']);
    },
    refreshStatus: async () => {
      calls.push(['refreshStatus']);
    },
    notify: (kind, text, opts) => {
      notes.push({ kind, text, detail: opts?.detail ?? '' });
    },
    setLastReport: (r) => {
      state.lastReport = r;
    },
  };
  return deps;
}

test('kernel serving vs proxy engaged vs egress probing distinction', () => {
  assert.equal(isKernelServing(statusOf('verifying')), false);
  assert.equal(isKernelTransitioning(statusOf('verifying')), true);
  assert.equal(isKernelServing(statusOf('running', 'system_proxy', false)), false);
  assert.equal(isKernelServing(statusOf('running', 'direct')), true);

  // Kernel running in direct mode: NOT proxied, must not claim connected or probe proxy IP.
  const directMode = statusOf('running', 'direct');
  assert.equal(isKernelServing(directMode), true);
  assert.equal(isProxyEngaged(directMode), false);
  assert.equal(canProbeProxyEgress(directMode, 'rule'), false);

  // System proxy on + ruleMode direct: traffic still goes DIRECT, not via proxy.
  const ruleDirect = statusOf('running', 'system_proxy');
  assert.equal(isProxyEngaged(ruleDirect), true);
  assert.equal(canProbeProxyEgress(ruleDirect, 'direct'), false);
  assert.equal(canProbeProxyEgress(ruleDirect, 'rule'), true);
  assert.equal(isProxyEngaged(statusOf('running', 'tun')), true);
});

test('hasUsableVersion, pickKernelStartProfile and pickDisplayProfile never pick unusable/discovered blindly', () => {
  const brokenActive = makeProfile({ meta: { id: 'broken', name: '坏订阅', active: true }, last_good: null });
  const usableMine = makeProfile({ meta: { id: 'mine1', name: '我的订阅', active: false }, last_good: 'v0003' });
  const discovered = makeDiscovered();

  assert.equal(hasUsableVersion(brokenActive), false);
  // Discovered has pending_version locally, but start prefers usable own profile.
  assert.equal(pickKernelStartProfile([discovered, brokenActive, usableMine])?.meta.id, 'mine1');
  assert.equal(pickKernelStartProfile([brokenActive]), null, 'null when nothing usable');
  assert.equal(pickKernelStartProfile([discovered])?.meta.id, discovered.meta.id, 'fallback to usable discovered only when nothing else usable');
  assert.equal(hasUsableVersion(discovered), true, 'pending_version local version can be applied by switch');

  assert.equal(pickDisplayProfile([discovered, usableMine])?.meta.id, 'mine1');
  assert.equal(pickDisplayProfile([discovered]), null, 'never show unadopted discovered as current');
});

test('importUrlProfile cleans up failed fresh profile, refreshes inside lock, returns false and keeps old profiles', async () => {
  const existing = makeProfile({ meta: { id: 'old-1', name: '旧订阅' }, last_good: 'v0001' });
  const deps = makeDeps([existing]);
  deps.nextUrlResult(() => makeReport(false, 'fetch failed: timeout'));
  const actions = createProfileActions(deps);

  const ok = await actions.importUrlProfile({ name: '中文机场', url: 'https://example.com/sub', userAgent: '' });
  assert.equal(ok, false, 'failed import must return false so modal stays open');

  assert.equal(deps.state.profiles.length, 1, 'failed profile removed, old profile intact');
  assert.equal(deps.state.profiles[0].meta.id, 'old-1');
  const removed = deps.calls.filter((c) => c[0] === 'removeProfile');
  assert.equal(removed.length, 1);
  assert.notEqual(removed[0][1], 'old-1', 'never remove a pre-existing profile');

  // Refresh must have happened before the exclusive lock was released.
  assert.equal(deps.lockHeld, false);
  const refreshIdx = deps.calls.findIndex((c) => c[0] === 'refreshProfiles');
  assert.ok(refreshIdx > 0);

  const lastNote = deps.notes[deps.notes.length - 1];
  assert.equal(lastNote.kind, 'err');
  assert.match(lastNote.text + lastNote.detail, /timeout/);
});

test('a conflicting generated ID cannot overwrite or clean up an existing profile', async () => {
  const deps = makeDeps([makeProfile({ meta: { id: 'existing' } })]);
  deps.makeId = () => 'existing';
  const actions = createProfileActions(deps);
  assert.equal(await actions.importPastedProfile({ name: 'new', content: 'yaml' }), false);
  assert.equal(deps.calls.some(([op]) => ['importPasted', 'removeProfile'].includes(op)), false);
});

test('a failed rollback reports both errors and refreshes the remaining profiles', async () => {
  const deps = makeDeps();
  deps.nextUrlResult(() => makeReport(false, 'fetch error'));
  deps.api.removeProfile = async () => { throw new Error('disk busy'); };
  const actions = createProfileActions(deps);
  assert.equal(await actions.importUrlProfile({ name: 'sub', url: 'https://x.invalid/sub' }), false);
  assert.match(deps.notes.at(-1).text, /fetch error/);
  assert.match(deps.notes.at(-1).detail, /disk busy/);
  assert.ok(deps.calls.some(([op]) => op === 'refreshProfiles'));
});

test('importUrlProfile cleans up when backend throws, returns false', async () => {
  const deps = makeDeps();
  deps.api.refreshProfile = async () => {
    throw new Error('network unreachable');
  };
  const actions = createProfileActions(deps);
  const ok = await actions.importUrlProfile({ name: 'sub', url: 'https://x.invalid/sub' });
  assert.equal(ok, false);
  assert.equal(deps.state.profiles.length, 0);
  assert.equal(deps.calls.filter((c) => c[0] === 'removeProfile').length, 1);
});

test('importPastedProfile failure cleans up and does not remove existing data', async () => {
  const deps = makeDeps([makeProfile({ meta: { id: 'keep-me', name: 'Keep' } })]);
  deps.nextPasteResult(() => makeReport(false, 'invalid yaml'));
  const actions = createProfileActions(deps);
  const ok = await actions.importPastedProfile({ name: '测试', content: 'not: [valid' });
  assert.equal(ok, false);
  assert.deepEqual(deps.state.profiles.map((p) => p.meta.id), ['keep-me']);
});

test('runExclusive gate refusal produces ZERO side effects (no saveProfile / importPasted / switchProfile)', async () => {
  const deps = makeDeps([makeProfile({ meta: { id: 'p1', name: 'One' }, last_good: 'v1' })]);
  deps.runExclusive = async () => null; // gate refuses immediately
  const actions = createProfileActions(deps);

  assert.equal(await actions.importUrlProfile({ name: 'a', url: 'https://a.example' }), false);
  assert.equal(await actions.importPastedProfile({ name: 'a', content: 'proxies: []' }), false);
  assert.equal(await actions.switchProfileById('p1'), false);
  assert.equal(await actions.reapplyById('p1'), false);

  const forbidden = deps.calls.filter((c) => ['saveProfile', 'importPasted', 'switchProfile', 'reapplyProfile', 'removeProfile'].includes(c[0]));
  assert.deepEqual(forbidden, [], 'gate refusal must cause zero backend writes');
});

test('successful import explains next step when mode is direct, not claiming proxy connected', async () => {
  const deps = makeDeps([], statusOf('running', 'direct'));
  const actions = createProfileActions(deps);
  const ok = await actions.importUrlProfile({ name: '新机场', url: 'https://air.example/sub' });
  assert.equal(ok, true);
  const last = deps.notes[deps.notes.length - 1];
  assert.match(last.detail, /系统代理|虚拟网卡/, `expected next-step guidance, got ${JSON.stringify(last)}`);
  assert.ok(!/流量正通过代理转发/.test(last.detail), 'must not claim proxied when mode is direct');
  assert.ok(last.detail.includes('新机场'), 'toast names profile by name not slug id');

  // Now switch to system_proxy and verify it reports proxy active.
  deps.state.status = statusOf('running', 'system_proxy');
  await actions.importPastedProfile({ name: '第二份', content: 'proxies: []' });
  const last2 = deps.notes[deps.notes.length - 1];
  assert.match(last2.text, /代理已生效/);
});

test('switchProfileById handles active-serving, active-stopped, missing version, and failed switch rollback', async () => {
  const activeRunning = makeProfile({ meta: { id: 'a', name: 'A', active: true }, last_good: 'v1' });
  const deps = makeDeps([activeRunning], statusOf('running', 'system_proxy'));
  const actions = createProfileActions(deps);

  // Already serving & active: no backend restart.
  assert.equal(await actions.switchProfileById('a'), true);
  assert.equal(deps.calls.filter((c) => c[0] === 'switchProfile').length, 0);

  // Active but kernel stopped: must actually run switchProfile to start it.
  deps.state.status = statusOf('stopped', 'direct', false);
  assert.equal(await actions.switchProfileById('a'), true);
  assert.equal(deps.calls.filter((c) => c[0] === 'switchProfile').length, 1);

  // URL profile without last_good: routes to refreshProfile (fetch) rather than doomed switch.
  const noVerUrl = makeProfile({ meta: { id: 'u', name: 'URL无版本', url: 'https://u.example' }, last_good: null, versions: [] });
  deps.state.profiles.push(noVerUrl);
  await actions.switchProfileById('u');
  assert.ok(deps.calls.some((c) => c[0] === 'refreshProfile' && c[1] === 'u'));

  // Local-only broken profile without last_good/pending: refuses cleanly, no switch call.
  const brokenLocal = makeProfile({
    meta: { id: 'bl', name: '坏本地' },
    last_good: null,
    versions: [],
    local_source: { source_path: 'x.yaml', digest: '', pending_version: null, applied_version: null, applied_digest: null, imported_at: 0, synced_at: 0, adopted: true },
  });
  deps.state.profiles.push(brokenLocal);
  assert.equal(await actions.switchProfileById('bl'), false);
  assert.equal(deps.calls.filter((c) => c[0] === 'switchProfile' && c[1] === 'bl').length, 0);

  // Failed switch on fresh install (backend may leave active=true when previous_active was None):
  // must refresh profiles+status inside exclusive and return false.
  deps.nextSwitchResult(() => makeReport(false, 'no usable version to re-render'));
  assert.equal(await actions.switchProfileById('a'), false);
  assert.equal(deps.lockHeld, false);
});

test('refreshProfileContent prefers URL over local_source and chains backfill URL after syncLocalFile', async () => {
  const both = makeProfile({
    meta: { id: 'both', name: 'Both', url: 'https://sub.example/a', active: true },
    last_good: 'v1',
    local_source: { source_path: 'a.yaml', digest: 'd', pending_version: null, applied_version: 'v1', applied_digest: 'd', imported_at: 0, synced_at: 0, adopted: true },
  });
  const backfilled = makeProfile({
    meta: { id: 'bf', name: 'Backfilled', url: null, active: true },
    last_good: 'v1',
    local_source: { source_path: 'b.yaml', digest: 'd', pending_version: null, applied_version: 'v1', applied_digest: 'd', imported_at: 0, synced_at: 0, adopted: true },
  });
  const deps = makeDeps([both, backfilled], statusOf('running', 'system_proxy'));
  deps.refreshProfiles = async () => {
    deps.calls.push(['refreshProfiles']);
    if (deps.calls.some((c) => c[0] === 'syncLocalFile' && c[1] === 'bf')) {
      const target = deps.state.profiles.find((p) => p.meta.id === 'bf');
      if (target) target.meta.url = 'https://sub.example/recovered';
    }
  };
  deps.api.syncLocalFile = async (id) => {
    deps.calls.push(['syncLocalFile', id]);
    return { profile_id: id, version: 'v1', kind: null, digest: 'd', changed: false, pending: false, error: null };
  };
  const actions = createProfileActions(deps);

  // When both url and local_source exist, refreshProfile MUST be called instead of syncLocalFile.
  assert.equal(await actions.refreshProfileContent('both'), true);
  assert.ok(deps.calls.some((c) => c[0] === 'refreshProfile' && c[1] === 'both'));
  assert.equal(deps.calls.filter((c) => c[0] === 'syncLocalFile' && c[1] === 'both').length, 0);

  // When url is initially null but syncLocalFile backfills it, chain immediately into refreshProfile.
  assert.equal(await actions.refreshProfileContent('bf'), true);
  assert.ok(deps.calls.some((c) => c[0] === 'syncLocalFile' && c[1] === 'bf'));
  assert.ok(deps.calls.some((c) => c[0] === 'refreshProfile' && c[1] === 'bf'));
  assert.equal(deps.calls.filter((c) => c[0] === 'reapplyProfile' && c[1] === 'bf').length, 0);
});

test('refreshProfileContent dispatches by source: local_source without URL → sync+reapply, pasted → reapply, URL → refresh', async () => {
  const local = makeProfile({
    meta: { id: 'loc', name: 'Local' },
    last_good: 'v1',
    local_source: { source_path: 'c.yaml', digest: 'd', pending_version: null, applied_version: 'v1', applied_digest: 'd', imported_at: 0, synced_at: 0, adopted: true },
  });
  const pasted = makeProfile({ meta: { id: 'paste1', name: 'Paste', url: null }, last_good: 'v1' });
  const urlP = makeProfile({ meta: { id: 'url1', name: 'URL', url: 'https://u.example' }, last_good: 'v1', meta: { id: 'url1', name: 'URL', url: 'https://u.example', active: true } });
  const deps = makeDeps([local, pasted, urlP], statusOf('running', 'system_proxy'));
  const actions = createProfileActions(deps);

  assert.equal(await actions.refreshProfileContent('loc'), true);
  assert.ok(deps.calls.some((c) => c[0] === 'syncLocalFile' && c[1] === 'loc'));
  assert.ok(deps.calls.some((c) => c[0] === 'reapplyProfile' && c[1] === 'loc'));
  assert.equal(deps.calls.filter((c) => c[0] === 'refreshProfile' && c[1] === 'loc').length, 0, 'local profile never calls URL refresh');

  assert.equal(await actions.refreshProfileContent('paste1'), true);
  assert.ok(deps.calls.some((c) => c[0] === 'reapplyProfile' && c[1] === 'paste1'), 'pasted no-URL profile uses reapply');

  assert.equal(await actions.refreshProfileContent('url1'), true);
  assert.ok(deps.calls.some((c) => c[0] === 'refreshProfile' && c[1] === 'url1'));
});

test('isProfileServing only true for active profile when kernel is actually running (not verifying)', () => {
  const p = makeProfile({ meta: { id: 'p', name: 'P', active: true }, last_good: 'v1' });
  assert.equal(isProfileServing(p, statusOf('verifying')), false);
  assert.equal(isProfileServing(p, statusOf('stopped')), false);
  assert.equal(isProfileServing(p, statusOf('running')), true);
});

test('health banner: same unacknowledged warning is shown without repeat refreshes', () => {
  let s = initialHealthAlertState();
  const warn = '远程规则集暂不可用：分流可能不完整';

  // First appearance: shown, triggers one refresh.
  let b = beginHealthCheck(s);
  s = b.state;
  let r = applyHealthCheckResult(s, b.req, warn);
  assert.equal(r.state.visible, warn);
  assert.equal(r.state.source, 'check');
  assert.equal(r.refresh, true);
  s = r.state;

  // Same warning on subsequent polls: stays visible, never re-triggers refresh.
  for (let i = 0; i < 5; i += 1) {
    b = beginHealthCheck(s);
    s = b.state;
    r = applyHealthCheckResult(s, b.req, warn);
    assert.equal(r.state.visible, warn);
    assert.equal(r.refresh, false);
    s = r.state;
  }

  // A successful status poll must NOT clear an active check warning.
  s = applyStatusPoll(s, null);
  assert.equal(s.visible, warn);
});

test('health banner: acknowledging a persistent warning keeps it hidden and quiet until recovery / new / switch', () => {
  const warn = '远程规则集暂不可用：部分流量可能直连';
  let s = initialHealthAlertState();
  let b = beginHealthCheck(s);
  s = applyHealthCheckResult(b.state, b.req, warn).state;

  // User clicks 「知道了」: hidden immediately.
  s = dismissHealthAlert(s);
  assert.equal(s.visible, null);

  // In-flight request started BEFORE the click resolves afterwards: must not re-pop.
  const inFlight = beginHealthCheck(s);
  s = inFlight.state;
  s = dismissHealthAlert(s); // user dismissed before it returned
  const late = applyHealthCheckResult(s, inFlight.req, warn);
  assert.equal(late.state, s, 'stale response after dismiss is ignored');
  assert.equal(late.state.visible, null);

  // Next polling rounds keep returning the exact same warning: stays hidden, zero refreshes.
  for (let i = 0; i < 6; i += 1) {
    b = beginHealthCheck(s);
    s = b.state;
    const r = applyHealthCheckResult(s, b.req, warn);
    assert.equal(r.state.visible, null);
    assert.equal(r.refresh, false);
    s = r.state;
  }

  // (1) A NEW problem message while the old one is acknowledged → notify again.
  b = beginHealthCheck(s);
  s = b.state;
  const changed = applyHealthCheckResult(s, b.req, warn + '（规则集 B）');
  assert.equal(changed.state.visible, warn + '（规则集 B）');
  assert.equal(changed.refresh, true);
  s = dismissHealthAlert(changed.state);

  // (2) Recovery (msg = null) then relapse → notify again.
  b = beginHealthCheck(s);
  s = applyHealthCheckResult(b.state, b.req, null).state;
  assert.equal(s.visible, null);
  b = beginHealthCheck(s);
  const relapse = applyHealthCheckResult(b.state, b.req, warn);
  assert.equal(relapse.state.visible, warn);
  assert.equal(relapse.refresh, true);

  // (3) Context switch (kernel restarted) while warning is acked → notify again.
  s = dismissHealthAlert(relapse.state);
  s = resetHealthContext(s, { clearAcked: true, clearVisible: false });
  b = beginHealthCheck(s);
  const afterRestart = applyHealthCheckResult(b.state, b.req, warn);
  assert.equal(afterRestart.state.visible, warn);
  assert.equal(afterRestart.refresh, true);

  // (4) Profile switch while banner is visible → clears old banner and re-notifies for the new context.
  const preSwitch = beginHealthCheck(s);
  s = preSwitch.state;
  s = resetHealthContext(afterRestart.state, { clearAcked: true, clearVisible: true });
  assert.equal(s.visible, null);
  assert.equal(applyHealthCheckResult(s, preSwitch.req, '旧配置的警告').state.visible, null, 'pre-switch in-flight response dropped');
  b = beginHealthCheck(s);
  const afterProfile = applyHealthCheckResult(b.state, b.req, warn);
  assert.equal(afterProfile.state.visible, warn);
  assert.equal(afterProfile.refresh, true);
});

test('health banner: status-poll errors and health-check warnings do not clobber or clear each other wrongly', () => {
  let s = initialHealthAlertState();
  // Status poll error appears first.
  s = applyStatusPoll(s, '无法读取内核状态：connection refused');
  assert.equal(s.visible, '无法读取内核状态：connection refused');
  assert.equal(s.source, 'status');

  // Status recovers: status-sourced banner clears.
  s = applyStatusPoll(s, null);
  assert.equal(s.visible, null);

  // Health check reports a warning, user acknowledges it; a later transient status error must NOT clear the acked state.
  let b = beginHealthCheck(s);
  s = applyHealthCheckResult(b.state, b.req, 'rule-set warning').state;
  s = dismissHealthAlert(s);
  s = applyStatusPoll(s, '无法读取内核状态：timeout');
  assert.equal(s.visible, null, 'active acknowledged problem suppresses flapping status error');
  b = beginHealthCheck(s);
  s = applyHealthCheckResult(b.state, b.req, 'rule-set warning').state;
  assert.equal(s.visible, null, 'acked warning stays acked across status errors');

  // After recovery, a status error can show again, and a non-status banner is not cleared by status success.
  b = beginHealthCheck(s);
  s = applyHealthCheckResult(b.state, b.req, null).state;
  s = applyStatusPoll(s, '无法读取内核状态：timeout');
  assert.equal(s.visible, '无法读取内核状态：timeout');
  b = beginHealthCheck(s);
  s = applyHealthCheckResult(b.state, b.req, null).state;
  assert.equal(s.visible, '无法读取内核状态：timeout', 'healthy checkHealth(null) does not clear a status-poll error');
});

test('kernelStatusText and proxySwitchActive never report connected / proxy-on during starting or verifying', () => {
  for (const phase of ['starting', 'verifying', 'reloading', 'rolling_back']) {
    const s = statusOf(phase, 'system_proxy', false);
    assert.equal(kernelStatusText(s), s.kernel_state === 'reloading' ? '重载中' : s.kernel_state === 'rolling_back' ? '回滚中' : s.kernel_state === 'starting' ? '启动中' : '验证中');
    assert.equal(proxySwitchActive(s, 'system_proxy'), false);
    assert.equal(proxySwitchActive(statusOf(phase, 'tun', false), 'tun'), false);
    assert.equal(isProxyEngaged(s), false);
  }
  // `kernel_state === 'running'` without proxy_allowed is not ready yet.
  assert.equal(kernelStatusText(statusOf('running', 'system_proxy', false)), '未就绪');
  assert.equal(proxySwitchActive(statusOf('running', 'tun', false), 'tun'), false);

  // Once genuinely running & proxy_allowed, behaviour is unchanged.
  assert.equal(kernelStatusText(statusOf('running', 'system_proxy', true)), '已连接');
  assert.equal(kernelStatusText(statusOf('running', 'tun', true)), '已连接');
  assert.equal(kernelStatusText(statusOf('running', 'direct', true)), '直连未代理');
  assert.equal(kernelStatusText(statusOf('stopped', 'direct', false)), '未连接');
  assert.equal(proxySwitchActive(statusOf('running', 'system_proxy', true), 'system_proxy'), true);
  assert.equal(proxySwitchActive(statusOf('running', 'tun', true), 'tun'), true);
  assert.equal(proxySwitchActive(statusOf('running', 'direct', true), 'system_proxy'), false);
  assert.equal(kernelStatusText(null), '未连接');
});

test('remembered switches are independent of current connectivity', () => {
  const offline = { ...statusOf('stopped', 'direct', false), preferred_mode: 'both' };
  assert.equal(proxySwitchActive(offline, 'system_proxy'), true);
  assert.equal(proxySwitchActive(offline, 'tun'), true);
  assert.equal(isProxyEngaged(offline), false);
  assert.equal(isProxyEngaged(statusOf('running', 'both')), true);
  assert.equal(hasUsableVersion(makeProfile({ queued_version: 'v0001' })), true);
});

test('profileDisplayVersion and hasActivePendingLocalUpdate hide staging noise for idle profiles', () => {
  const running = statusOf('running', 'system_proxy', true);
  const stopped = statusOf('stopped', 'direct', false);

  assert.equal(
    profileDisplayVersion(
      makeProfile({
        active_version: 'v0004',
        last_good: 'v0003',
        queued_version: 'v0002',
        local_source: { source_path: 'a.yaml', pending_version: 'v0001', applied_version: null, adopted: true },
        versions: ['v0001', 'v0005'],
      }),
    ),
    'v0004',
  );
  assert.equal(
    profileDisplayVersion(
      makeProfile({
        last_good: 'v0003',
        queued_version: 'v0002',
        versions: ['v0001', 'v0003'],
      }),
    ),
    'v0003',
  );
  assert.equal(
    profileDisplayVersion(
      makeProfile({
        queued_version: 'v0002',
        local_source: { source_path: 'a.yaml', pending_version: 'v0001', applied_version: null, adopted: true },
        versions: ['v0001', 'v0002'],
      }),
    ),
    'v0002',
  );
  assert.equal(
    profileDisplayVersion(
      makeProfile({
        local_source: { source_path: 'a.yaml', pending_version: 'v0001', applied_version: null, adopted: true },
        versions: ['v0001'],
      }),
    ),
    'v0001',
  );
  assert.equal(profileDisplayVersion(makeProfile({ versions: ['v0001', 'v0007'] })), 'v0007');
  assert.equal(profileDisplayVersion(makeProfile({ versions: [] })), null);

  // Newly synced inactive profile: must NOT show pending badge.
  const syncedIdle = makeProfile({
    meta: { active: false },
    last_good: null,
    local_source: { source_path: 'a.yaml', pending_version: 'v0001', applied_version: null, adopted: true },
  });
  assert.equal(hasActivePendingLocalUpdate(syncedIdle, running), false);
  assert.equal(hasActivePendingLocalUpdate(syncedIdle, stopped), false);

  // Previously-used inactive profile with pending update: must NOT show pending badge.
  const usedInactive = makeProfile({
    meta: { active: false },
    last_good: 'v0001',
    local_source: { source_path: 'a.yaml', pending_version: 'v0002', applied_version: 'v0001', adopted: true },
  });
  assert.equal(hasActivePendingLocalUpdate(usedInactive, running), false);

  // Active profile while kernel is stopped: must NOT show pending badge.
  const activeStopped = makeProfile({
    meta: { active: true },
    last_good: 'v0001',
    local_source: { source_path: 'a.yaml', pending_version: 'v0002', applied_version: 'v0001', adopted: true },
  });
  assert.equal(hasActivePendingLocalUpdate(activeStopped, stopped), false);

  // Active serving profile with same pending_version as last_good: must NOT show pending badge.
  const activeSame = makeProfile({
    meta: { active: true },
    last_good: 'v0002',
    local_source: { source_path: 'a.yaml', pending_version: 'v0002', applied_version: 'v0002', adopted: true },
  });
  assert.equal(hasActivePendingLocalUpdate(activeSame, running), false);

  // Active serving profile with newer pending_version: SHOULD show update badge.
  assert.equal(hasActivePendingLocalUpdate(activeStopped, running), true);
});

test('importUrlProfile passes empty name when omitted and uses refreshed server title', async () => {
  const deps = makeDeps();
  deps.api.saveProfile = async (id, name, url, userAgent) => {
    deps.calls.push(['saveProfile', id, name, url, userAgent]);
    deps.state.profiles.push(makeProfile({ meta: { id, name, url, user_agent: userAgent } }));
  };
  deps.api.refreshProfile = async (id) => {
    deps.calls.push(['refreshProfile', id]);
    const p = deps.state.profiles.find((x) => x.meta.id === id);
    if (p) p.meta.name = '服务端标题';
    return makeReport(true, null, id);
  };
  const actions = createProfileActions(deps);

  const ok = await actions.importUrlProfile({ name: '   ', url: 'https://example.com/sub' });
  assert.equal(ok, true);
  const saveCall = deps.calls.find((c) => c[0] === 'saveProfile');
  assert.equal(saveCall[2], '', 'blank optional name must be forwarded as empty string for auto-naming');
  const lastNote = deps.notes[deps.notes.length - 1];
  assert.match(lastNote.text + lastNote.detail, /服务端标题/);

  const okNamed = await actions.importUrlProfile({ name: '  我的订阅  ', url: 'https://example.com/sub2' });
  assert.equal(okNamed, true);
  const namedSave = deps.calls.filter((c) => c[0] === 'saveProfile')[1];
  assert.equal(namedSave[2], '我的订阅');
});

test('editProfile rejects blank names, saves inside lock, and surfaces backend errors', async () => {
  const existing = makeProfile({ meta: { id: 'p-edit', name: '原名', url: 'https://example.com/sub' } });
  const deps = makeDeps([existing]);
  const actions = createProfileActions(deps);

  assert.equal(await actions.editProfile({ id: 'p-edit', name: '   ' }), false);
  assert.equal(deps.calls.length, 0);
  assert.equal(deps.notes.at(-1)?.kind, 'err');

  const ok = await actions.editProfile({
    id: 'p-edit',
    name: '  新名称  ',
    url: 'https://example.com/sub',
    userAgent: null,
  });
  assert.equal(ok, true);
  assert.deepEqual(deps.calls[0], ['runExclusive', '编辑订阅']);
  assert.deepEqual(deps.calls[1], ['saveProfile', 'p-edit', '新名称', 'https://example.com/sub', null]);
  assert.deepEqual(deps.calls[2], ['refreshProfiles']);
  assert.equal(deps.notes.at(-1)?.kind, 'ok');

  deps.api.saveProfile = async () => {
    throw new Error('invalid subscription url');
  };
  const failed = await actions.editProfile({
    id: 'p-edit',
    name: '新名称',
    url: 'ftp://bad',
  });
  assert.equal(failed, false);
  assert.equal(deps.notes.at(-1)?.kind, 'err');
  assert.match(deps.notes.at(-1)?.text ?? '', /invalid subscription url/);
});

test('editProfile refreshAfter refreshes active via refreshProfile and inactive via metadata only', async () => {
  // Inactive profile: save then refreshProfileMetadata (never refreshProfile).
  const inactive = makeProfile({ meta: { id: 'p-inact', name: '旧名', url: 'https://old.example/sub', active: false } });
  const deps1 = makeDeps([inactive], statusOf('running', 'system_proxy'));
  deps1.api.refreshProfileMetadata = async (id) => {
    deps1.calls.push(['refreshProfileMetadata', id]);
    return true;
  };
  const actions1 = createProfileActions(deps1);
  const ok1 = await actions1.editProfile({
    id: 'p-inact',
    name: '新名',
    url: 'https://new.example/sub',
    refreshAfter: true,
  });
  assert.equal(ok1, true);
  assert.equal(deps1.calls.some((c) => c[0] === 'refreshProfile'), false);
  assert.equal(deps1.calls.some((c) => c[0] === 'refreshProfileMetadata' && c[1] === 'p-inact'), true);
  assert.equal(deps1.notes.at(-1)?.kind, 'ok');

  // Inactive profile with failing metadata refresh still returns true (save succeeded) and reports err toast.
  deps1.api.refreshProfileMetadata = async () => {
    throw new Error('timeout');
  };
  const ok1Fail = await actions1.editProfile({
    id: 'p-inact',
    name: '新名',
    url: 'https://new2.example/sub',
    refreshAfter: true,
  });
  assert.equal(ok1Fail, true);
  assert.equal(deps1.notes.at(-1)?.kind, 'err');
  assert.match(deps1.notes.at(-1)?.text ?? '', /timeout/);

  // Active profile: save then refreshProfile content.
  const active = makeProfile({ meta: { id: 'p-act', name: '当前', url: 'https://old.example/sub', active: true } });
  const deps2 = makeDeps([active], statusOf('running', 'system_proxy'));
  deps2.api.saveProfile = async (id, name, url, userAgent) => {
    deps2.calls.push(['saveProfile', id, name, url, userAgent]);
    const target = deps2.state.profiles.find((p) => p.meta.id === id);
    if (target) {
      target.meta.name = name;
      target.meta.url = url;
    }
  };
  deps2.api.refreshProfileMetadata = async () => {
    throw new Error('must not call metadata for active profile');
  };
  const actions2 = createProfileActions(deps2);
  const ok2 = await actions2.editProfile({
    id: 'p-act',
    name: '当前新名',
    url: 'https://new.example/sub',
    refreshAfter: true,
  });
  assert.equal(ok2, true);
  assert.equal(deps2.calls.some((c) => c[0] === 'refreshProfile' && c[1] === 'p-act'), true);
  assert.equal(deps2.notes.at(-1)?.kind, 'ok');
});

