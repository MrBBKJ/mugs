import assert from 'node:assert/strict';
import test from 'node:test';
import { conflictRows } from './conflictRows.ts';

test('a card marks its own extras, the differing and what it lacks', () => {
  assert.deepEqual(conflictRows(['db03'], ['test-old'], ['web01']), [
    { mark: 'nowy', name: 'db03' }, { mark: 'zmieniony', name: 'web01' }, { mark: 'usunięty', name: 'test-old' },
  ]);
  assert.deepEqual(conflictRows([], [], []), []);
});
