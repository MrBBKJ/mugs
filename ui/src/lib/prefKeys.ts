import { usable } from './combo.ts';

/** The page's own settings (`localStorage`) that travel in an export file (`export.rs` has the same list). */
export const PREF_KEYS = ['theme', 'shortcuts', 'language', 'notify', 'terminalPaste'] as const;

/** Only those, only as strings, no longer than the backend takes. `asks`: pasting asks here, and a
 *  file must not turn that off. */
export function pickPrefs(from: Record<string, unknown>, asks: boolean): [string, string][] {
  return PREF_KEYS.flatMap((k): [string, string][] => {
    const v = from[k];
    if (asks && k === 'terminalPaste' && v === 'now') return [];
    return typeof v === 'string' && v.length <= 8192 ? [[k, v]] : [];
  });
}

// How each saved setting is read, shared by the stores and by the import preview: unknown or
// garbled values are dropped the same way in both.

export interface ThemeValue { name: string; custom: Record<'bg' | 'surface' | 'fg' | 'accent', string> }
export type NotifyValue = { ended: boolean; waiting: boolean; bell: boolean; quiet: boolean; quietSecs: number };

function json(raw: string | null): any {
  try {
    return JSON.parse(raw ?? '{}') ?? {};
  } catch {
    return {};
  }
}

/** Only known names and `#rrggbb` colours; the rest stays as in `base`. */
export function parseTheme(raw: string | null, names: string[], base: ThemeValue): ThemeValue {
  const t = json(raw);
  const custom = { ...base.custom };
  for (const k of ['bg', 'surface', 'fg', 'accent'] as const) if (/^#[0-9a-f]{6}$/i.test(t.custom?.[k])) custom[k] = t.custom[k];
  return { name: names.includes(t.name) ? t.name : base.name, custom };
}

export const parseLanguage = (raw: string | null, langs: readonly string[]) => (raw && langs.includes(raw) ? raw : 'system');

export function parseNotify(raw: string | null, defaults: NotifyValue, choices: number[]): NotifyValue {
  const stored = json(raw);
  const out = { ...defaults };
  for (const k of ['ended', 'waiting', 'bell', 'quiet'] as const) if (typeof stored[k] === 'boolean') out[k] = stored[k];
  if (choices.includes(stored.quietSecs)) out.quietSecs = stored.quietSecs;
  return out;
}

export function parseShortcuts<K extends string>(raw: string | null, defaults: Record<K, string[]>): Record<K, string[]> {
  const saved = json(raw);
  const keys = { ...defaults };
  for (const id of Object.keys(defaults) as K[]) {
    const v = saved[id];
    if (Array.isArray(v) && v.length <= 4 && v.every((c) => typeof c === 'string' && /^[A-Za-z0-9+]{1,40}$/.test(c) && !usable(c))) keys[id] = v;
  }
  return keys;
}

export interface PrefState {
  theme: ThemeValue; shortcuts: Record<string, string[]>; language: string; notify: NotifyValue; terminalPaste: string;
}
export interface PrefRules {
  themes: string[]; shortcuts: Record<string, string[]>; langs: readonly string[]; notify: NotifyValue; quiet: number[];
}
/** `id`: the shortcut's action or the notification's field. */
export interface PrefChange { key: (typeof PREF_KEYS)[number]; id?: string; from: unknown; to: unknown }

/** What `applyPrefs(from)` would change. */
export function prefChanges(now: PrefState, from: Record<string, unknown>, rules: PrefRules): PrefChange[] {
  const out: PrefChange[] = [];
  for (const [key, raw] of pickPrefs(from, now.terminalPaste === 'ask')) {
    const k = key as PrefChange['key'];
    const add = (a: unknown, b: unknown, id?: string) => { if (JSON.stringify(a) !== JSON.stringify(b)) out.push({ key: k, id, from: a, to: b }); };
    if (k === 'theme') {
      const next = parseTheme(raw, rules.themes, now.theme);
      // `now.theme` is the live state, which holds more than what is saved.
      if (JSON.stringify({ name: now.theme.name, custom: now.theme.custom }) !== JSON.stringify(next)) out.push({ key: k, from: now.theme.name, to: next.name });
    } else if (k === 'shortcuts') {
      const next = parseShortcuts(raw, rules.shortcuts);
      for (const id of Object.keys(rules.shortcuts)) add(now.shortcuts[id], next[id], id);
    } else if (k === 'language') add(now.language, parseLanguage(raw, rules.langs));
    else if (k === 'notify') {
      const next = parseNotify(raw, rules.notify, rules.quiet);
      for (const id of Object.keys(rules.notify) as (keyof NotifyValue)[]) add(now.notify[id], next[id], id);
    } else add(now.terminalPaste, raw === 'now' ? 'now' : 'ask');
  }
  return out;
}
