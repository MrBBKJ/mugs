import { test } from 'node:test';
import assert from 'node:assert/strict';
import { shownRows } from './rows.ts';

const range = (a: number, b: number) => Array.from({ length: b - a }, (_, i) => a + i);

test('a short list is drawn whole', () => {
  assert.deepEqual(shownRows(0, 0, 300, 30, null), []);
  assert.deepEqual(shownRows(200, 5000, 300, 30, 7), range(0, 200));
});

test('a long list: the view with spare rows, the first and the last', () => {
  assert.deepEqual(shownRows(10000, 0, 300, 30, null), [...range(0, 25), 9999]);
  assert.deepEqual(shownRows(10000, 150000, 300, 30, null), [0, ...range(4985, 5025), 9999]);
  assert.deepEqual(shownRows(10000, 299700, 300, 30, null), [0, ...range(9975, 10000)]);
});

test('a scroll position from a longer list still shows rows', () => {
  assert.deepEqual(shownRows(300, 150000, 300, 30, null), [0, ...range(275, 300)]);
});

test('the focused row and its neighbours stay', () => {
  assert.deepEqual(shownRows(10000, 150000, 300, 30, 40), [0, 39, 40, 41, ...range(4985, 5025), 9999]);
  assert.deepEqual(shownRows(10000, 0, 300, 30, 20000), [...range(0, 25), 9999]);
});

test('before a row is measured', () => {
  assert.deepEqual(shownRows(10000, 0, 0, 0, null), [...range(0, 15), 9999]);
});
