import { test } from 'node:test';
import assert from 'node:assert/strict';
import { t, systemLang, useLanguage, type Msg } from './i18n.ts';
import * as common from './locales/common.ts';
import * as main from './locales/main.ts';
import * as host from './locales/host.ts';
import * as settings from './locales/settings.ts';
import * as session from './locales/session.ts';
import * as vault from './locales/vault.ts';
import * as addons from './locales/addons.ts';
import { usable } from './combo.ts';

test('numbers take the right form in each language', () => {
  const pl = [1, 2, 4, 5, 12, 22, 25].map((n) => t('main.mugs', { n }, 'pl'));
  assert.deepEqual(pl, ['1 kubek na stole', '2 kubki na stole', '4 kubki na stole', '5 kubków na stole',
    '12 kubków na stole', '22 kubki na stole', '25 kubków na stole']);
  assert.equal(t('main.mugs', { n: 1 }, 'en'), '1 mug on the table');
  assert.equal(t('main.mugs', { n: 3 }, 'en'), '3 mugs on the table');
});

test('values go into their places, unknown ones stay visible', () => {
  assert.equal(t('settings.shortcuts.set', { action: 'Nowy host', keys: '⌘N' }, 'pl'), '„Nowy host”: ⌘N.');
  assert.equal(t('settings.shortcuts.set', { action: 'New host' }, 'en'), '“New host”: {keys}.');
});

test('the chosen language applies everywhere, also in plain modules', () => {
  const state = { lang: 'en' as 'pl' | 'en' };
  useLanguage(state);
  assert.equal(usable('KeyA', false), 'A shortcut needs Ctrl or Alt.');
  state.lang = 'pl';
  assert.equal(usable('KeyA', false), 'Skrót musi zawierać Ctrl albo Alt.');
});

test('"as in the system" is Polish only for a Polish system', () => {
  assert.equal(systemLang('pl-PL'), 'pl');
  assert.equal(systemLang('pl'), 'pl');
  assert.equal(systemLang('en-US'), 'en');
  assert.equal(systemLang('de-DE'), 'en');
  assert.equal(systemLang('plt'), 'en');
});

test('English has the same places as Polish', () => {
  const holes = (m: Msg) => [...new Set((typeof m === 'string' ? [m] : Object.values(m)).flatMap((s) => s.match(/\{\w+\}/g) ?? []))].sort();
  for (const d of [common, main, host, settings, session, vault, addons]) {
    for (const [k, pl] of Object.entries(d.pl)) assert.deepEqual(holes((d.en as Record<string, Msg>)[k]), holes(pl as Msg), k);
  }
});

test('waiting sessions are counted in good Polish', () => {
  assert.deepEqual([1, 3, 5].map((n) => t('main.waitingSuffix', { n }, 'pl')), [', 1 czeka na Ciebie', ', 3 czekają na Ciebie', ', 5 czeka na Ciebie']);
});
