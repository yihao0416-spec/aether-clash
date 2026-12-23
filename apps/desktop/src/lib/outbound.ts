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
  const roots = new Set(groups.filter((name) => !referenced.has(name)));

  // The `MATCH` target is normally the outermost group, normally a manual
  // `select` one and normally the one that lists everything. Score every
  // candidate on that; ties go to the group with the most members, then to the
  // first name — the backend hands the map over as a `BTreeMap`, so `⚡ 自动选择`
  // sorts before `🚀 节点选择` and "first in the map" is never the answer.
  let best: string | null = null;
  let bestScore = -1;
  let bestMembers = -1;
  for (const name of groups.slice().sort()) {
    const target = follow(proxies, 'rule', name);
    const members = proxies[name]?.all?.length ?? 0;
    const score =
      (roots.has(name) ? 8 : 0) + // outermost group
      (proxies[name]?.type === 'Selector' ? 4 : 0) + // rules target select groups
      (target.isNode ? 2 : 0) + // ends in a real node
      (target.node !== null ? 1 : 0); // resolves at all
    if (score > bestScore || (score === bestScore && members > bestMembers)) {
      best = name;
      bestScore = score;
      bestMembers = members;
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
