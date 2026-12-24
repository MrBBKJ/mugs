import assert from 'node:assert/strict';
import test from 'node:test';
import { allPicked, hiddenValue, oneSide } from './conflictPicks.ts';

const host = (id: string) => ({ id, ours: 'a', theirs: 'a', changes: [] });

test('nothing is kept until every host and the rest is picked', () => {
  const view = { hosts: [host('1'), host('2')], rest: ['x'] };
  assert.equal(allPicked(view, { 1: 'ours' }, 'ours'), false);
  assert.equal(allPicked(view, { 1: 'ours', 2: 'theirs' }, null), false);
  assert.equal(allPicked(view, { 1: 'ours', 2: 'theirs' }, 'ours'), true);
  assert.equal(allPicked({ hosts: [host('1')], rest: [] }, { 1: 'ours' }, null), true);
});

test('passwords are never shown as values', () => {
  const change = (field: string, from: unknown, to: unknown) => ({ section: 'terminal' as const, field, from, to });
  assert.equal(hiddenValue(change('password', true, true)), 'differs');
  assert.equal(hiddenValue(change('password', null, true)), 'set');
  assert.equal(hiddenValue(change('notes', null, null)), 'differs');
  assert.equal(hiddenValue(change('address', 'a', 'b')), null);
});

test('what only one side has is shown as its values', () => {
  assert.equal(oneSide({ ours: null, theirs: 'a' }), 'to');
  assert.equal(oneSide({ ours: 'a', theirs: null }), 'from');
  assert.equal(oneSide({ ours: 'a', theirs: 'b' }), null);
});
