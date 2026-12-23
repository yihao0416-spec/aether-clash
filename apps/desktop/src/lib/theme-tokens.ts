// Pure part of the theme engine: presets, defaults, validation and the tonal
// palette derivation. No runes, no DOM, no imports — so it can be unit-tested
// with plain Node (`apps/desktop/tests/theme.test.mjs`).
//
// The reactive controller lives in `theme.svelte.ts` and re-exports everything
// here, so views keep importing from `../lib/theme.svelte`.

export type ThemeMode = 'auto' | 'light' | 'dark';
export type BorderStyle = 'none' | 'subtle' | 'outlined' | 'accent';
export type CardRadius = 'sharp' | 'standard' | 'rounded';
export type Density = 'compact' | 'standard' | 'relaxed';
export type FontSize = 'small' | 'standard' | 'large';
export type Motion = 'standard' | 'reduced';

export interface ThemePreset {
  id: string;
  name: string;
  seed: string;
}

/** Ten curated, low-saturation seeds (the first one is the default). */
export const THEME_PRESETS: ThemePreset[] = [
  { id: 'lavender', name: '薰衣草蓝', seed: '#B4C5FF' },
  { id: 'sky', name: '晴空冰蓝', seed: '#7DD3FC' },
  { id: 'mint', name: '薄荷翡翠', seed: '#86EFAC' },
  { id: 'amber', name: '琥珀暖金', seed: '#FCD34D' },
  { id: 'sakura', name: '樱花粉', seed: '#F9A8D4' },
  { id: 'lilac', name: '丁香紫', seed: '#C4B5FD' },
  { id: 'coral', name: '珊瑚红', seed: '#FDA4AF' },
  { id: 'qingdai', name: '青黛', seed: '#7CC4C0' },
  { id: 'aurora', name: '极光紫', seed: '#A99BFF' },
  { id: 'cinnabar', name: '丹砂橙', seed: '#FBBF94' },
];

/** Everything the appearance panel can change. */
export interface ThemeSettings {
  mode: ThemeMode;
  seed: string;
  pureBlack: boolean;
  borderStyle: BorderStyle;
  cardRadius: CardRadius;
  density: Density;
  fontSize: FontSize;
  motion: Motion;
}

export const DEFAULT_THEME: ThemeSettings = {
  // "Follow the system" is the default: a fresh install **and** "恢复默认外观"
  // must both land here, never on a hard-coded dark scheme.
  mode: 'auto',
  seed: THEME_PRESETS[0].seed,
  pureBlack: false,
  borderStyle: 'subtle',
  cardRadius: 'standard',
  density: 'standard',
  fontSize: 'standard',
  motion: 'standard',
};

/**
 * Saturation ceiling for the light scheme. 0.78 lets the default lavender seed
 * land on a clear, fresh Material 3 indigo (#4d6ae8-ish) instead of the dull
 * deep navy earlier rounds produced; `ensureContrast` below still guarantees
 * white ink reads at WCAG AA, so a saturated seed can never turn neon.
 */
export const LIGHT_MAX_SATURATION = 0.78;
/** Saturation floor: very grey seeds still have to read as a tint. */
const LIGHT_MIN_SATURATION = 0.34;
const DARK_MAX_SATURATION = 0.92;
const DARK_MIN_SATURATION = 0.45;

const MODES: ThemeMode[] = ['auto', 'light', 'dark'];
const BORDERS: BorderStyle[] = ['none', 'subtle', 'outlined', 'accent'];
const RADII: CardRadius[] = ['sharp', 'standard', 'rounded'];
const DENSITIES: Density[] = ['compact', 'standard', 'relaxed'];
const FONT_SIZES: FontSize[] = ['small', 'standard', 'large'];
const MOTIONS: Motion[] = ['standard', 'reduced'];
const SEED_RE = /^#[0-9a-fA-F]{6}$/;

/**
 * Validate a persisted (or otherwise untrusted) payload and fill in the
 * defaults for anything missing or invalid. Options added in a later version
 * simply fall back to their default, so an older `localStorage` entry keeps
 * working — and never resurrects a value the user cannot see any more.
 */
export function sanitizeTheme(raw: unknown): ThemeSettings {
  const out: ThemeSettings = { ...DEFAULT_THEME };
  if (!raw || typeof raw !== 'object') return out;
  const p = raw as Partial<Record<keyof ThemeSettings, unknown>>;
  if (MODES.includes(p.mode as ThemeMode)) out.mode = p.mode as ThemeMode;
  if (typeof p.seed === 'string' && SEED_RE.test(p.seed)) out.seed = p.seed;
  if (typeof p.pureBlack === 'boolean') out.pureBlack = p.pureBlack;
  if (BORDERS.includes(p.borderStyle as BorderStyle)) out.borderStyle = p.borderStyle as BorderStyle;
  if (RADII.includes(p.cardRadius as CardRadius)) out.cardRadius = p.cardRadius as CardRadius;
  if (DENSITIES.includes(p.density as Density)) out.density = p.density as Density;
  if (FONT_SIZES.includes(p.fontSize as FontSize)) out.fontSize = p.fontSize as FontSize;
  if (MOTIONS.includes(p.motion as Motion)) out.motion = p.motion as Motion;
  return out;
}

// ---------------------------------------------------------------------------
// Colour maths (sRGB <-> HSL, WCAG luminance)
// ---------------------------------------------------------------------------

function hexToRgb(hex: string): [number, number, number] {
  let h = hex.trim().replace('#', '');
  if (h.length === 3) h = h.split('').map((c) => c + c).join('');
  const n = Number.parseInt(h, 16);
  if (Number.isNaN(n) || h.length !== 6) return [180, 197, 255];
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

function rgbToHex(r: number, g: number, b: number): string {
  const to = (v: number) =>
    Math.max(0, Math.min(255, Math.round(v))).toString(16).padStart(2, '0');
  return `#${to(r)}${to(g)}${to(b)}`;
}

function rgbToHsl(r: number, g: number, b: number): [number, number, number] {
  const rn = r / 255;
  const gn = g / 255;
  const bn = b / 255;
  const max = Math.max(rn, gn, bn);
  const min = Math.min(rn, gn, bn);
  const l = (max + min) / 2;
  let h = 0;
  let s = 0;
  if (max !== min) {
    const d = max - min;
    s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
    switch (max) {
      case rn:
        h = (gn - bn) / d + (gn < bn ? 6 : 0);
        break;
      case gn:
        h = (bn - rn) / d + 2;
        break;
      default:
        h = (rn - gn) / d + 4;
    }
    h *= 60;
  }
  return [h, s, l];
}

function hslToRgb(h: number, s: number, l: number): [number, number, number] {
  const c = (1 - Math.abs(2 * l - 1)) * s;
  const hp = (((h % 360) + 360) % 360) / 60;
  const x = c * (1 - Math.abs((hp % 2) - 1));
  let r = 0;
  let g = 0;
  let b = 0;
  if (hp < 1) [r, g, b] = [c, x, 0];
  else if (hp < 2) [r, g, b] = [x, c, 0];
  else if (hp < 3) [r, g, b] = [0, c, x];
  else if (hp < 4) [r, g, b] = [0, x, c];
  else if (hp < 5) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];
  const m = l - c / 2;
  return [(r + m) * 255, (g + m) * 255, (b + m) * 255];
}

function hslHex(h: number, s: number, l: number): string {
  const [r, g, b] = hslToRgb(h, s, l);
  return rgbToHex(r, g, b);
}

function luminance(hex: string): number {
  const [r, g, b] = hexToRgb(hex).map((v) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrast(a: string, b: string): number {
  const la = luminance(a);
  const lb = luminance(b);
  const hi = Math.max(la, lb);
  const lo = Math.min(la, lb);
  return (hi + 0.05) / (lo + 0.05);
}

/** HSL saturation (0..1) of a `#rrggbb` colour. */
export function saturationOf(hex: string): number {
  return rgbToHsl(...hexToRgb(hex))[1];
}

function rgba(hex: string, alpha: number): string {
  const [r, g, b] = hexToRgb(hex);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

/** WCAG AA for normal-size text — every tonal pair below must reach this. */
const MIN_CONTRAST = 4.5;
/** Ink candidates for tonal fills (near-black navy / white). */
const INK_DARK = '#152046';
const INK_LIGHT = '#FFFFFF';
/** Neutral surfaces the accent colour is drawn on: the *hardest* one per
 *  scheme (`--card-2`), so passing here means passing on `--card` too. */
const SURFACE = { dark: '#262830', light: '#eef0f6' } as const;

/**
 * Walk a fill's lightness (in `dir`) until it reads against `ink` at AA. The
 * ink is fixed by design (dark scheme = dark ink on a light fill, light scheme
 * = white ink on a deep fill); only the fill moves. Saturated seeds such as
 * mint/amber would otherwise land on 3.6:1 white-on-fill buttons in light mode.
 */
function ensureContrast(h: number, s: number, baseL: number, ink: string, dir: 1 | -1): number {
  let l = baseL;
  for (let i = 0; i < 30; i += 1) {
    if (contrast(hslHex(h, s, l), ink) >= MIN_CONTRAST) return l;
    const next = l + dir * 0.02;
    if (next <= 0.02 || next >= 0.98) {
      l = Math.min(0.98, Math.max(0.02, next));
      break;
    }
    l = next;
  }
  return l;
}

/** Accent colour that keeps ≥ 4.5:1 against the neutral surface of `scheme`. */
function readableAccent(h: number, s: number, scheme: 'dark' | 'light'): string {
  const surface = SURFACE[scheme];
  let l = scheme === 'dark' ? 0.8 : 0.36;
  const step = scheme === 'dark' ? 0.02 : -0.02;
  for (let i = 0; i < 30; i += 1) {
    const fill = hslHex(h, s, l);
    if (contrast(fill, surface) >= MIN_CONTRAST) return fill;
    const next = l + step;
    if (next <= 0.02 || next >= 0.98) {
      l = Math.min(0.98, Math.max(0.02, next));
      break;
    }
    l = next;
  }
  return hslHex(h, s, l);
}

/** Derive the full tonal token set for one scheme from the seed. */
export function deriveTonal(seed: string, scheme: 'dark' | 'light'): Record<string, string> {
  const [h, s0] = rgbToHsl(...hexToRgb(seed));
  // Keep the seed's hue; normalise saturation so very grey seeds still read as
  // a tint while very saturated seeds do not become neon. The light scheme gets
  // a much lower ceiling: a fully saturated deep fill (an electric `#0018A8`)
  // is harsh on a white canvas, a calm indigo is not.
  const s =
    scheme === 'light'
      ? Math.min(LIGHT_MAX_SATURATION, Math.max(LIGHT_MIN_SATURATION, s0))
      : Math.min(DARK_MAX_SATURATION, Math.max(DARK_MIN_SATURATION, s0));

  // --- primary fill (active pills, switch track, wave stroke) + its ink ---
  // Dark scheme: soft light fill, dark ink. Light scheme: clear mid-tone fill,
  // white ink — start lighter (0.60) and let `ensureContrast` darken only as
  // far as AA needs, so the light scheme stays vivid instead of collapsing to
  // the same near-black navy for every seed.
  const onPrimary = scheme === 'dark' ? INK_DARK : INK_LIGHT;
  const primaryL = ensureContrast(
    h,
    s,
    scheme === 'dark' ? 0.8 : 0.6,
    onPrimary,
    scheme === 'dark' ? 1 : -1,
  );
  const primary = hslHex(h, s, primaryL);

  // --- container (selected cards): dark ink in both schemes, so the fill
  //     lightens (dir = +1) until the ink reads — a no-op when it already does.
  const onPrimaryContainer = scheme === 'dark' ? '#111B3D' : hslHex(h, s, 0.2);
  const containerL = ensureContrast(h, s, scheme === 'dark' ? 0.72 : 0.86, onPrimaryContainer, 1);
  const primaryContainer = hslHex(h, s, containerL);

  // --- accent (icons / links / active text drawn on neutral surfaces) ---
  const accent = readableAccent(h, s, scheme);

  // --- "gradient" token: kept for compatibility, but M3 uses a flat fill.
  //     The old primary→hue-shifted gradient is what gave the UI its AI-slop
  //     look; a solid `primary` (paired with `--on-primary`) reads calmer. ---
  const accentGrad = primary;

  // --- switch thumb when ON (dark disc on the light track, or white on deep) ---
  const switchOnThumb = scheme === 'dark' ? '#1A2756' : INK_LIGHT;

  return {
    '--primary': primary,
    '--on-primary': onPrimary,
    '--primary-container': primaryContainer,
    '--on-primary-container': onPrimaryContainer,
    '--primary-soft': rgba(primary, scheme === 'dark' ? 0.16 : 0.14),
    '--primary-ring': rgba(primary, scheme === 'dark' ? 0.42 : 0.36),
    '--accent': accent,
    '--accent-2': accent,
    '--accent-grad': accentGrad,
    '--wave-stroke': primary,
    '--switch-on-track': primary,
    '--switch-on-thumb': switchOnThumb,
    // Soft, non-neon "raised" ring used for active/selected surfaces: a hairline
    // outline + a tight, low-alpha shadow instead of a coloured halo.
    '--glow': `0 0 0 1px ${rgba(primary, 0.28)}`,
  };
}
