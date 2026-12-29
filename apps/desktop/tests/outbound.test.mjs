// Regression tests for the outbound resolver (`src/lib/outbound.ts`).

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { gridWindow, visibleRows } from '../src/lib/visible-rows.ts';
import {
  acceptBallProbe,
  groupProbeTargets,
  resolveOutbound,
  MAX_DEPTH,
  orderedProxyGroups,
  selectedProxyMember,
  sortProxyMembers,
  standaloneNodeNames,
  visibleMember,
} from '../src/lib/outbound.ts';

test('virtual rows cover the viewport, preserve focus and clamp after filtering', () => {
  for (const columns of [1, 2, 5]) {
    const { cells, template } = gridWindow(10003, columns, 9200, 420, 84, 8, 1);
    const items = cells.map((cell) => cell.index);
    assert.deepEqual(items.slice(0, 3), [0, 1, 2]);
    assert.ok(items.includes(100 * columns));
    assert.ok(items.includes(105 * columns - 1));
    assert.equal(new Set(items).size, items.length);
    assert.ok(items.length <= 10 * columns + 3);
    const tracks = template.split(' ').map(parseFloat);
    assert.ok(tracks.length <= 15);
    const offset = (row) => tracks.slice(0, row).reduce((sum, size) => sum + size + 8, 0);
    assert.equal(offset(tracks.length), Math.ceil(10003 / columns) * 92);
    for (const { index, row } of cells) {
      assert.equal(offset(row - 1), Math.floor(index / columns) * 92);
    }
    assert.equal(gridWindow(101, columns, 500000, 420, 84, 8, 201).cells.at(-1).index, 100);
    const small = gridWindow(3, columns, 500000, 420, 84, 8, null);
    assert.equal(small.template, null);
    assert.deepEqual(small.cells.map((cell) => cell.index), [0, 1, 2]);
  }
  assert.deepEqual(visibleRows(0, 0, 220, 30), { start: 0, end: 0 });
});

test('filtered grids distinguish leaf nodes from nested and special entries', () => {
  const map = {
    GLOBAL: { type: 'Selector', now: 'Sub', all: ['Sub', 'JP One', 'DIRECT'] },
    Sub: { type: 'URLTest', all: ['JP One'] },
    'JP One': { type: 'ss' },
    DIRECT: { type: 'Direct' },
  };
  assert.equal(visibleMember(map, 'GLOBAL', 'Sub', 'sub'), false);
  assert.equal(visibleMember(map, 'Other', 'Sub', 'sub'), true);
  assert.deepEqual(standaloneNodeNames(map, 'jp'), ['JP One']);
  assert.equal(selectedProxyMember(map, 'GLOBAL'), 'Sub');
  assert.equal(selectedProxyMember(map, 'Sub'), null);
  const members = ['slow', 'active', 'fast', 'active'];
  assert.deepEqual(sortProxyMembers(members, 'delay', { fast: 3, slow: 8 }, 'active'),
    ['active', 'active', 'fast', 'slow']);
});

test('floating probes respect newer results and only tolerate transient background failures', () => {
  assert.equal(acceptBallProbe(-1, 100_000, 27, 99_000, false), false);
  assert.equal(acceptBallProbe(-1, 100_000, 27, 100_005, true), false);
  assert.equal(acceptBallProbe(89, 100_000, 27, 100_005, false), false);
  assert.equal(acceptBallProbe(-1, 100_000, 27, 99_000, true), true);
  assert.equal(acceptBallProbe(-1, 100_000, 27, 10_000, false), true);
  assert.equal(acceptBallProbe(27, 100_000, -1, 99_000, false), true);
});

test('preview probes deduplicate leaves, skip built-ins and avoid expanding groups inside GLOBAL', () => {
  const map = {
    GLOBAL: { type: 'Selector', all: ['DIRECT', 'A', 'Other', 'PASS-RULE'] },
    Other: { type: 'Selector', all: ['B', 'Sub', 'missing'] },
    Sub: { type: 'Fallback', all: ['A', 'B', 'Other'] },
    A: { type: 'ss' }, B: { type: 'tuic' }, DIRECT: { type: 'Direct' }, 'PASS-RULE': { type: 'PassRule' },
  };
  assert.deepEqual(groupProbeTargets(map, 'GLOBAL'), ['A']);
  assert.deepEqual(groupProbeTargets(map, 'Other'), ['B', 'A']);
});

test('GLOBAL remains first in the strategy-group picker', () => {
  const groups = orderedProxyGroups({
    Airport: { type: 'Selector', all: ['A'] },
    Nested: { type: 'URLTest', all: ['A'] },
    A: { type: 'Shadowsocks' },
    GLOBAL: { type: 'Selector', all: ['A', 'Airport', 'Nested'] },
  });
  assert.deepEqual(groups.map((group) => group.name), ['GLOBAL', 'Airport', 'Nested']);
  assert.deepEqual(groups[0].entry.all.filter((name) => groups.some((group) => group.name === name)), ['Airport', 'Nested']);
});

test('node sorting preserves order, applies delays and promotes the selected member', () => {
  const nodes = ['HK beta', 'SG alpha', 'JP gamma', 'HK alpha'];
  const delays = { 'SG alpha': 45, 'JP gamma': 18, 'HK alpha': -1 };
  assert.deepEqual(sortProxyMembers(nodes, 'default', delays), nodes);
  assert.deepEqual(sortProxyMembers(nodes, 'delay', delays), ['JP gamma', 'SG alpha', 'HK beta', 'HK alpha']);
  assert.deepEqual(sortProxyMembers(nodes, 'region', delays), ['HK beta', 'HK alpha', 'JP gamma', 'SG alpha']);
  assert.equal(sortProxyMembers(nodes, 'delay', delays, 'HK alpha')[0], 'HK alpha');
  assert.equal(selectedProxyMember({ group: { type: 'Selector', now: 'nested' }, nested: { type: 'Selector', now: 'node' } }, 'group'), 'node');
});

/**
 * The shape the app itself generates for a node list (see
 * `aether-core::profile::render::node_list_skeleton`): `🚀 节点选择` (select) is
 * the `MATCH` target, `⚡ 自动选择` (url-test) is one of its members. The
 * backend returns the map sorted by name, so `⚡ 自动选择` comes **first** —
 * "the first group" is the wrong answer.
 */
function builtinProxies(overrides = {}) {
  return {
    '⚡ 自动选择': { type: 'URLTest', now: 'A', all: ['A', 'B'] },
    '🚀 节点选择': {
      type: 'Selector',
      now: '⚡ 自动选择',
      all: ['⚡ 自动选择', 'A', 'B', 'DIRECT'],
    },
    A: { type: 'Shadowsocks' },
    B: { type: 'Shadowsocks' },
    DIRECT: { type: 'Direct' },
    GLOBAL: { type: 'Selector', now: 'A', all: ['🚀 节点选择', 'A', 'B', 'DIRECT'] },
    ...overrides,
  };
}

test('rule mode follows the primary select group, not the first group in the map', () => {
  // The regression: `groups[0].now` is `⚡ 自动选择` → A even after the user
  // picks B in `🚀 节点选择`.
  const picked = builtinProxies({
    '🚀 节点选择': {
      type: 'Selector',
      now: 'B',
      all: ['⚡ 自动选择', 'A', 'B', 'DIRECT'],
    },
  });
  const t = resolveOutbound(picked, 'rule');
  assert.equal(t.entry, '🚀 节点选择');
  assert.equal(t.node, 'B');
  assert.equal(t.probe, 'B');
  assert.equal(t.isNode, true);
  assert.equal(t.unresolved, null);
});

test('rule mode resolves through a nested group down to the real node', () => {
  // `🚀 节点选择` → `⚡ 自动选择` (url-test picked B) → B
  const t = resolveOutbound(builtinProxies({ '⚡ 自动选择': { type: 'URLTest', now: 'B', all: ['A', 'B'] } }), 'rule');
  assert.equal(t.node, 'B');
  assert.deepEqual(t.chain, ['🚀 节点选择', '⚡ 自动选择']);
  assert.equal(t.probe, 'B');
});

test('global mode follows GLOBAL.now', () => {
  const proxies = builtinProxies({
    GLOBAL: { type: 'Selector', now: 'B', all: ['🚀 节点选择', 'A', 'B', 'DIRECT'] },
  });
  const t = resolveOutbound(proxies, 'global');
  assert.equal(t.entry, 'GLOBAL');
  assert.equal(t.node, 'B');
  assert.equal(t.probe, 'B');
});

test('direct mode probes DIRECT (the exit that is really in use)', () => {
  const t = resolveOutbound(builtinProxies(), 'direct');
  assert.equal(t.node, 'DIRECT');
  assert.equal(t.probe, 'DIRECT');
  assert.equal(t.isNode, false, 'a built-in outbound is not a node');
  assert.equal(t.unresolved, null);
});

test('a group selected to DIRECT / REJECT resolves to that outbound', () => {
  const direct = resolveOutbound(
    builtinProxies({
      '🚀 节点选择': { type: 'Selector', now: 'DIRECT', all: ['⚡ 自动选择', 'A', 'B', 'DIRECT'] },
    }),
    'rule',
  );
  assert.equal(direct.node, 'DIRECT');
  assert.equal(direct.probe, 'DIRECT');
  assert.equal(direct.isNode, false);

  // A leaf the `/proxies` map does not describe is recognised by its name.
  const reject = resolveOutbound(
    builtinProxies({
      '🚀 节点选择': { type: 'Selector', now: 'REJECT', all: ['⚡ 自动选择', 'REJECT'] },
    }),
    'rule',
  );
  assert.equal(reject.node, 'REJECT');
  assert.equal(reject.probe, 'REJECT');
  assert.equal(reject.isNode, false);
});

test('a config without the built-in primary group picks the MATCH-like root', () => {
  const proxies = {
    Auto: { type: 'URLTest', now: 'US', all: ['HK', 'US'] },
    Proxy: { type: 'Selector', now: 'HK', all: ['Auto', 'HK', 'US'] },
    HK: { type: 'Shadowsocks' },
    US: { type: 'Shadowsocks' },
  };
  const t = resolveOutbound(proxies, 'rule');
  // `Auto` sorts first but is referenced by `Proxy`, which is the outer select.
  assert.equal(t.entry, 'Proxy');
  assert.equal(t.node, 'HK');
});

test('cycles and empty selections resolve to nothing instead of guessing', () => {
  const loop = resolveOutbound(
    {
      G1: { type: 'Selector', now: 'G2', all: ['G2'] },
      G2: { type: 'Selector', now: 'G1', all: ['G1'] },
    },
    'rule',
  );
  assert.equal(loop.node, null);
  assert.equal(loop.probe, null);
  assert.equal(loop.unresolved, 'cycle');

  const empty = resolveOutbound({ G: { type: 'URLTest', all: ['A'] } }, 'rule');
  assert.equal(empty.node, null);
  assert.equal(empty.unresolved, 'empty');

  const noGlobal = resolveOutbound({ G: { type: 'Selector', now: 'A', all: ['A'] }, A: {} }, 'global');
  assert.equal(noGlobal.node, null);
  assert.equal(noGlobal.unresolved, 'missing');

  const none = resolveOutbound({}, 'rule');
  assert.equal(none.node, null);
  assert.equal(none.unresolved, 'missing');
});

test('the chain depth is capped', () => {
  // The primary group pins the entry, so the walk is deterministic.
  const proxies = { '🚀 节点选择': { type: 'Selector', now: 'G0', all: ['G0'] } };
  for (let i = 0; i < MAX_DEPTH + 2; i += 1) {
    proxies[`G${i}`] = { type: 'Selector', now: `G${i + 1}`, all: [`G${i + 1}`] };
  }
  const t = resolveOutbound(proxies, 'rule');
  assert.equal(t.node, null);
  assert.equal(t.probe, null);
  assert.equal(t.unresolved, 'depth');
  assert.equal(t.chain.length, MAX_DEPTH);
});

test('a provider node missing from the map is still a probeable leaf', () => {
  const t = resolveOutbound(
    {
      '🚀 节点选择': { type: 'Selector', now: 'Provider-Node', all: ['Provider-Node'] },
    },
    'rule',
  );
  assert.equal(t.node, 'Provider-Node');
  assert.equal(t.probe, 'Provider-Node');
  assert.equal(t.isNode, true);
});

test('an unknown group type is followed instead of being taken for a node', () => {
  const t = resolveOutbound(
    {
      '🚀 节点选择': { type: 'Selector', now: 'Smart', all: ['Smart'] },
      Smart: { type: 'Smart', now: 'A', all: ['A'] },
      A: { type: 'Shadowsocks' },
    },
    'rule',
  );
  assert.equal(t.node, 'A');
});

test('rule mode picks main MATCH selector even when service groups reference it', () => {
  const proxies = {
    '示例节点™-智能优选': {
      type: 'Selector',
      now: 'US-01',
      all: ['自动选择', 'HK-01', 'US-01', 'SG-01', 'JP-01'],
    },
    '自动选择': { type: 'URLTest', now: 'HK-01', all: ['HK-01', 'US-01'] },
    '✨ Gemini': { type: 'Selector', now: '☁️ Gemini 机房', all: ['☁️ Gemini 机房', '🤖 AI 服务'] },
    '🤖 AI 服务': { type: 'Selector', now: '🏠 AI 家宽', all: ['🏠 AI 家宽'] },
    '☁️ Gemini 机房': { type: 'URLTest', now: 'SG-01', all: ['SG-01'] },
    '🏠 AI 家宽': { type: 'URLTest', now: 'JP-01', all: ['JP-01'] },
    '📺 国外流媒体': { type: 'Selector', now: '示例节点™-智能优选', all: ['示例节点™-智能优选', 'HK-01'] },
    '✈️ Telegram': { type: 'Selector', now: '示例节点™-智能优选', all: ['示例节点™-智能优选', 'US-01'] },
    'HK-01': { type: 'Shadowsocks' },
    'US-01': { type: 'Shadowsocks' },
    'SG-01': { type: 'Shadowsocks' },
    'JP-01': { type: 'Shadowsocks' },
    GLOBAL: { type: 'Selector', now: '示例节点™-智能优选', all: ['示例节点™-智能优选', '✨ Gemini', 'HK-01'] },
  };
  const t = resolveOutbound(proxies, 'rule');
  assert.equal(t.entry, '示例节点™-智能优选');
  assert.equal(t.node, 'US-01');
});
