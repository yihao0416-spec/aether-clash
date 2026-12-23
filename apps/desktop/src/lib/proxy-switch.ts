// Race-safe node switching helpers shared by the 代理 page, the dashboard
// drawer and the floating ball.
//
// Type-only import of `./ipc` keeps this module self-contained for the Node
// regression tests (transpileModule erases it). The core rules:
//
//  * every readback is checked against a sequence + kernel-session guard;
//  * a late answer from an older click / reload is dropped, never applied;
//  * a failed first readback is retried instead of falling back to the
//    pre-switch cache (which is how a successful switch got reported as a
//    failure);
//  * if readback still cannot be confirmed, callers show a neutral
//    "submitted, not yet confirmed" message.

import type { ProxyMap } from './ipc';

export type VerifyResult =
  | { status: 'stale' }
  | { status: 'confirmed'; map: ProxyMap; actual: string; matches: boolean }
  | { status: 'unconfirmed'; map: ProxyMap | null };

export type SwitchResult =
  | { status: 'stale' }
  | { status: 'failed' }
  | { status: 'confirmed'; map: ProxyMap; actual: string; matches: boolean }
  | { status: 'unconfirmed'; map: ProxyMap | null };

export interface VerifyOptions {
  group: string;
  expected: string;
  list: () => Promise<ProxyMap>;
  /** False as soon as a newer click / read / kernel session supersedes us. */
  isCurrent: () => boolean;
  retries?: number;
  retryDelayMs?: number;
  sleep?: (ms: number) => Promise<void>;
}

const defaultSleep = (ms: number): Promise<void> =>
  new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Read the proxy map back after a selection, retrying transient failures.
 * A valid map with a concrete `now` is authoritative; a stale result is never
 * returned as confirmed. When the map cannot be read (or still lacks `now`)
 * after all attempts, the result is `unconfirmed` — callers must not compare
 * against a pre-switch cached map.
 */
export async function verifyProxyReadback(opts: VerifyOptions): Promise<VerifyResult> {
  const retries = Math.max(0, opts.retries ?? 2);
  const retryDelayMs = Math.max(0, opts.retryDelayMs ?? 120);
  const sleep = opts.sleep ?? defaultSleep;
  let lastMap: ProxyMap | null = null;

  for (let attempt = 0; attempt <= retries; attempt += 1) {
    if (!opts.isCurrent()) return { status: 'stale' };
    if (attempt > 0 && retryDelayMs > 0) await sleep(retryDelayMs);
    if (!opts.isCurrent()) return { status: 'stale' };
    try {
      const map = await opts.list();
      if (!opts.isCurrent()) return { status: 'stale' };
      lastMap = map;
      const now = map[opts.group]?.now;
      if (typeof now === 'string' && now.length > 0) {
        return {
          status: 'confirmed',
          map,
          actual: now,
          matches: now === opts.expected,
        };
      }
      // The read succeeded but the group has not settled yet: retry once more
      // before reporting the latest valid map as unconfirmed.
    } catch {
      // Transient read failure: retry. Never use the stale pre-switch cache.
    }
  }

  if (!opts.isCurrent()) return { status: 'stale' };
  return { status: 'unconfirmed', map: lastMap };
}

export interface MapReadTicket {
  /** True while this is the newest map read and the kernel session is intact. */
  isCurrent: () => boolean;
  /** True while this is still the newest map read (for busy flags). */
  isLatest: () => boolean;
}

export interface SwitchCoordinatorDeps {
  session: () => number;
  /** Apply the selection; resolves true on success, false when the error was handled. */
  select: (group: string, name: string) => Promise<boolean>;
  list: () => Promise<ProxyMap>;
  retries?: number;
  retryDelayMs?: number;
  sleep?: (ms: number) => Promise<void>;
}

/**
 * One coordinator per view. It serialises the actual select calls in click
 * order (so the last click is applied last) and uses one map sequence shared
 * by picks and reloads (so a late readback cannot overwrite a newer one).
 */
export class ProxySwitchCoordinator {
  private switchSeq = 0;
  private mapSeq = 0;
  private activeSwitches = 0;
  private selectChain: Promise<unknown> = Promise.resolve();

  constructor(private readonly deps: SwitchCoordinatorDeps) {}

  /** True while at least one switch/readback is in flight. */
  get busy(): boolean {
    return this.activeSwitches > 0;
  }

  /** Reserve the next map-read slot (used by `reload()`). */
  beginMapRead(): MapReadTicket {
    const mapId = ++this.mapSeq;
    const session = this.deps.session();
    return {
      isCurrent: () => mapId === this.mapSeq && session === this.deps.session(),
      isLatest: () => mapId === this.mapSeq,
    };
  }

  async pick(group: string, name: string): Promise<SwitchResult> {
    const switchId = ++this.switchSeq;
    const session = this.deps.session();
    const isSwitchCurrent = () =>
      switchId === this.switchSeq && session === this.deps.session();
    this.activeSwitches += 1;

    try {
      // Keep the PUTs in click order even if a previous call is slow. A stale
      // select can still be in the queue; the newer click runs right after it.
      // Never send a queued PUT into a newer kernel session after a restart /
      // profile switch: verify the session right at dequeue time.
      const runSelect = () => {
        if (session !== this.deps.session()) return Promise.resolve(false);
        return this.deps.select(group, name);
      };
      const selectPromise = this.selectChain.then(runSelect, runSelect);
      this.selectChain = selectPromise.then(
        () => undefined,
        () => undefined,
      );

      let ok = false;
      try {
        ok = await selectPromise;
      } catch {
        ok = false;
      }
      if (!isSwitchCurrent()) return { status: 'stale' };
      if (!ok) return { status: 'failed' };

      const mapId = ++this.mapSeq;
      const isCurrent = () => isSwitchCurrent() && mapId === this.mapSeq;
      return await verifyProxyReadback({
        group,
        expected: name,
        list: this.deps.list,
        isCurrent,
        retries: this.deps.retries,
        retryDelayMs: this.deps.retryDelayMs,
        sleep: this.deps.sleep,
      });
    } finally {
      this.activeSwitches -= 1;
    }
  }
}
