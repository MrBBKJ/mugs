<script lang="ts">
  import { cubicOut } from 'svelte/easing';
  import { ms } from './motion';
  import TreeItem from './TreeItem.svelte';
  import Icon from './Icon.svelte';
  import SessionState from './SessionState.svelte';
  import { PROTOCOLS, type TreeNode } from './api';
  import type { DropPlace, TreeState } from './treeState.svelte';
  import { highlight } from './treeFilter';
  import { TAB_COLORS } from './vt';
  import { t } from './i18n';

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
  /** A folder opens like a drawer, in step with its arrow (same time, same curve as the
   * twisty's turn): the rows slide down out from under the folder's row while the rows below
   * make room; closing slides them back up, and a click half-way turns it round. At once while
   * searching (the pruned tree opens every folder) and with less motion asked for. */
  function fold(el: HTMLElement) {
    const h = el.offsetHeight;
    return {
      duration: tree.filter ? 0 : ms(el), easing: cubicOut,
      css: (t: number) => `overflow: hidden; height: ${t * h}px;`,
      // Svelte's keyframes drop custom properties: the rows' offset is set frame by frame, and
      // taken away at rest (no transform left on the rows).
      tick: (t: number) => {
        if (t >= 1) {
          el.style.removeProperty('--slide');
          el.style.removeProperty('--fade');
        } else {
          el.style.setProperty('--slide', `${(t - 1) * h}px`);
          el.style.setProperty('--fade', `${Math.min(1, t * 1.5)}`);
        }
      },
    };
  }
  const mark = $derived(tree.drop?.row === node.id ? tree.drop.at : null);
  const color = $derived(node.tabColor ? TAB_COLORS[node.tabColor] : null);
  const live = $derived(tree.live[node.id]);
  /** Host status (`null`: folders, or the checks are off). */
  const reach = $derived(node.folder || !tree.reach ? null : node.id in tree.reach ? (tree.reach[node.id] ? 'up' : 'down') : 'unknown');
  const reachText = $derived(reach ? t(`main.tree.reach.${reach}`) : '');
  /** Said in words too (not only by colour): the name, protocol, address, colour, session. */
  const about = $derived(node.folder ? [node.name, color && t('main.colorOf', { color: color.label.toLowerCase() })].filter(Boolean).join(', ')
    : [`${node.name} (${PROTOCOLS[node.protocol!].label}, ${node.address})`, color && t('main.colorOf', { color: color.label.toLowerCase() }), node.protocol === 'telnet' && t('main.tree.unencrypted'), node.legacySsh && t('main.tree.weaker'), node.hasNotes && t('main.tree.notes'), reachText,
      live === 'open' ? t('main.tree.open') : live === 'connecting' ? t('main.about.connecting') : live === 'waiting' ? t('main.state.waiting') : ''].filter(Boolean).join(', '));

  /** Upper half: before this row; lower half: after it; the middle of a folder: into it. */
  function place(e: DragEvent): DropPlace {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const f = (e.clientY - r.top) / r.height;
    if (node.folder && f > 0.25 && f < 0.75) return { parent: node.id, before: null, row: node.id, at: 'into' };
    // Below an open folder with something in it the line is above its first child: that is where it goes.
    if (node.folder && expanded && !tree.filter && node.children.length && f >= 0.75) return { parent: node.id, before: node.children[0].id, row: node.id, at: 'after' };
    if (f < 0.5) return { parent, before: node.id, row: node.id, at: 'before' };
    return { parent, before: next, row: node.id, at: 'after' };
  }
  /** A folder cannot go into itself or into anything inside it. */
  const nowhere = (p: DropPlace, dragging: string) => !!p.parent && (p.parent === dragging || tree.inside(p.parent, dragging));
  function dragOver(e: DragEvent) {
    if (!tree.dragging) return;
    // Not on the tree below either (that would mean: to the end of the top level).
    e.stopPropagation();
    const p = place(e);
    if (tree.dragging === node.id || nowhere(p, tree.dragging)) {
      // Without preventDefault: the browser shows "cannot drop here".
      tree.drop = null;
      return;
    }
    e.preventDefault();
    tree.drop = p;
  }
  function drop(e: DragEvent) {
    if (!tree.dragging) return;
    e.preventDefault();
    e.stopPropagation();
    const p = place(e);
    if (nowhere(p, tree.dragging)) {
      tree.dragging = tree.drop = null;
      return;
    }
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
  <div class={['row', { 'line-before': mark === 'before', 'line-after': mark === 'after' }]} style:padding-left="{4 + depth * 14}px">
    {#if node.folder}
      <button class={['twisty', { open: expanded }]} aria-label={t(expanded ? 'main.tree.collapse' : 'main.tree.expand')}
        aria-expanded={expanded} disabled={!!tree.filter} onclick={() => tree.toggle(node.id)}>
        <Icon name="chevron" size={14} />
      </button>
    {:else}
      <span class="twisty"></span>
    {/if}
    <button
      class={['label', { selected: tree.selected === node.id, drop: mark === 'into', colored: !!color }]}
      data-node={node.id}
      draggable={!tree.filter}
      title={about} aria-label={about} style:--host-color={color?.css ?? null}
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
      {#if node.protocol === 'telnet'}<span class="warn-mark" role="img" title={t('main.telnetPlain')} aria-label={t('main.telnetPlain')}><Icon name="lockOpen" size={13} /></span>{/if}
      {#if node.legacySsh}<span class="warn-mark" role="img" title={t('main.tree.legacy')} aria-label={t('main.tree.legacy')}><Icon name="alert" size={13} /></span>{/if}
      {#if node.hasNotes}<span class="notes-mark" aria-hidden="true"><Icon name="notes" size={13} /></span>{/if}
      {#if reach}<span class={['reach', reach]} title={reachText} aria-hidden="true">{#if reach === 'up'}<Icon name="check" size={13} />{/if}</span>{/if}
      {#if live}<span class="meta"><SessionState status={live} word /></span>
      {:else if !node.folder}<span class="meta">{PROTOCOLS[node.protocol!].label}</span>{/if}
    </button>
  </div>
  {#if node.folder && expanded}
    <ul transition:fold>
      {#each node.children as child, i (child.id)}
        <TreeItem node={child} depth={depth + 1} parent={node.id} next={node.children[i + 1]?.id ?? null} {tree} />
      {/each}
    </ul>
  {/if}
</li>

<style>
  li { list-style: none; }
  ul { margin: 0; padding: 0; }
  /* While a folder opens or closes its rows move with the drawer's edge (see fold); at rest
     --slide is unset, which leaves no translate at all. */
  ul { --slide: initial; --fade: initial; } /* a folder inside one that moves does not move twice */
  ul > :global(li) { translate: 0 var(--slide); opacity: var(--fade, 1); }
  .row { display: flex; align-items: center; gap: 2px; padding-right: var(--space-1); }
  .twisty {
    flex: none; width: 24px; height: 24px; display: grid; place-items: center;
    padding: 0; border: 0; background: none; color: var(--fg-muted); border-radius: var(--radius-sm);
  }
  button.twisty:hover { background: var(--muted); }
  .twisty :global(svg) { transition: transform var(--dur-pop) var(--ease-move); }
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
  .warn-mark { display: grid; flex: none; color: var(--warn); }
  .notes-mark { display: grid; flex: none; color: var(--fg-muted); }
  /* A shape for each state, not a colour alone: a tick, a cross, a hollow ring (a dot is a session). */
  .reach { flex: none; width: 8px; height: 8px; box-sizing: border-box; border-radius: 50%; }
  .reach.up { display: grid; place-items: center; }
  .reach.up :global(svg) { color: var(--accent); }
  .reach.down {
    border-radius: 0; background: var(--danger);
    clip-path: polygon(20% 0, 50% 30%, 80% 0, 100% 20%, 70% 50%, 100% 80%, 80% 100%, 50% 70%, 20% 100%, 0 80%, 30% 50%, 0 20%);
  }
  .reach.unknown { border: 1.5px solid var(--fg-muted); }
  .meta { flex: none; font-size: var(--text-sm); color: var(--fg-muted); font-variant-numeric: tabular-nums; }
  /* On the selection background the muted grey is too faint (below 4.5:1 in dark themes). */
  .label.selected .meta { color: var(--fg); }
  @media (prefers-reduced-motion: reduce) { .twisty :global(svg) { transition: none; } }
</style>
