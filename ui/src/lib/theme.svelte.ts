// The program's colour theme: chosen on each computer (kept in this window's storage, not
// in the hosts file). Terminals with the "Jak motyw programu" colours follow it.
import { parseTheme } from './prefKeys';
import { appScheme, PLAIN_ANSI, SCHEMES, type Palette } from './vt';
import { t } from './i18n';

export type ThemeName = 'system' | 'dark' | 'light' | 'dracula' | 'graphite' | 'custom';
export interface CustomTheme { bg: string; surface: string; fg: string; accent: string }

/** The tiles are drawn from each theme's CSS variables (app.css), so nothing here can drift. */
export const THEMES: { id: ThemeName; label: string }[] = [
  { id: 'system', get label() { return t('settings.theme.system'); } },
  { id: 'dark', get label() { return t('common.scheme.dark'); } },
  { id: 'light', get label() { return t('common.scheme.light'); } },
  { id: 'dracula', label: 'Dracula' },
  { id: 'graphite', get label() { return t('settings.theme.graphite'); } },
  { id: 'custom', get label() { return t('settings.theme.custom'); } },
];

const DEFAULT_CUSTOM: CustomTheme = { bg: '#1e1e2e', surface: '#27273a', fg: '#e4e4ef', accent: '#7aa2f7' };
/** Grafit's four colours (its page colours are in app.css, worked out as for an own theme). */
const GRAPHITE: CustomTheme = { bg: '#212121', surface: '#191919', fg: '#e4e4ef', accent: '#e49c19' };

export const theme = $state({
  name: 'system' as ThemeName,
  custom: { ...DEFAULT_CUSTOM },
  /** The system asks for dark (followed by "Jak w systemie"). */
  systemDark: false,
});

/** Relative luminance of `#rrggbb` (WCAG). */
function luminance(hex: string): number {
  const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
    .map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}

/** WCAG contrast of two `#rrggbb` colours (1 to 21). */
export function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}

/** Text on a solid folder colour: white or near black, whichever reads better. */
export const onColor = (colour: string) => (contrast(colour, '#ffffff') >= contrast(colour, '#0b0b0b') ? '#ffffff' : '#0b0b0b');

/** `a` mixed with `b`, `t` of the way (0 to 1). */
function mix(a: string, b: string, t: number): string {
  const ch = (h: string, i: number) => parseInt(h.slice(i, i + 2), 16);
  return '#' + [1, 3, 5].map((i) => Math.round(ch(a, i) + (ch(b, i) - ch(a, i)) * t).toString(16).padStart(2, '0')).join('');
}

/** The theme actually shown ("Jak w systemie" resolved). */
const shown = () => (theme.name === 'system' ? (theme.systemDark ? 'dark' : 'light') : theme.name);

/** Terminal colours worked out from a theme's four colours. */
function paletteOf(c: CustomTheme): Palette {
  const dark = luminance(c.bg) < 0.4;
  return { background: c.bg, foreground: c.fg, cursor: c.accent, selection: mix(c.bg, c.accent, 0.35), ansi: PLAIN_ANSI[dark ? 'dark' : 'light'] };
}

/** Terminal colours for "Jak motyw programu". */
appScheme.palette = (): Palette => {
  const t = shown();
  if (t === 'custom') return paletteOf(theme.custom);
  if (t === 'graphite') return paletteOf(GRAPHITE);
  return SCHEMES[t];
};

/** CSS variables of an own theme, everything else worked out from its four colours. */
export function customVars(c: CustomTheme): Record<string, string> {
  const dark = luminance(c.bg) < 0.4;
  const plate = mix(c.surface, c.fg, 0.2);
  return {
    '--plate': plate, '--plate-ink': contrast(c.fg, plate) >= 4.5 ? c.fg : onColor(plate),
    '--bg': c.bg, '--surface': c.surface, '--fg': c.fg, '--accent': c.accent,
    '--muted': mix(c.surface, c.fg, 0.1), '--fg-muted': mix(c.fg, c.bg, 0.35), '--border': mix(c.bg, c.fg, 0.4), '--line': mix(c.bg, c.fg, 0.15),
    '--ring': c.fg, '--selection': mix(c.surface, c.accent, 0.25), '--term-bg': c.bg, '--term-fg': c.fg,
    '--on-accent': luminance(c.accent) > 0.35 ? '#0b0b0b' : '#ffffff',
    '--danger': dark ? '#f87171' : '#b91c1c', '--warn': dark ? '#f2b84b' : '#b45309', '--warn-bg': dark ? '#422006' : '#fef3c7', '--warn-fg': dark ? '#fde68a' : '#78350f',
    '--shadow-pop': dark ? '0 8px 24px rgb(0 0 0 / 0.35)' : '0 8px 24px rgb(0 0 0 / 0.08)',
    '--shadow-modal': dark ? '0 16px 40px rgb(0 0 0 / 0.3)' : '0 16px 48px rgb(0 0 0 / 0.14)',
    '--scrim-strong': dark ? 'rgb(6 10 14 / 0.72)' : `color-mix(in srgb, ${c.bg} 84%, transparent)`,
    'color-scheme': dark ? 'dark' : 'light',
  };
}

const KEYS = Object.keys(customVars(DEFAULT_CUSTOM));

/** Shows the current theme on the page. */
function applyTheme() {
  const root = document.documentElement;
  root.dataset.theme = theme.name;
  for (const k of KEYS) root.style.removeProperty(k);
  if (theme.name === 'custom') for (const [k, v] of Object.entries(customVars(theme.custom))) root.style.setProperty(k, v);
}

/** Remembers the theme on this computer (missing storage, e.g. a private window: not kept). */
export function saveTheme() {
  try {
    localStorage.setItem('theme', JSON.stringify({ name: theme.name, custom: theme.custom }));
  } catch {
    // not kept
  }
  applyTheme();
}

/** The saved theme (only known names and `#rrggbb` colours). */
function readTheme() {
  try {
    const t = parseTheme(localStorage.getItem('theme'), THEMES.map((x) => x.id), theme);
    theme.name = t.name as ThemeName;
    Object.assign(theme.custom, t.custom);
  } catch {
    // storage not available
  }
}

/** The saved theme again, after an import wrote it. */
export function reloadTheme() {
  readTheme();
  saveTheme();
}

/** At start: the saved theme, and the system's choice. */
export function loadTheme() {
  readTheme();
  const media = matchMedia('(prefers-color-scheme: dark)');
  theme.systemDark = media.matches;
  media.addEventListener('change', (e) => (theme.systemDark = e.matches));
  applyTheme();
}

export const resetCustom = () => Object.assign(theme.custom, DEFAULT_CUSTOM);
