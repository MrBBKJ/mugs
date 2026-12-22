import { test } from 'node:test';
import assert from 'node:assert/strict';
import { inZone } from './rdpZone.ts';

test('only the middle of the top edge', () => {
  assert.ok(inZone(500, 0, 1000, 8));
  assert.ok(inZone(300, 7, 1000, 8));
  assert.ok(!inZone(299, 0, 1000, 8));
  assert.ok(!inZone(990, 0, 1000, 8));
  assert.ok(!inZone(500, 8, 1000, 8));
  // A narrow pane keeps a strip wide enough to hit.
  assert.ok(inZone(40, 0, 200, 8));
});
