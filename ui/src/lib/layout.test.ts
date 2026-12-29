// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { balance, geometry, grid, insetOf, leaves, MAX_PANES, removeLeaf, setRatio, splitLeaf, step, swap, type Layout, reachesMany } from './layout.ts';

const rectOf = (l: Layout, key: number) => geometry(l).panes.find((p) => p.key === key)!.rect;

test('grid: 4 tabs give 2 × 2, 16 give 4 × 4, 3 give two above one, at most 16', () => {
  const g4 = grid([1, 2, 3, 4])!;
  assert.deepEqual(leaves(g4), [1, 2, 3, 4]);
  assert.deepEqual(rectOf(g4, 1), [0, 0, 0.5, 0.5]);
  assert.deepEqual(rectOf(g4, 4), [0.5, 0.5, 1, 1]);

  const keys = Array.from({ length: 20 }, (_, i) => i + 1);
  const g16 = grid(keys)!;
  assert.equal(leaves(g16).length, MAX_PANES);
  for (const { rect: [l, t, r, b] } of geometry(g16).panes) {
    assert.ok(Math.abs(r - l - 0.25) < 1e-9 && Math.abs(b - t - 0.25) < 1e-9, 'every pane a quarter by a quarter');
  }

  const g3 = grid([1, 2, 3])!;
  assert.deepEqual(rectOf(g3, 3), [0, 0.5, 1, 1]);
  assert.equal(grid([1]), null);
});

test('splitting a pane again, removing and swapping', () => {
  let l: Layout = splitLeaf({ tab: 1 }, 1, 2, 'right');
  l = splitLeaf(l, 2, 3, 'bottom');
  assert.deepEqual(leaves(l), [1, 2, 3]);
  assert.deepEqual(rectOf(l, 3), [0.5, 0.5, 1, 1]);
  l = splitLeaf(l, 1, 4, 'top');
  assert.deepEqual(rectOf(l, 4), [0, 0, 0.5, 0.5]);

  l = swap(l, 4, 3);
  assert.deepEqual(rectOf(l, 3), [0, 0, 0.5, 0.5]);

  const without = removeLeaf(l, 2)!;
  assert.deepEqual(rectOf(without, 4), [0.5, 0, 1, 1], 'the neighbour takes the space');
  assert.equal(removeLeaf({ tab: 1 }, 1), null);
});

test('dividers: one per split, ratio set by path and kept within limits', () => {
  const l = grid([1, 2, 3, 4])!;
  const d = geometry(l).dividers;
  assert.equal(d.length, 3);
  assert.deepEqual(d.map((x) => x.path), ['', 'a', 'b']);
  const moved = setRatio(l, 'a', 0.75);
  assert.deepEqual(rectOf(moved, 1), [0, 0, 0.75, 0.5]);
  assert.deepEqual(rectOf(moved, 3), [0, 0.5, 0.5, 1], 'the other row keeps its divider');
  assert.deepEqual(rectOf(setRatio(l, '', 2), 3), [0, 0.9, 0.5, 1]);
});

test('inset leaves a gap only at inner edges', () => {
  assert.equal(insetOf([0, 0, 1, 1]), 'calc(0% + 0px) calc(0% + 0px) calc(0% + 0px) calc(0% + 0px)');
  assert.equal(insetOf([0.5, 0, 1, 0.5]), 'calc(0% + 0px) calc(0% + 0px) calc(50% + 0.5px) calc(50% + 0.5px)');
});

test('balance: four drops on the right edge give four equal columns, 2 × 2 by drops is even', () => {
  let l: Layout = { tab: 1 };
  for (const k of [2, 3, 4]) l = balance(splitLeaf(l, k - 1, k, 'right'))!;
  assert.deepEqual(leaves(l), [1, 2, 3, 4]);
  for (const k of [1, 2, 3, 4]) {
    const [x0, , x1] = rectOf(l, k);
    assert.ok(Math.abs(x1 - x0 - 0.25) < 1e-9, `column ${k} is a quarter`);
  }
  // 4 × 4 from 16 drops: each column split three times downwards.
  for (const col of [1, 2, 3, 4]) {
    let last = col;
    for (const row of [1, 2, 3]) {
      const k = col * 10 + row;
      l = balance(splitLeaf(l, last, k, 'bottom'))!;
      last = k;
    }
  }
  assert.equal(leaves(l).length, 16);
  for (const { rect: [x0, y0, x1, y1] } of geometry(l).panes) {
    assert.ok(Math.abs(x1 - x0 - 0.25) < 1e-9 && Math.abs(y1 - y0 - 0.25) < 1e-9);
  }
  assert.equal(balance(null), null);
});

test('step: next and previous pane, round; none with one pane or an unknown active', () => {
  assert.equal(step([3, 5, 7], 5, 1), 7);
  assert.equal(step([3, 5, 7], 7, 1), 3);
  assert.equal(step([3, 5, 7], 3, -1), 7);
  assert.equal(step([3], 3, 1), null);
  assert.equal(step([3, 5], null, 1), null);
});

test('shared typing reaches others only from a chosen pane among two or more', () => {
  assert.equal(reachesMany([1, 2], 1), true);
  assert.equal(reachesMany([1], 1), false); // the only one chosen
  assert.equal(reachesMany([2, 3], 1), false); // left out, or a remote desktop
});
