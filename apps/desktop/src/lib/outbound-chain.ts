import type { ConnectionEntry, SystemConnection } from './ipc';

function sameIp(a: string, b: string): boolean {
  return a === b || a.replace(/^::ffff:/i, '').toLowerCase() === b.replace(/^::ffff:/i, '').toLowerCase();
}

// Each port occupies 16 bits. Multiplication keeps the key unsigned in JS.
function portPair(source: number, destination: number): number {
  return source * 65536 + destination;
}

/** Index once per kernel snapshot. A TCP port pair can belong to several IPs. */
export function connectionMatcher(connections: readonly ConnectionEntry[]) {
  const byPorts = new Map<number, ConnectionEntry[]>();
  for (const entry of connections) {
    const m = entry.metadata;
    if (!m?.sourcePort || !m.destinationPort || (m.network && m.network.toLowerCase() !== 'tcp')) continue;
    const source = Number(m.sourcePort);
    const dest = Number(m.destinationPort);
    if (!Number.isInteger(source) || source <= 0 || source > 65535 ||
        !Number.isInteger(dest) || dest <= 0 || dest > 65535) continue;
    const key = portPair(source, dest);
    const bucket = byPorts.get(key);
    if (bucket) bucket.push(entry);
    else byPorts.set(key, [entry]);
  }
  return (row: SystemConnection): ConnectionEntry | undefined => {
    if (row.protocol && row.protocol.toLowerCase() !== 'tcp') return;
    const candidates = byPorts.get(portPair(row.localPort, row.remotePort));
    if (!candidates) return;
    let best: ConnectionEntry | undefined;
    let score = -1;
    for (const entry of candidates) {
      const { sourceIP, destinationIP } = entry.metadata!;
      if (sourceIP && !sameIp(sourceIP, row.localIp)) continue;
      if (destinationIP && !sameIp(destinationIP, row.remoteIp)) continue;
      if (sourceIP && destinationIP) return entry;
      const specificity = sourceIP || destinationIP ? 1 : 0;
      if (specificity > score) {
        best = entry;
        score = specificity;
      }
    }
    return best;
  };
}

/**
 * mihomo `/connections` reports `chains` ordered from the final outbound back
 * to the top-level inbound group (`chains[0]` is the leaf outbound that actually
 * carries traffic, e.g. `["qa-outbound", "qa-group"]`).
 */
export function exitNodeName(chains: readonly string[] | null | undefined): string | null {
  if (!chains?.length) return null;
  const first = chains[0]?.trim();
  return first ? first : null;
}

/** Human-readable chain in traffic direction: top-level group → … → leaf outbound. */
export function formatChainText(chains: readonly string[] | null | undefined): string {
  if (!chains?.length) return '';
  return [...chains].reverse().join(' → ');
}
