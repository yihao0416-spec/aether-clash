import test from 'node:test';
import assert from 'node:assert/strict';
import {
  isPendingDiscovered,
  isDuplicateOfMine,
  partitionProfiles,
} from '../src/lib/profile-filter.ts';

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

function makeLocalPending(overrides = {}) {
  return makeProfile({
    ...overrides,
    local_source: {
      source_path: 'C:\\vpn\\profile.yaml',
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

test('equal quotas use the nearest expiry with inclusive 24-hour boundaries', () => {
  const saved = [800000, 200000, 500000].map((expire) =>
    makeProfile({ meta: { name: 'Saved', userinfo: { total: 1024, expire } } }));
  const candidates = [-86401, -86400, 86400, 86401].map((offset) =>
    makeLocalPending({ meta: { name: 'New', userinfo: { total: 1024, expire: 500000 + offset } } }));
  const result = partitionProfiles([...saved, ...candidates]);
  assert.deepEqual(result.discovered, [candidates[0], candidates[3]]);
  assert.deepEqual(result.skippedDuplicates, [candidates[1], candidates[2]]);
});

test('excludes local duplicate matching name of existing URL subscription (示例订阅A)', () => {
  const mine = makeProfile({
    meta: {
      id: 'example-a-url',
      name: '示例订阅A',
      url: 'https://example.com/sub?token=123',
      active: true,
    },
    last_good: 'v0044',
  });
  const localDup = makeLocalPending({
    meta: { id: 'local-a', name: '  示例订阅A  ', url: null },
  });

  const result = partitionProfiles([mine, localDup]);
  assert.deepEqual(result.mine.map((p) => p.meta.id), ['example-a-url']);
  assert.deepEqual(result.discovered, []);
  assert.deepEqual(result.skippedDuplicates.map((p) => p.meta.id), ['local-a']);
});

test('excludes renamed duplicate with identical URL (case/trailing slash normalized)', () => {
  const mine = makeProfile({
    meta: {
      id: 'my-sub',
      name: '主订阅',
      url: 'HTTPS://SUB.Example.COM/api/v1/',
      active: true,
    },
    last_good: 'v0003',
  });
  const localDup = makeLocalPending({
    meta: {
      id: 'local-renamed',
      name: '导入配置',
      url: 'https://sub.example.com/api/v1',
    },
  });

  assert.equal(isDuplicateOfMine(localDup, [mine]), true);
});

test('excludes renamed duplicate matching userinfo (total, expire) fingerprint within 24h', () => {
  const total = 1099511627776; // 1 TiB
  const expire = 1800000000;
  const mine = makeProfile({
    meta: {
      id: 'mine-a',
      name: '示例订阅A',
      userinfo: { upload: 100, download: 200, total, expire },
      active: true,
    },
    last_good: 'v0044',
  });
  const localRenamed = makeLocalPending({
    meta: {
      id: 'local-fp',
      name: 'ExampleA-Backup',
      userinfo: { upload: 500, download: 600, total, expire: expire + 3600 },
    },
  });
  const localDifferentExpire = makeLocalPending({
    meta: {
      id: 'local-other',
      name: 'Other',
      userinfo: { upload: 100, download: 200, total, expire: expire + 86400 * 10 },
    },
  });

  assert.equal(isDuplicateOfMine(localRenamed, [mine]), true);
  assert.equal(isDuplicateOfMine(localDifferentExpire, [mine]), false);
});

test('keeps distinct local configs (示例订阅B, 示例订阅C, VPN Example12345)', () => {
  const mine = makeProfile({
    meta: {
      id: 'sub-a',
      name: '示例订阅A',
      userinfo: { total: 1000, expire: 1800000000 },
      active: true,
    },
    last_good: 'v0010',
  });
  const subB = makeLocalPending({ meta: { id: 'fn', name: '示例订阅B', userinfo: { total: 200, expire: 1800000000 } } });
  const subC = makeLocalPending({ meta: { id: 'pq', name: '示例订阅C', userinfo: { total: 500, expire: 1800000000 } } });
  const generic = makeLocalPending({ meta: { id: 'vpn1', name: 'VPN Example12345', userinfo: null } });

  const result = partitionProfiles([mine, subB, subC, generic]);
  assert.deepEqual(result.mine.map((p) => p.meta.id), ['sub-a']);
  assert.deepEqual(result.discovered.map((p) => p.meta.id), ['fn', 'pq', 'vpn1']);
  assert.deepEqual(result.skippedDuplicates, []);
});

test('never falsely collides generic VPN placeholder names against each other', () => {
  const mineGeneric = makeProfile({
    meta: { id: 'm1', name: 'VPN Example12345' },
    local_source: {
      source_path: 'C:\\a.yaml',
      digest: '1',
      pending_version: null,
      applied_version: 'v0001',
      applied_digest: '1',
      imported_at: 1700000000,
      synced_at: 1700000000,
      adopted: true,
    },
    last_good: 'v0001',
  });
  const candSameGeneric = makeLocalPending({ meta: { id: 'c1', name: 'VPN Example12345' } });
  const candSubPrefix = makeLocalPending({ meta: { id: 'c2', name: 'sub-123' } });
  const mineSubPrefix = makeProfile({ meta: { id: 'm2', name: 'sub-123' }, last_good: 'v0001' });

  assert.equal(isDuplicateOfMine(candSameGeneric, [mineGeneric]), false);
  assert.equal(isDuplicateOfMine(candSubPrefix, [mineSubPrefix]), false);
});

test('keeps adopted or applied local profiles in mine', () => {
  const adopted = makeLocalPending({
    meta: { id: 'a1', name: '示例订阅B' },
    local_source: { adopted: true },
  });
  const applied = makeLocalPending({
    meta: { id: 'a2', name: '示例订阅C' },
    local_source: { applied_version: 'v0001' },
  });
  const lastGood = makeLocalPending({
    meta: { id: 'a3', name: '示例订阅D' },
    last_good: 'v0001',
  });
  const pending = makeLocalPending({ meta: { id: 'p1', name: '示例订阅E' } });

  assert.equal(isPendingDiscovered(adopted), false);
  assert.equal(isPendingDiscovered(applied), false);
  assert.equal(isPendingDiscovered(lastGood), false);
  assert.equal(isPendingDiscovered(pending), true);

  const result = partitionProfiles([adopted, applied, lastGood, pending]);
  assert.deepEqual(result.mine.map((p) => p.meta.id), ['a1', 'a2', 'a3']);
  assert.deepEqual(result.discovered.map((p) => p.meta.id), ['p1']);
});
