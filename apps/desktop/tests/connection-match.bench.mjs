// Run with Node 24. Times include constructing the index once per fresh snapshot.
import assert from 'node:assert/strict';
import { connectionMatcher } from '../src/lib/outbound-chain.ts';

// Logs.svelte at 9aabb48, for comparison on unambiguous TCP connections.
function scan(connections) {
  return (row) => connections.find((candidate) => {
    const metadata = candidate.metadata ?? {};
    return String(metadata.sourcePort ?? '') === String(row.localPort) &&
      String(metadata.destinationPort ?? '') === String(row.remotePort);
  });
}

function median(makeMatcher, rows, connections) {
  const samples = [];
  for (let round = 0; round < 13; round++) {
    const start = performance.now();
    const hits = rows.map(makeMatcher(connections));
    const elapsed = performance.now() - start;
    for (const [index, hit] of hits.entries()) assert.equal(hit, connections[index]);
    if (round >= 2) samples.push(elapsed);
  }
  return samples.sort((a, b) => a - b)[5];
}

for (const count of [100, 1000, 5000]) {
  const rows = Array.from({ length: count }, (_, i) => ({
    localPort: 14989 + i, remotePort: 443, localIp: '192.0.2.11', remoteIp: '192.0.2.12', protocol: 'TCP',
  }));
  const connections = rows.map((row, id) => ({
    id: String(id),
    metadata: {
      network: 'tcp',
      sourceIP: row.localIp, destinationIP: row.remoteIp,
      sourcePort: String(row.localPort), destinationPort: String(row.remotePort),
    },
  }));
  const before = median(scan, rows, connections);
  const after = median(connectionMatcher, rows, connections);
  console.log(count, 'rows', before.toFixed(3), 'ms →', after.toFixed(3), 'ms', (before / after).toFixed(1) + 'x');
}
