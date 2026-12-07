<script lang="ts">
  import TreeItem from './TreeItem.svelte';
  import Icon from './Icon.svelte';
  import SessionState from './SessionState.svelte';
  import { PROTOCOLS, type TreeNode } from './api';
  import type { DropPlace, TreeState } from './treeState.svelte';
  import { highlight } from './treeFilter';
  import { TAB_COLORS } from './vt';

  let { node, depth, parent, next, tree }: {
    node: TreeNode;
    depth: number;
    parent: string | null;
    /** The sibling after this node (`null`: it is the last). */
    next: string | null;
    tree: TreeState;
  } = $props();
  // While searching, every folder left in the pruned tree is open.
  const expanded = $derived(!!tree.filter || tree.expanded.has(node.id));
  const mark = $derived(tree.drop?.row === node.id ? tree.drop.at : null);
  const color = $derived(node.tabColor ? TAB_COLORS[node.tabColor] : null);
  const live = $derived(tree.live[node.id]);
  /** Hosts in a folder, subfolders included (shown after its name). */
  const count = (n: TreeNode): number => n.children.reduce((k, c) => k + (c.folder ? count(c) : 1), 0);
  const hosts = $derived(node.folder ? count(node) : 0);
  /** Said in words too (not only by colour): the name, protocol, address, colour, session. */
  const about = $derived(node.folder ? node.name
    : [`${node.name} (${PROTOCOLS[node.protocol!].label}, ${node.address})`, color && `kolor: ${color.label.toLowerCase()}`, node.protocol === 'telnet' && 'bez szyfrowania', node.legacySsh && 'słabsze szyfrowanie', node.hasNotes && 'ma notatki',
      live === 'open' ? 'sesja otwarta' : live === 'connecting' ? 'łączy się' : live === 'waiting' ? 'czeka na Ciebie' : ''].filter(Boolean).join(', '));

  /** Upper half: before this row; lower half: after it; the middle of a folder: into it. */
  function place(e: DragEvent): DropPlace {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const f = (e.clientY - r.top) / r.height;
    if (node.folder && f > 0.25 && f < 0.75) return { parent: node.id, before: null, row: node.id, at: 'into' };
    if (f < 0.5) return { parent, before: node.id, row: node.id, at: 'before' };
    return { parent, before: next, row: node.id, at: 'after' };
  }
  function dragOver(e: DragEvent) {
    if (!tree.dragging) return;
    // Not on the tree below either (that would mean: to the end of the top level).
    e.stopPropagation();
    if (tree.dragging === node.id) {
      tree.drop = null;
      return;
    }
    e.preventDefault();
    tree.drop = place(e);
  }
  function drop(e: DragEvent) {
    if (!tree.dragging) return;
    e.preventDefault();
    e.stopPropagation();
    const p = place(e);
    // On itself, or just after the row above it: it is already there.
    if (tree.dragging !== node.id && p.before !== tree.dragging) tree.move(tree.dragging, p.parent, p.before);
    if (p.parent) tree.expanded.add(p.parent);
    tree.dragging = tree.drop = null;
  }
  function menu(e: MouseEvent | KeyboardEvent) {
    e.preventDefault();
    tree.selected = node.id;
    tree.menu(e, node);
  }
</script>

<li>
  <div class="row" style:padding-left="{4 + depth * 14}px" class:line-before={mark === 'before'} class:line-after={mark === 'after'}>
    {#if node.folder}
      <button class="twisty" class:open={expanded} aria-label={expanded ? 'Zwiń' : 'Rozwiń'}
        aria-expanded={expanded} disabled={!!tree.filter} onclick={() => tree.toggle(node.id)}>
        <Icon name="chevron" size={14} />
      </button>
    {:else}
      <span class="twisty"></span>
    {/if}
    <button
      class="label"
      class:selected={tree.selected === node.id}
      data-node={node.id}
      class:drop={mark === 'into'}
      draggable={!tree.filter}
      title={about} aria-label={about} style:--host-color={color?.css ?? null} class:colored={!!color}
      onclick={() => (tree.selected = node.id)}
      ondblclick={() => tree.open(node.id)}
      onkeydown={(e) => {
        if (e.key === 'Enter') tree.open(node.id);
        if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) menu(e);
      }}
      oncontextmenu={menu}
      ondragstart={(e) => { tree.dragging = node.id; e.dataTransfer?.setData('text/plain', node.id); }}
      ondragend={() => (tree.dragging = tree.drop = null)}
      ondragover={dragOver}
      ondrop={drop}
    >
      <Icon name={node.folder ? 'folder' : node.protocol === 'rdp' ? 'monitor' : 'terminal'} />
      <span class="name">{#each highlight(node.name, tree.filter) as part, i (i)}{#if part.hit}<mark>{part.text}</mark>{:else}{part.text}{/if}{/each}</span>
      {#if node.tabColor === 'red'}<span class="danger-mark" role="img" title="Host oznaczony na czerwono" aria-label="Host oznaczony na czerwono"><Icon name="alert" size={13} /></span>{/if}
      {#if node.protocol === 'telnet'}<span class="warn-mark" role="img" title="Telnet: bez szyfrowania" aria-label="Telnet: bez szyfrowania"><Icon name="lockOpen" size={13} /></span>{/if}
      {#if node.legacySsh}<span class="warn-mark" role="img" title="Słabsze szyfrowanie (stare algorytmy SSH)" aria-label="Słabsze szyfrowanie (stare algorytmy SSH)"><Icon name="alert" size={13} /></span>{/if}
      {#if node.hasNotes}<span class="notes-mark" aria-hidden="true"><Icon name="notes" size={13} /></span>{/if}
      {#if live}<span class="meta"><SessionState status={live} word /></span>
      {:else if !node.folder}<span class="meta">{PROTOCOLS[node.protocol!].label}</span>
      {:else if hosts}<span class="meta" aria-hidden="true">{hosts}</span>{/if}
    </button>
  </div>
  {#if node.folder && expanded}
    <ul>
      {#each node.children as child, i (child.id)}
        <TreeItem node={child} depth={depth + 1} parent={node.id} next={node.children[i + 1]?.id ?? null} {tree} />
      {/each}
    </ul>
  {/if}
</li>

<style>
  li { list-style: none; }
  ul { margin: 0; padding: 0; }
  .row { display: flex; align-items: center; gap: 2px; padding-right: var(--space-1); }
  .twisty {
    flex: none; width: 24px; height: 24px; display: grid; place-items: center;
    padding: 0; border: 0; background: none; color: var(--fg-muted); border-radius: var(--radius-sm);
  }
  button.twisty:hover { background: var(--muted); }
  .twisty :global(svg) { transition: transform var(--dur-fast) var(--ease); }
  .twisty.open :global(svg) { transform: rotate(90deg); }
  .label {
    flex: 1; min-width: 0; display: flex; align-items: center; gap: var(--space-2);
    height: 32px; padding: 0 var(--space-2); border: 1px solid transparent; border-radius: var(--radius);
    background: none; color: var(--fg); font: inherit; font-weight: 500; text-align: left; cursor: default; container-type: inline-size;
    transition: background-color var(--dur-fast) var(--ease), border-color var(--dur-fast) var(--ease);
  }
  .label:hover { background: color-mix(in srgb, var(--muted) 55%, transparent); }
  /* The selection is a surface step with a hairline, not an accent fill; keyboard focus keeps the ring. */
  .label.selected { background: var(--muted); border-color: var(--line); }
  .label.drop { border-color: var(--accent); background: var(--selection); }
  .row.line-before { box-shadow: inset 0 2px 0 var(--accent); }
  .row.line-after { box-shadow: inset 0 -2px 0 var(--accent); }
  .label :global(svg) { flex: none; color: var(--fg-muted); }
  .name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name mark { background: none; color: inherit; font-weight: 500; text-decoration: underline; text-decoration-color: var(--accent); text-underline-offset: 2px; }
  /* The host's colour as a stripe on the left, like on its tab and around its session. */
  .label.colored { box-shadow: inset 3px 0 0 var(--host-color); }
  .danger-mark { display: grid; flex: none; color: var(--danger); }
  .warn-mark { display: grid; flex: none; color: var(--warn); }
  .notes-mark { display: grid; flex: none; color: var(--fg-muted); }
  .meta { flex: none; font-size: var(--text-sm); color: var(--fg-muted); font-variant-numeric: tabular-nums; }
  /* On the selection background the muted grey is too faint (below 4.5:1 in dark themes). */
  .label.selected .meta { color: var(--fg); }
  @media (prefers-reduced-motion: reduce) { .twisty :global(svg) { transition: none; } }
</style>
