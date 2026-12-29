import assert from 'node:assert/strict';
import { test } from 'node:test';
import { exitNodeName, formatChainText, connectionMatcher } from '../src/lib/outbound-chain.ts';

test('TCP rows use matching endpoints, ignoring UDP and tolerating missing IPs', () => {
  const ports = { sourcePort: '52340', destinationPort: 443 };
  const row = { localPort: 52340, remotePort: 443, localIp: '192.0.2.1', remoteIp: '192.0.2.2' };
  const candidates = [
    { id: 'udp', metadata: { ...ports, network: 'udp' } },
    { id: 'other', metadata: { ...ports, destinationIP: '192.0.2.3' } },
    { id: 'partial', metadata: ports },
    { id: 'exact', metadata: { ...ports, sourceIP: '::ffff:192.0.2.1', destinationIP: row.remoteIp } },
  ];
  const match = connectionMatcher(candidates);
  assert.equal(match(row)?.id, 'exact');
  assert.equal(match({ ...row, remoteIp: '192.0.2.4' })?.id, 'partial');
  assert.equal(match({ ...row, remotePort: 80 }), undefined);
  assert.equal(match({ ...row, protocol: 'udp' }), undefined);
  assert.equal(connectionMatcher(candidates.slice(0, 2))(row), undefined);
});

test('exitNodeName picks chains[0] (mihomo leaf outbound first, group second)', () => {
  // Verified against real mihomo /connections: chains = [qa-outbound, qa-group].
  assert.equal(exitNodeName(['qa-outbound', 'qa-group']), 'qa-outbound');
  assert.equal(exitNodeName(['🇭🇰 香港 01', '🚀 节点选择', '🌐 分流']), '🇭🇰 香港 01');
  assert.equal(exitNodeName(['DIRECT']), 'DIRECT');
  assert.equal(exitNodeName([]), null);
  assert.equal(exitNodeName(null), null);
  assert.equal(exitNodeName(undefined), null);
  assert.equal(exitNodeName(['   ', 'group']), null);
});

test('formatChainText renders traffic direction (top group → ... → leaf) for human reading', () => {
  assert.equal(formatChainText(['qa-outbound', 'qa-group']), 'qa-group → qa-outbound');
  assert.equal(formatChainText(['leaf', 'mid', 'top']), 'top → mid → leaf');
  assert.equal(formatChainText([]), '');
  assert.equal(formatChainText(undefined), '');
});
