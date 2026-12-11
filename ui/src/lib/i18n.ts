// The program's languages: Polish (the original) and English. Every text shown to people comes
// from `t('area.key')`; the words live in `locales/<area>.ts`, one file per part of the program.
// A key without an English text is a type error (see `Dict`), so `npm run check` finds it.
//
// Plain TypeScript (no runes), so the Node tests can import it. The reactive language lives in
// `language.svelte.ts`, which hands its state over with `useLanguage`: reading it inside `t` makes
// every text on screen follow a change of language at once.

import * as common from './locales/common.ts';
import * as main from './locales/main.ts';
import * as host from './locales/host.ts';
import * as settings from './locales/settings.ts';
import * as session from './locales/session.ts';
import * as vault from './locales/vault.ts';

export type Lang = 'pl' | 'en';
export const LANGS: readonly Lang[] = ['pl', 'en'];

/** One text, or its forms for a number (`{n}`): Polish has one / few / many, English one / other. */
export type Msg = string | { one: string; few?: string; many?: string; other: string };
/** The English side of a dictionary: every Polish key, nothing more. */
export type Dict<T> = { [K in keyof T]: Msg };

const PL = { ...common.pl, ...main.pl, ...host.pl, ...settings.pl, ...session.pl, ...vault.pl };
const EN: Dict<typeof PL> = { ...common.en, ...main.en, ...host.en, ...settings.en, ...session.en, ...vault.en };
export type Key = keyof typeof PL;
const DICTS: Record<Lang, Record<string, Msg>> = { pl: PL, en: EN };

let source: { lang: Lang } = { lang: 'pl' };
/** The language state `t` reads (a `$state` object in the program, a plain one in tests). */
export function useLanguage(s: { lang: Lang }) {
  source = s;
}
export const currentLang = (): Lang => source.lang;

const rules = new Map<Lang, Intl.PluralRules>();
function form(m: Exclude<Msg, string>, n: number, lang: Lang): string {
  let r = rules.get(lang);
  if (!r) rules.set(lang, (r = new Intl.PluralRules(lang)));
  const c = r.select(n);
  return (c === 'one' || c === 'few' || c === 'many' ? m[c] : undefined) ?? m.other;
}

/** The text of `key` in the current language, `{name}` replaced from `vars` (`{n}` also picks the plural form). */
export function t(key: Key, vars?: Record<string, string | number>, lang: Lang = source.lang): string {
  const m = DICTS[lang][key] ?? PL[key];
  const text = typeof m === 'string' ? m : form(m, Number(vars?.n ?? 0), lang);
  return vars ? text.replace(/\{(\w+)\}/g, (all, v: string) => (v in vars ? String(vars[v]) : all)) : text;
}

/** Whether `key` exists (for keys built from data, e.g. an error code from the backend). */
export const known = (key: string): key is Key => key in PL;

/** The language that "as in the system" means here: Polish for a Polish system, English otherwise. */
export function systemLang(locale = typeof navigator === 'undefined' ? 'pl' : navigator.language): Lang {
  return /^pl\b/i.test(locale) ? 'pl' : 'en';
}

/** BCP 47 tag for dates and numbers. */
export const locale = (lang: Lang = source.lang) => (lang === 'pl' ? 'pl-PL' : 'en-GB');

/** A `{ value: label }` table whose labels follow the language (read like plain strings). */
export function labels<K extends string>(keys: Record<K, Key>): Record<K, string> {
  const o = {} as Record<K, string>;
  for (const k in keys) Object.defineProperty(o, k, { get: () => t(keys[k]), enumerable: true });
  return o;
}

/** `[value, label, …]` rows whose texts (every place after the first) follow the language. */
export function rows<V, R extends [V, ...string[]]>(list: [V, ...Key[]][]): R[] {
  return list.map(([v, ...keys]) => {
    const row = [v] as unknown as R;
    keys.forEach((k, i) => Object.defineProperty(row, i + 1, { get: () => t(k), enumerable: true }));
    (row as unknown[]).length = keys.length + 1;
    return row;
  });
}
