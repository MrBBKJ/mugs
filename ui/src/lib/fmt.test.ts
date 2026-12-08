import assert from 'node:assert/strict';
import test from 'node:test';
import { barSummary, bytes } from './fmt.ts';

const MAX_FILE = 4 * 2 ** 30;

test('sizes use Polish decimals', () => {
  assert.equal(bytes(512), '512 B');
  assert.equal(bytes(812 * 1024 - 5), '812 kB');
  assert.equal(bytes(4.2 * 2 ** 20), '4,2 MB');
  assert.equal(bytes(3 * 2 ** 30), '3,0 GB');
});

test('summary names the first file, counts the others and totals', () => {
  const f = (name: string, size: number) => ({ name, size });
  assert.deepEqual(barSummary([f('a.txt', 1024)]), { first: 'a.txt', rest: '', total: '1 kB', tooBig: false });
  assert.equal(barSummary([f('a', 1), f('b', 1), f('c', 1)]).rest, 'i 2 inne');
  assert.equal(barSummary([f('a', 1), f('b', 1)]).rest, 'i 1 inny');
  assert.equal(barSummary(Array.from({ length: 6 }, (_, i) => f(String(i), 1))).rest, 'i 5 innych');
});

test('a file or a total over the limit is too big to save', () => {
  assert.equal(barSummary([{ name: 'x', size: MAX_FILE + 1 }]).tooBig, true);
  const big = { name: 'y', size: MAX_FILE };
  assert.equal(barSummary([big, big, big, big, big]).tooBig, true);
  assert.equal(barSummary([big]).tooBig, false);
});

test('the limits are the user\'s', () => {
  const two = { name: 'z', size: 2 * 2 ** 30 + 1 };
  assert.equal(barSummary([two]).tooBig, false);
  assert.equal(barSummary([two], { fileGb: 2, totalGb: 16 }).tooBig, true);
  assert.equal(barSummary([two, two], { fileGb: 8, totalGb: 4 }).total, 'ponad 4 GB');
});
