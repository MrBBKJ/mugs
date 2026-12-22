import { test } from 'node:test';
import assert from 'node:assert/strict';
import { reading } from './addons.ts';
import { bytes } from './fmt.ts';

test('a meter in words, its bar within 0–100', () => {
  assert.deepEqual(reading(37, 100, '%'), { text: '37%', percent: 37 });
  assert.deepEqual(reading(1024, 2048, 'B'), { text: `${bytes(1024)} / ${bytes(2048)} (50%)`, percent: 50 });
  assert.equal(reading(5, 0, '%').percent, 0);
  assert.equal(reading(150, 100, '%').percent, 100);
});
