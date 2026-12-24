// Search in the host tree: which hosts and folders stay visible for a query.
import type { TreeNode } from './api';

/** Lower case without accents, so "lodz" finds "Łódź". */
export function fold(s: string): string {
  return s.normalize('NFD').replace(/\p{M}/gu, '').replace(/ł/g, 'l').replace(/Ł/g, 'l').toLowerCase();
}

/** The words of a query (at most 8; longer ones are cut, a search box is not a text). */
export function words(query: string): string[] {
  return fold(query).split(/\s+/).filter(Boolean).slice(0, 8).map((w) => w.slice(0, 64));
}

/**
 * The tree pruned to what matches: a host stays when every word is in its name, its address
 * or the name of a folder above it ("prod web" finds the web hosts in a folder "prod"). A folder
 * whose own path matches keeps everything inside. Order is kept. No words: the whole tree.
 * `machines`: a Proxmox host also stays for its machines that match, `only` naming them.
 */
export function filterTree(
  nodes: TreeNode[], query: string, machines: (id: string) => { vm: number; name: string }[] = () => [],
): (TreeNode & { only?: number[] })[] {
  const ws = words(query);
  if (!ws.length) return nodes;
  const walk = (list: TreeNode[], above: string): (TreeNode & { only?: number[] })[] =>
    list.flatMap((n) => {
      const own = fold(n.name) + ' ' + (n.address ? fold(n.address) : '');
      const text = above + ' ' + own;
      if (ws.every((w) => text.includes(w))) return [n];
      if (!n.folder) {
        const only = n.proxmox
          ? machines(n.id).filter((v) => ws.every((w) => `${text} ${fold(v.name || String(v.vm))}`.includes(w))).map((v) => v.vm)
          : [];
        return only.length ? [{ ...n, only }] : [];
      }
      const children = walk(n.children, above + ' ' + fold(n.name));
      return children.length ? [{ ...n, children }] : [];
    });
  return walk(nodes, '');
}

/** Hosts in a (filtered) tree, in order: Enter in the search box opens the first. */
export function hostsOf<T extends TreeNode>(nodes: T[]): T[] {
  return nodes.flatMap((n) => (n.folder ? hostsOf(n.children as T[]) : [n]));
}

/** Parts of `text` with the places where a query word occurs marked, for highlighting. */
export function highlight(text: string, query: string): { text: string; hit: boolean }[] {
  const ws = words(query);
  const folded = fold(text);
  // Folding can change the length (e.g. a letter with two accents); then no highlighting.
  if (!ws.length || folded.length !== text.length) return [{ text, hit: false }];
  const hit = new Array<boolean>(text.length).fill(false);
  for (const w of ws) {
    for (let i = folded.indexOf(w); i >= 0; i = folded.indexOf(w, i + 1)) hit.fill(true, i, i + w.length);
  }
  const parts: { text: string; hit: boolean }[] = [];
  for (let i = 0; i < text.length; i++) {
    const last = parts.at(-1);
    if (last && last.hit === hit[i]) last.text += text[i];
    else parts.push({ text: text[i], hit: hit[i] });
  }
  return parts;
}
