// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { TreeNode } from './api.ts';
import { filterTree, fold, highlight, hostsOf } from './treeFilter.ts';

const host = (id: string, name: string, address: string): TreeNode =>
  ({ id, name, folder: false, address, protocol: 'ssh', children: [] });
const folder = (id: string, name: string, children: TreeNode[]): TreeNode =>
  ({ id, name, folder: true, address: null, protocol: null, children });

const tree = [
  folder('p', 'Produkcja', [host('w1', 'web-1', '10.0.0.1'), host('d1', 'baza', 'db.example.com')]),
  folder('t', 'Test', [folder('ł', 'Łódź', [host('w2', 'web-2', '10.1.0.2')])]),
  host('aix', 'AIX stary', 'aix01'),
];
const ids = (nodes: TreeNode[]) => hostsOf(nodes).map((n) => n.id);

test('fold drops accents and case, also ł', () => {
  assert.equal(fold('Łódź ŻÓŁW'), 'lodz zolw');
});

test('a host matches by name or address; folders on the way stay, order is kept', () => {
  assert.deepEqual(ids(filterTree(tree, 'web')), ['w1', 'w2']);
  assert.deepEqual(ids(filterTree(tree, 'example')), ['d1']);
  const pruned = filterTree(tree, '10.1');
  assert.deepEqual(pruned.map((n) => n.id), ['t']);
  assert.deepEqual(pruned[0].children[0].children.map((n) => n.id), ['w2']);
});

test('every word must match, folder names count, a matching folder keeps all inside', () => {
  assert.deepEqual(ids(filterTree(tree, 'produkcja web')), ['w1']);
  assert.deepEqual(ids(filterTree(tree, 'lodz')), ['w2']);
  assert.deepEqual(ids(filterTree(tree, 'PRODUKCJA')), ['w1', 'd1']);
  assert.deepEqual(filterTree(tree, 'nic-takiego'), []);
  assert.equal(filterTree(tree, '   '), tree);
});

test('highlight marks the words found, accents ignored', () => {
  assert.deepEqual(highlight('Łódź-1', 'lodz'), [{ text: 'Łódź', hit: true }, { text: '-1', hit: false }]);
  assert.deepEqual(highlight('web', ''), [{ text: 'web', hit: false }]);
});

test('a Proxmox host stays for its machines that match, naming them', () => {
  const pve = { id: 'p', name: 'pve', folder: false, address: '10.0.0.9', proxmox: true, children: [] } as unknown as TreeNode;
  const vms = () => [{ vm: 100, name: 'web' }, { vm: 101, name: 'db' }];
  assert.deepEqual(filterTree([pve], 'pve web', vms).map((n) => n.only), [[100]]);
  assert.equal(filterTree([pve], 'pve', vms)[0].only, undefined);
  assert.deepEqual(filterTree([pve], 'mail', vms), []);
});
