// What Ctrl K finds: open tabs, hosts of the tree and saved commands.
import type { Snippet, TreeNode } from './api.ts';
import { filterTree, fold, hostsOf, words } from './treeFilter.ts';

export type PaletteRow = { id: string; name: string; detail: string } & (
  | { kind: 'tab'; key: number }
  | { kind: 'host'; host: string; protocol: string }
  | { kind: 'snippet'; snippet: Snippet }
);

// shortcut: only the first hosts are listed (an empty query is the whole tree); virtualise if that is too few.
export const MAX_HOSTS = 50;

/** `snippets`: only those that can be sent right now. */
export function paletteRows(
  query: string, tabs: { key: number; title: string; address: string }[], nodes: TreeNode[], snippets: Snippet[],
): { tabs: PaletteRow[]; hosts: PaletteRow[]; snippets: PaletteRow[] } {
  const ws = words(query);
  const has = (text: string) => ws.every((w) => fold(text).includes(w));
  // Two sessions of one host look the same: they are numbered, in the order of the tabs.
  const same = (x: (typeof tabs)[number]) => tabs.filter((y) => y.title === x.title && y.address === x.address);
  const named = (x: (typeof tabs)[number]) => (same(x).length > 1 ? `${x.title} (${same(x).indexOf(x) + 1})` : x.title);
  return {
    tabs: tabs.filter((x) => has(`${x.title} ${x.address}`))
      .map((x) => ({ kind: 'tab', id: `pal-t${x.key}`, key: x.key, name: named(x), detail: x.address })),
    hosts: hostsOf(filterTree(nodes, query)).slice(0, MAX_HOSTS)
      .map((n) => ({ kind: 'host', id: `pal-h${n.id}`, host: n.id, protocol: n.protocol ?? 'ssh', name: n.name, detail: n.address ?? '' })),
    snippets: snippets.filter((s) => has(`${s.name} ${s.text}`))
      .map((s) => ({ kind: 'snippet', id: `pal-s${s.id}`, snippet: s, name: s.name, detail: s.text.split('\n')[0] })),
  };
}
