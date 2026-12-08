import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ancestors } from './treeNav.ts';
import { comboOf, usable } from './combo.ts';

const up: Record<string, string | null> = { host: 'b', b: 'a', a: null };

test('ancestors lists the folders above, nearest first', () => {
  assert.deepEqual(ancestors('host', (i) => up[i]), ['b', 'a']);
  assert.deepEqual(ancestors('a', (i) => up[i]), []);
  assert.deepEqual(ancestors('missing', (i) => up[i]), []);
});

test('ancestors stops on a loop', () => {
  assert.deepEqual(ancestors('x', (i) => ({ x: 'y', y: 'x' })[i]), ['y', 'x']);
});

test('Ctrl+N is a usable shortcut and comes from the key code', () => {
  assert.equal(usable('Ctrl+KeyN'), null);
  assert.equal(comboOf({ code: 'KeyN', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }, false), 'Ctrl+KeyN');
});
