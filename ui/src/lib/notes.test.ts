import { test } from 'node:test';
import assert from 'node:assert/strict';
import { filterNotes } from './notes.ts';

test('every word in the text or the date, without accents', () => {
  const notes = [{ text: 'Zmieniłem w /etc/nginx', d: '21.12' }, { text: 'restart', d: '22.12' }];
  const find = (q: string) => filterNotes(notes, q, (n) => n.d).map((n) => n.text);
  assert.equal(find('').length, 2);
  assert.deepEqual(find('ZMIENILEM nginx'), ['Zmieniłem w /etc/nginx']);
  assert.deepEqual(find('22.12'), ['restart']);
  assert.deepEqual(find('nginx restart'), []);
});
