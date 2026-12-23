// Regression tests for the pure theme engine (`src/lib/theme-tokens.ts`).
//
// Same harness as `outbound.test.mjs`: Node's built-in `node:test` + the
// TypeScript compiler that is already a devDependency (the module has no
// imports, so the transpiled output can be loaded from a `data:` URL).

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';

const source = readFileSync(new URL('../src/lib/theme-tokens.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
});
const {
  DEFAULT_THEME,
  LIGHT_MAX_SATURATION,
  THEME_PRESETS,
  contrast,
  deriveTonal,
  sanitizeTheme,
  saturationOf,
} = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);

test('the default theme follows the system and is never hard-coded dark', () => {
  // Regression: "恢复默认外观" used to land on 深色.
  assert.equal(DEFAULT_THEME.mode, 'auto');
  assert.equal(sanitizeTheme(undefined).mode, 'auto');
  assert.equal(sanitizeTheme(null).mode, 'auto');
  assert.equal(sanitizeTheme('garbage').mode, 'auto');
  assert.equal(sanitizeTheme({ mode: 'nope' }).mode, 'auto');
});

test('persisted payloads keep known fields and default the new options', () => {
  // An entry written before density / fontSize / motion existed.
  const old = sanitizeTheme({ mode: 'light', seed: '#7DD3FC', pureBlack: true, borderStyle: 'outlined' });
  assert.equal(old.mode, 'light');
  assert.equal(old.seed, '#7DD3FC');
  assert.equal(old.pureBlack, true);
  assert.equal(old.borderStyle, 'outlined');
  assert.equal(old.density, DEFAULT_THEME.density);
  assert.equal(old.fontSize, DEFAULT_THEME.fontSize);
  assert.equal(old.motion, DEFAULT_THEME.motion);

  // Every new option round-trips.
  const full = sanitizeTheme({
    mode: 'dark',
    seed: '#A99BFF',
    pureBlack: false,
    borderStyle: 'accent',
    cardRadius: 'rounded',
    density: 'compact',
    fontSize: 'large',
    motion: 'reduced',
  });
  assert.deepEqual(full, {
    mode: 'dark',
    seed: '#A99BFF',
    pureBlack: false,
    borderStyle: 'accent',
    cardRadius: 'rounded',
    density: 'compact',
    fontSize: 'large',
    motion: 'reduced',
  });

  // Invalid values never leak in.
  assert.equal(sanitizeTheme({ seed: 'red' }).seed, DEFAULT_THEME.seed);
  assert.equal(sanitizeTheme({ cardRadius: 'huge' }).cardRadius, DEFAULT_THEME.cardRadius);
  assert.equal(sanitizeTheme({ density: 3 }).density, DEFAULT_THEME.density);
});

test('there are ten presets and the first one is the default seed', () => {
  assert.equal(THEME_PRESETS.length, 10);
  assert.equal(THEME_PRESETS[0].seed, DEFAULT_THEME.seed);
  const ids = new Set(THEME_PRESETS.map((p) => p.id));
  assert.equal(ids.size, THEME_PRESETS.length, 'preset ids must be unique');
  for (const preset of THEME_PRESETS) {
    assert.match(preset.seed, /^#[0-9A-F]{6}$/i, `${preset.id} has a hex seed`);
    assert.ok(preset.name.length > 0);
  }
});

test('the light scheme never derives an electric primary', () => {
  // Regression: the light primary used to be a fully saturated `#0018A8`.
  for (const preset of [...THEME_PRESETS, { id: 'custom', name: 'x', seed: '#1E40FF' }]) {
    const light = deriveTonal(preset.seed, 'light');
    const s = saturationOf(light['--primary']);
    // +0.02: the value is written as 8-bit hex, so the round-trip through RGB
    // can move the measured saturation by a few thousandths.
    assert.ok(
      s <= LIGHT_MAX_SATURATION + 0.02,
      `${preset.id}: light --primary saturation ${s.toFixed(2)} exceeds ${LIGHT_MAX_SATURATION}`,
    );
    // …and it still reads against white ink (WCAG AA).
    assert.ok(
      contrast(light['--primary'], light['--on-primary']) >= 4.4,
      `${preset.id}: light --on-primary must reach AA on --primary`,
    );
  }
});

test('both schemes keep every tonal pair readable', () => {
  // 4.4 instead of 4.5: `ensureContrast` guarantees AA on the exact HSL value,
  // the 8-bit hex round-trip can shave off a few hundredths.
  for (const scheme of ['dark', 'light']) {
    for (const preset of THEME_PRESETS) {
      const t = deriveTonal(preset.seed, scheme);
      assert.ok(
        contrast(t['--primary'], t['--on-primary']) >= 4.4,
        `${preset.id}/${scheme}: --on-primary on --primary`,
      );
      assert.ok(
        contrast(t['--primary-container'], t['--on-primary-container']) >= 4.4,
        `${preset.id}/${scheme}: --on-primary-container on --primary-container`,
      );
    }
  }
});
