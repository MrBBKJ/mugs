// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { Snippet, TreeNode } from './api.ts';
import { MAX_HOSTS, paletteRows } from './palette.ts';

const host = (id: string, name: string, address: string): TreeNode =>
  ({ id, name, folder: false, address, protocol: 'ssh', children: [] }) as unknown as TreeNode;
const folder = (name: string, children: TreeNode[]): TreeNode =>
  ({ id: name, name, folder: true, address: null, protocol: null, children }) as unknown as TreeNode;
const snippet = (id: string, name: string, text: string): Snippet => ({ id, name, text, enter: true, approved: true, digest: '' });

const names = (rows: { name: string }[]) => rows.map((r) => r.name);

test('tabs, hosts (also by folder) and commands match every word, accents aside', () => {
  const r = paletteRows('lodz web',
    [{ key: 1, title: 'web-01', address: 'Łódź' }, { key: 2, title: 'db', address: '10.0.0.1' }],
    [folder('Łódź', [host('a', 'web-02', '10.0.0.2'), host('b', 'db-02', '10.0.0.3')])],
    [snippet('s', 'restart', 'systemctl restart web\nlodz'), snippet('x', 'df', 'df -h')]);
  assert.deepEqual([names(r.tabs), names(r.hosts), names(r.snippets)], [['web-01'], ['web-02'], ['restart']]);
  assert.equal(r.snippets[0].detail, 'systemctl restart web');
});

test('two tabs of one host are numbered', () => {
  const tab = (key: number) => ({ key, title: 'web', address: 'a' });
  const r = paletteRows('', [tab(1), tab(2), { key: 3, title: 'db', address: 'b' }], [], []);
  assert.deepEqual(names(r.tabs), ['web (1)', 'web (2)', 'db']);
});

test('an empty query lists everything, hosts cut at the limit', () => {
  const r = paletteRows('', [], Array.from({ length: MAX_HOSTS + 1 }, (_, i) => host(`h${i}`, `h${i}`, '')), []);
  assert.equal(r.hosts.length, MAX_HOSTS);
});
