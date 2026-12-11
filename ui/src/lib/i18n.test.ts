import { test } from 'node:test';
import assert from 'node:assert/strict';
import { t, systemLang, useLanguage, known } from './i18n.ts';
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

test('keys from data are checked before use', () => {
  assert.ok(known('main.mugs'));
  assert.ok(!known('main.nothing'));
});
