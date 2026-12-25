import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';

const source = readFileSync(new URL('../src/lib/outbound-chain.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const { exitNodeName, formatChainText } = await import(
  `data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`
);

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
