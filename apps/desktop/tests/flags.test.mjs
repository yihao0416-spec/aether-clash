// Regression tests for country / region flag detection (`src/lib/flags.ts`).

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';

const source = readFileSync(new URL('../src/lib/flags.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const { detectCountryCode, stripFlagEmoji } = await import(
  `data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`
);

test('traffic, expiry, and special pseudo-nodes never match a country flag', () => {
  assert.equal(detectCountryCode('剩余流量：1022.87 GB'), null);
  assert.equal(detectCountryCode('距离下次重置剩余：30 天'), null);
  assert.equal(detectCountryCode('套餐到期：2027-01-17'), null);
  assert.equal(detectCountryCode('DIRECT'), null);
  assert.equal(detectCountryCode('REJECT'), null);
  assert.equal(detectCountryCode('Node-ID-01'), null);
  assert.equal(detectCountryCode('Auto-IN-02'), null);
  assert.equal(detectCountryCode('Traffic 100 GB'), null);
  assert.equal(detectCountryCode('Traffic 100GB'), null);
  assert.equal(detectCountryCode('server in test'), null);
  assert.equal(detectCountryCode('no limit'), null);
  assert.equal(detectCountryCode('at home'), null);
});

test('exact 2-letter egress ISO codes still resolve including GB and UK', () => {
  assert.equal(detectCountryCode('GB'), 'GB');
  assert.equal(detectCountryCode('UK'), 'GB');
  assert.equal(detectCountryCode('HK'), 'HK');
  assert.equal(detectCountryCode('TW'), 'TW');
  assert.equal(detectCountryCode('US'), 'US');
  assert.equal(detectCountryCode('JP'), 'JP');
  assert.equal(detectCountryCode('IN'), 'IN');
  assert.equal(detectCountryCode('ID'), 'ID');
});

test('real proxy node names resolve accurately across emoji, keywords, and codes', () => {
  assert.equal(detectCountryCode('🇭🇰香港高速01|BGP|CMCU'), 'HK');
  assert.equal(detectCountryCode('SG新加坡高速01|BGP|CTCUCM'), 'SG');
  assert.equal(detectCountryCode('英国伦敦01|CTCU|0.1x'), 'GB');
  assert.equal(detectCountryCode('美国高速01|CTCU|0.1x'), 'US');
  assert.equal(detectCountryCode('日本高速01|BGP|CUCM'), 'JP');
  assert.equal(detectCountryCode('UK-London-01'), 'GB');
  assert.equal(detectCountryCode('India Mumbai 01'), 'IN');
});

test('stripFlagEmoji removes leading regional indicator sequences only', () => {
  assert.equal(stripFlagEmoji('🇭🇰香港高速01|BGP|CMCU'), '香港高速01|BGP|CMCU');
  assert.equal(stripFlagEmoji('🇹🇼 台湾节点'), '台湾节点');
  assert.equal(stripFlagEmoji('新加坡高速01'), '新加坡高速01');
});
