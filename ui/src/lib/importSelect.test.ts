import assert from 'node:assert/strict';
import test from 'node:test';
import { pickOnly, pickedIds, selectAll, state, toggleRow, treeRows } from './importSelect.ts';

// prod/ (web, db), standalone host
const rows = [{ depth: 0, folder: true }, { depth: 1, folder: false }, { depth: 1, folder: false }, { depth: 0, folder: false }];

test('everything is picked first, folders are not counted', () => {
  assert.deepEqual([...selectAll(rows)], [1, 2, 3]);
  assert.equal(state(rows, selectAll(rows)), true);
});

test('a host toggles itself, a folder toggles its hosts only', () => {
  let s = toggleRow(rows, selectAll(rows), 1);
  assert.deepEqual([...s].sort(), [2, 3]);
  assert.equal(state(rows, s, 0), null);
  s = toggleRow(rows, s, 0); // some picked: picks the rest
  assert.equal(state(rows, s, 0), true);
  s = toggleRow(rows, s, 0); // all picked: clears the folder, not the host beside it
  assert.deepEqual([...s], [3]);
  assert.equal(state(rows, new Set()), false);
});

test('export: an empty folder can be picked, partly picked folders are not listed', () => {
  const node = (id: string, folder = false, children: any[] = []) => ({ id, folder, children });
  const tree = treeRows([node('prod', true, [node('web'), node('empty', true)]), node('one')]);
  assert.equal(pickedIds(tree, selectAll(tree)), null);
  assert.deepEqual(pickedIds(tree, new Set([1])), ['web']);
  assert.deepEqual(pickedIds(tree, new Set([2])), ['empty']);
  assert.deepEqual(pickedIds(tree, new Set([1, 2])), ['prod', 'web', 'empty']);
  assert.deepEqual(pickedIds(tree, new Set()), []);
});

test('export of one folder takes all in it, nothing beside it', () => {
  const n = (id: string, folder = false, children: any[] = []) => ({ id, folder, children });
  const tree = treeRows([n('prod', true, [n('web'), n('sub', true, [n('db')]), n('empty', true)]), n('solo')]);
  const ids = (id: string) => [...pickOnly(tree, id)].map((i) => tree[i].node.id);
  assert.deepEqual(ids('prod'), ['web', 'db', 'empty']);
  assert.deepEqual(ids('sub'), ['db']);
  assert.deepEqual(ids('solo'), ['solo']);
  assert.deepEqual(ids('gone'), []);
});
