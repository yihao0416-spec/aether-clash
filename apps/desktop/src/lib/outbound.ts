// Resolves the outbound that traffic *actually* leaves through.
//
// The kernel answers `/proxies` with one flat, name-sorted map of every proxy
// and group, so "the current node" is **not** `groups[0].now`: the built-in
// config has `⚡ 自动选择` (url-test) and `🚀 节点选择` (select), and the default
// rules route through the latter — which is exactly what the user picks on the
// 代理 page. Taking the first group therefore shows and probes the wrong node.
//
// Which group decides the exit depends on the outbound mode:
//   * `direct` → `DIRECT`;
//   * `global` → follow `GLOBAL.now`;
//   * `rule`   → follow the built-in primary group `🚀 节点选择`. A config without
//     it falls back to the group that looks like the `MATCH` target: an
//     outermost (unreferenced) `select` group whose selection ends in a node.
//
// From that entry group the selection is followed recursively (`now` may name
// another group), with a visited set for cycles and a depth cap. An empty
// selection resolves to `null` rather than guessing.
//
// Pure and dependency-free (type-only imports), so the status card, the
// connectivity probes, their cache key and the egress cache key all read the
// same answer, and the module can be unit-tested without a browser
// (`apps/desktop/tests/outbound.test.mjs`, run with `npm test`).

import type { ProxyEntry, ProxyMap, RuleMode } from './ipc';

/** Proxy types that are groups (they select among members). */
export const GROUP_TYPES = new Set([
  'Selector',
  'URLTest',
  'Fallback',
  'LoadBalance',
  'Relay',
]);

/** Built-in outbounds: valid exits, but not real proxy nodes. */
export const SPECIAL_TYPES = new Set([
  'Direct',
  'Reject',
  'RejectDrop',
  'Pass',
  'PassRule',
  'Compatible',
  'Dns',
]);

/** Built-in outbound names, for leaves the `/proxies` map does not describe. */
const BUILTIN_NAMES = new Set(['DIRECT', 'REJECT', 'REJECT-DROP', 'PASS', 'COMPATIBLE', 'DNS']);

/** Group every built-in config routes through (`MATCH,🚀 节点选择`). */
export const PRIMARY_GROUP = '🚀 节点选择';
/** mihomo's built-in global selector (used by `mode: global`). */
export const GLOBAL_GROUP = 'GLOBAL';
/** Outbound used by `mode: direct`. */
export const DIRECT_OUTBOUND = 'DIRECT';

/** Longest group chain followed before giving up (defensive). */
export const MAX_DEPTH = 16;

/** Why no concrete outbound could be resolved. */
export type UnresolvedReason = 'missing' | 'empty' | 'cycle' | 'depth';

export interface OutboundTarget {
  /** Outbound mode this was resolved for. */
  mode: RuleMode;
  /** Group the mode routes through (`null` in direct mode / when none exists). */
  entry: string | null;
  /** Groups followed from `entry` down to the selection (entry first). */
  chain: string[];
  /** Final selection — a node or a built-in outbound; `null` when unresolved. */
  node: string | null;
  /**
   * Name to pass to `/proxies/:name/delay` — the resolved outbound itself
   * (`DIRECT` / `REJECT` included: the probes always measure the exit that is
   * really in use). `null` only when nothing could be resolved.
   */
  probe: string | null;
  /** `true` when `node` is a real proxy node (not `DIRECT` / `REJECT` / …). */
  isNode: boolean;
  /** `null` when the chain ended at a concrete outbound. */
  unresolved: UnresolvedReason | null;
}

export type NodeSortMode = 'default' | 'delay' | 'region';

export const SORT_OPTIONS = [
  { value: 'default', label: '默认排序' },
  { value: 'delay', label: '延迟优先' },
  { value: 'region', label: '地区 A-Z' },
];

export interface GroupView {
  name: string;
  entry: ProxyEntry;
}

export function standaloneNodeNames(map: ProxyMap, query = ''): string[] {
  return Object.keys(map).filter((name) => {
    const entry = map[name];
    return entry.type && !isGroupEntry(entry) && !SPECIAL_TYPES.has(entry.type)
      && (!query || name.toLowerCase().includes(query));
  });
}

export function visibleMember(map: ProxyMap, group: string, name: string, query: string): boolean {
  return !(group === GLOBAL_GROUP && isGroupEntry(map[name])) &&
    (!query || name.toLowerCase().includes(query));
}

function unresolvedTarget(
  mode: RuleMode,
  entry: string | null,
  chain: string[],
  reason: UnresolvedReason,
): OutboundTarget {
  return { mode, entry, chain, node: null, probe: null, isNode: false, unresolved: reason };
}

/** `true` when the entry selects among members (a group, not a leaf). */
export function isGroupEntry(entry: ProxyEntry | undefined): boolean {
  if (!entry) return false;
  // `all` (the member list) is what really marks a group: it also covers group
  // types this build does not know yet (e.g. mihomo's `Smart`), which must
  // still be followed instead of being mistaken for a node.
  return (!!entry.type && GROUP_TYPES.has(entry.type)) || Array.isArray(entry.all);
}

export function acceptBallProbe(
  result: number,
  started: number,
  shared: number | undefined,
  measuredAt: number,
  manual: boolean,
): boolean {
  if (measuredAt > started) return false;
  return manual || result >= 0 || shared === undefined || shared < 0 || started - measuredAt >= 90_000;
}

export function groupProbeTargets(map: ProxyMap, group: string): string[] {
  const visited = new Set<string>();
  const targets: string[] = [];
  const queue = [...(map[group]?.all ?? [])];
  for (const name of queue) {
    if (visited.has(name)) continue;
    visited.add(name);
    const entry = map[name];
    if (!entry || SPECIAL_TYPES.has(entry.type ?? '')) continue;
    if (isGroupEntry(entry)) {
      if (group !== GLOBAL_GROUP) {
        for (const member of entry.all ?? []) queue.push(member);
      }
    } else {
      targets.push(name);
    }
  }
  return targets;
}

export function orderedProxyGroups(map: ProxyMap): GroupView[] {
  const groups = Object.keys(map)
    .filter((name) => isGroupEntry(map[name]))
    .map((name) => ({ name, entry: map[name] }));
  const priority = (name: string) => name === GLOBAL_GROUP ? 0 : name === PRIMARY_GROUP ? 1 : 2;
  return groups.sort((left, right) => priority(left.name) - priority(right.name));
}

export function selectedProxyMember(map: ProxyMap, group: string): string | null {
  if (!isGroupEntry(map[group])) return null;
  const target = follow(map, 'rule', group);
  // A child group waiting for its first health check is still selected.
  if (target.unresolved === 'empty' && target.chain.length > 1) return target.chain.at(-1) ?? null;
  return target.node;
}

export function sortProxyMembers(
  members: string[],
  mode: NodeSortMode,
  delays: Record<string, number> = {},
  selected: string | null = null,
): string[] {
  // Array.sort is stable. Equal delays and regions retain subscription order.
  let sorted: string[];
  if (mode === 'region') {
    sorted = members.map((name) => ({
      name,
      region: name.match(/^([A-Za-z]{2,3})\b\s+/)?.[1].toUpperCase() ?? 'ZZZ',
    })).sort((a, b) => a.region.localeCompare(b.region)).map(({ name }) => name);
  } else if (mode === 'delay') {
    // Read each latency only once, even when the list needs many comparisons.
    const timed = members.map((name) => {
      const ms = delays[name];
      return { name, delay: ms >= 0 ? ms : Infinity };
    });
    sorted = timed.sort((a, b) => a.delay - b.delay).map(({ name }) => name);
  } else {
    sorted = members.slice();
  }
  if (selected !== null) {
    const index = sorted.indexOf(selected);
    if (index >= 0 && sorted.lastIndexOf(selected) !== index) {
      const rest = sorted.filter((member) => member !== selected);
      return Array(sorted.length - rest.length).fill(selected).concat(rest);
    } else if (index > 0) {
      sorted.splice(index, 1);
      sorted.unshift(selected);
    }
  }
  return sorted;
}

function isBuiltin(entry: ProxyEntry | undefined, name: string): boolean {
  if (entry?.type) return SPECIAL_TYPES.has(entry.type);
  return BUILTIN_NAMES.has(name.toUpperCase());
}

/** Follow `now` from `entry` until a leaf is reached. */
function follow(proxies: ProxyMap, mode: RuleMode, entry: string | null): OutboundTarget {
  if (entry === null) return unresolvedTarget(mode, entry, [], 'missing');
  const chain: string[] = [];
  const seen = new Set<string>();
  let name: string | null = entry;
  while (name !== null) {
    if (seen.has(name)) {
      // A → B → A (or A → A): no concrete outbound behind the loop.
      return unresolvedTarget(mode, entry, chain, 'cycle');
    }
    seen.add(name);
    const current: ProxyEntry | undefined = proxies[name];
    if (!isGroupEntry(current)) {
      // Leaf: a real node (provider nodes may be absent from the map) or a
      // built-in outbound such as DIRECT / REJECT.
      return {
        mode,
        entry,
        chain,
        node: name,
        probe: name,
        isNode: !isBuiltin(current, name),
        unresolved: null,
      };
    }
    chain.push(name);
    if (chain.length >= MAX_DEPTH) return unresolvedTarget(mode, entry, chain, 'depth');
    const next: string | undefined = current?.now;
    if (!next) {
      // The group has nothing selected (e.g. a url-test group before its first
      // health check): there is no exit to report.
      return unresolvedTarget(mode, entry, chain, 'empty');
    }
    name = next;
  }
  return unresolvedTarget(mode, entry, chain, 'empty');
}

/** Entry group for `mode: rule`. */
function pickRuleEntry(proxies: ProxyMap): string | null {
  if (isGroupEntry(proxies[PRIMARY_GROUP])) return PRIMARY_GROUP;

  // `GLOBAL` is a root too (nothing references it), but it is the global-mode
  // selector, never the rule-mode entry.
  const groups = Object.keys(proxies).filter(
    (name) => name !== GLOBAL_GROUP && isGroupEntry(proxies[name]),
  );
  if (!groups.length) return null;
  const referenced = new Set<string>();
  for (const name of groups) {
    for (const member of proxies[name]?.all ?? []) referenced.add(member);
  }

  // The `MATCH` target is normally a primary `select` group that directly lists
  // real proxy nodes (e.g. `示例节点™-智能优选` or `Proxy`), whereas narrow service
  // selectors (e.g. `✨ Gemini`, `🤖 AI 服务`, `✈️ Telegram`) usually reference only
  // sub-groups. Prefer Selector + resolves + hasDirectNodes, breaking ties by
  // member count, unreferenced root status, and name (the backend hands the map
  // over as a `BTreeMap`, so `⚡ 自动选择` sorts before `🚀 节点选择`).
  let best: string | null = null;
  let bestScore = -1;
  let bestMembers = -1;
  let bestRoot = -1;
  for (const name of groups.sort()) {
    const entry = proxies[name];
    const allMembers = entry?.all ?? [];
    const members = allMembers.length;
    const hasDirectNodes = allMembers.some(
      (m) => !isGroupEntry(proxies[m]) && !isBuiltin(proxies[m], m),
    );
    const target = follow(proxies, 'rule', name);
    const isRoot = referenced.has(name) ? 0 : 1;
    const score =
      (entry?.type === 'Selector' ? 100 : 0) +
      (target.isNode ? 20 : target.node !== null ? 10 : 0) +
      (hasDirectNodes ? 15 : 0);
    if (
      score > bestScore ||
      (score === bestScore && members > bestMembers) ||
      (score === bestScore && members === bestMembers && isRoot > bestRoot)
    ) {
      best = name;
      bestScore = score;
      bestMembers = members;
      bestRoot = isRoot;
    }
  }
  return best;
}

/** The outbound in use for `mode`, resolved through nested groups. */
export function resolveOutbound(proxies: ProxyMap, mode: RuleMode): OutboundTarget {
  if (mode === 'direct') {
    return {
      mode,
      entry: null,
      chain: [],
      node: DIRECT_OUTBOUND,
      probe: DIRECT_OUTBOUND,
      isNode: false,
      unresolved: null,
    };
  }
  const entry =
    mode === 'global'
      ? isGroupEntry(proxies[GLOBAL_GROUP])
        ? GLOBAL_GROUP
        : null
      : pickRuleEntry(proxies);
  return follow(proxies, mode, entry);
}
