import assert from 'node:assert/strict';
import test from 'node:test';
import { MAX_FILES, barSummary, bytes, clipItems, jobLabel, others } from './fmt.ts';

const MAX_FILE = 4 * 2 ** 30;
const f = (path: string, size: number, is_dir = false) => {
  const folder = path.split('/');
  return { name: folder.pop()!, size, folder, is_dir };
};

test('sizes use Polish decimals', () => {
  assert.equal(bytes(512), '512 B');
  assert.equal(bytes(812 * 1024 - 5), '812 kB');
  assert.equal(bytes(4.2 * 2 ** 20), '4,2 MB');
  assert.equal(bytes(3 * 2 ** 30), '3,0 GB');
});

test('summary names the first file, counts the others and totals', () => {
  assert.deepEqual(barSummary([f('a.txt', 1024)]), { first: 'a.txt', rest: '', total: '1 kB', tooBig: false, tooMany: false });
  assert.equal(barSummary([f('a', 1), f('b', 1), f('c', 1)]).rest, 'i 2 inne');
  assert.equal(barSummary([f('a', 1), f('b', 1)]).rest, 'i 1 inny');
  assert.equal(barSummary(Array.from({ length: 6 }, (_, i) => f(String(i), 1))).rest, 'i 5 innych');
});

test('a file or a total over the limit is too big to save', () => {
  assert.equal(barSummary([f('x', MAX_FILE + 1)]).tooBig, true);
  const big = f('y', MAX_FILE);
  assert.equal(barSummary([big, big, big, big, big]).tooBig, true);
  assert.equal(barSummary([big]).tooBig, false);
});

test('the limits are the user\'s', () => {
  const two = f('z', 2 * 2 ** 30 + 1);
  assert.equal(barSummary([two]).tooBig, false);
  assert.equal(barSummary([two], { fileGb: 2, totalGb: 16 }).tooBig, true);
  assert.equal(barSummary([two, two], { fileGb: 8, totalGb: 4 }).total, 'ponad 4 GB');
});

test('a copied folder counts as one, with everything in it', () => {
  const files = [f('plan', 0, true), f('plan/a.txt', 10), f('plan/2026', 0, true), f('plan/2026/b.txt', 20), f('luzem.txt', 5)];
  assert.deepEqual(clipItems(files), [
    { name: 'plan', size: 30, isDir: true, files: 2 },
    { name: 'luzem.txt', size: 5, isDir: false, files: 1 },
  ]);
  const sum = barSummary(files);
  assert.deepEqual([sum.first, sum.rest, sum.total], ['plan', 'i 1 inny', '35 B']);
  assert.equal(barSummary(Array.from({ length: MAX_FILES + 1 }, () => f('plan/x', 1))).tooMany, true);
});

test('a job is named by its first item and how many more', () => {
  assert.equal(jobLabel('a.txt', 1), 'a.txt');
  assert.equal(jobLabel('a.txt', 3), `a.txt ${others(2)}`);
});
