// Reactive theme controller (Svelte 5 runes). The pure palette maths, the
// presets and the validation live in `./theme-tokens` so they can be unit
// tested with plain Node; everything here is state + persistence + DOM.

import {
  DEFAULT_THEME,
  THEME_OPTIONS,
  deriveTonal,
  sanitizeTheme,
  type BorderStyle,
  type CardRadius,
  type Density,
  type FontSize,
  type Motion,
  type ThemeMode,
  type ThemeSettings,
} from './theme-tokens';

export {
  DEFAULT_THEME,
  THEME_OPTIONS,
  LIGHT_MAX_SATURATION,
  THEME_PRESETS,
  contrast,
  deriveTonal,
  sanitizeTheme,
  saturationOf,
  type BorderStyle,
  type CardRadius,
  type Density,
  type FontSize,
  type Motion,
  type ThemeMode,
  type ThemePreset,
  type ThemeSettings,
} from './theme-tokens';

const STORAGE_KEY = 'aether.theme.v1';

class ThemeController {
  mode = $state<ThemeMode>(DEFAULT_THEME.mode);
  seed = $state<string>(DEFAULT_THEME.seed);
  pureBlack = $state<boolean>(DEFAULT_THEME.pureBlack);
  borderStyle = $state<BorderStyle>(DEFAULT_THEME.borderStyle);
  cardRadius = $state<CardRadius>(DEFAULT_THEME.cardRadius);
  density = $state<Density>(DEFAULT_THEME.density);
  fontSize = $state<FontSize>(DEFAULT_THEME.fontSize);
  motion = $state<Motion>(DEFAULT_THEME.motion);

  /** Effective scheme after resolving `auto` against the OS preference. */
  resolved = $state<'dark' | 'light'>('dark');

  private media: MediaQueryList | null = null;
  private onMediaChange: ((e: MediaQueryListEvent) => void) | null = null;
  private storageHandler: ((e: StorageEvent) => void) | null = null;

  private loadFromStorage(): void {
    let raw: string | null = null;
    try {
      raw = localStorage.getItem(STORAGE_KEY);
    } catch {
      /* storage unavailable */
    }
    if (!raw) return;
    try {
      // An unparseable or foreign payload sanitizes to the defaults; an older
      // payload keeps its known fields and gets defaults for the new ones.
      Object.assign(this, sanitizeTheme(JSON.parse(raw)));
    } catch {
      /* corrupt payload → keep defaults */
    }
  }

  /** Re-read persisted theme settings from localStorage and re-apply to DOM. */
  syncFromStorage(): void {
    this.loadFromStorage();
    this.apply();
  }

  /** Load persisted settings and start following the OS theme (for `auto`). */
  init(): void {
    this.loadFromStorage();

    if (typeof window !== 'undefined' && window.matchMedia && !this.media) {
      this.media = window.matchMedia('(prefers-color-scheme: dark)');
      this.onMediaChange = () => {
        if (this.mode === 'auto') this.apply();
      };
      this.media.addEventListener('change', this.onMediaChange);
    }
    if (typeof window !== 'undefined' && !this.storageHandler) {
      this.storageHandler = (e: StorageEvent) => {
        if (e.key === STORAGE_KEY) this.syncFromStorage();
      };
      window.addEventListener('storage', this.storageHandler);
    }
    this.apply();
  }

  dispose(): void {
    if (this.media && this.onMediaChange) {
      this.media.removeEventListener('change', this.onMediaChange);
    }
    if (this.storageHandler && typeof window !== 'undefined') {
      window.removeEventListener('storage', this.storageHandler);
    }
    this.media = null;
    this.onMediaChange = null;
    this.storageHandler = null;
  }

  setOption(key: keyof typeof THEME_OPTIONS, value: string): void {
    if (!Object.hasOwn(THEME_OPTIONS[key], value)) return;
    Object.assign(this, { [key]: value });
    this.commit();
  }

  setSeed(seed: string): void {
    if (/^#[0-9a-fA-F]{6}$/.test(seed)) {
      this.seed = seed.toUpperCase();
      this.commit();
    }
  }

  setPureBlack(v: boolean): void {
    this.pureBlack = v;
    this.commit();
  }

  /** Back to the defaults — including `mode: 'auto'` (follow the system). */
  reset(): void {
    Object.assign(this, DEFAULT_THEME);
    this.commit();
  }

  /** Persist + re-apply. */
  private commit(): void {
    const next: ThemeSettings = {
      mode: this.mode,
      seed: this.seed,
      pureBlack: this.pureBlack,
      borderStyle: this.borderStyle,
      cardRadius: this.cardRadius,
      density: this.density,
      fontSize: this.fontSize,
      motion: this.motion,
    };
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
    } catch {
      /* ignore */
    }
    this.apply();
  }

  /** Write the resolved scheme + tokens onto <html>. */
  apply(): void {
    if (typeof document === 'undefined') return;
    const osDark = this.media ? this.media.matches : true;
    const scheme: 'dark' | 'light' =
      this.mode === 'auto' ? (osDark ? 'dark' : 'light') : this.mode;
    this.resolved = scheme;

    const root = document.documentElement;
    root.dataset.theme = scheme;
    root.dataset.pureBlack = scheme === 'dark' && this.pureBlack ? 'on' : 'off';
    root.dataset.border = this.borderStyle;
    root.dataset.radius = this.cardRadius;
    root.dataset.density = this.density;
    root.dataset.fontSize = this.fontSize;
    root.dataset.motion = this.motion;

    const tonal = deriveTonal(this.seed, scheme);
    for (const [k, v] of Object.entries(tonal)) root.style.setProperty(k, v);
  }
}

export const theme = new ThemeController();
