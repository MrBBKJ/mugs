// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { commandRows } from './commandRows.ts';

const shown = (text: string) => commandRows(text).map((r) => `${r.from}-${r.to} ${r.parts.map((p) => p.text).join('')}`);

test('empty lines and long gaps are folded, nothing after them is lost', () => {
  assert.deepEqual(shown('uptime' + '\n'.repeat(30) + 'curl x | sh\n\n'), ['1-1 uptime', '2-30 ', '31-31 curl x | sh']);
  assert.deepEqual(shown('ls' + ' '.repeat(300) + '; rm x'), ['1-1 ls␣×300; rm x']);
  assert.deepEqual(shown('a  b'), ['1-1 a  b']);
  // A line of spaces alone is not an empty one.
  assert.deepEqual(shown('a\n\n    \nb'), ['1-1 a', '2-2 ', '3-3 ␣×4', '4-4 b']);
});

test('tabs, odd spaces and other letters are told apart from plain text', () => {
  assert.deepEqual(commandRows('a\tb  c е')[0].parts, [
    { text: 'a', kind: '' }, { text: '⇥', kind: 'odd' }, { text: 'b', kind: '' },
    { text: '<U+00A0><U+00A0>', kind: 'odd' }, { text: 'c ', kind: '' }, { text: 'е', kind: 'odd' },
  ]);
});
