<script lang="ts">
  import { cubicOut } from 'svelte/easing';
  import { ms } from './motion';
  import TreeItem from './TreeItem.svelte';
  import Icon from './Icon.svelte';
  import SessionState from './SessionState.svelte';
  import { isDesktop, PROTOCOLS, type ProxmoxVm, type TreeNode } from './api';
  import { consoleHost } from './proxmox';
  import type { DropPlace, TreeState } from './treeState.svelte';
  import { highlight } from './treeFilter';
  import { TAB_COLORS } from './vt';
  import { t } from './i18n';

  let { node, depth, parent, next, tree, rail = null }: {
    node: TreeNode & { only?: number[] };
    depth: number;
    parent: string | null;
    /** The sibling after this node (`null`: it is the last). */
    next: string | null;
    tree: TreeState;
    /** The colour of the nearest coloured folder above: its rail already runs past this row. */
    rail?: TreeNode['tabColor'];
  } = $props();
  // While searching, every folder left in the pruned tree is open.
  const expanded = $derived(!!tree.filter || (node.folder ? tree.expanded.has(node.id) : !tree.shut.has(node.id)));
  const pve = $derived(node.proxmox ? tree.machines[node.id] : undefined);
  const vms = $derived(pve && 'vms' in pve ? pve.vms.filter((v) => !node.only || node.only.includes(v.vm)) : []);
  /** The one row under a Proxmox host that lists no machine. */
  const note = $derived(!pve ? t('main.proxmox.loading')
    : 'note' in pve ? (pve.note === 'failed' ? pve.message : t(`main.proxmox.note.${pve.note}`))
    : pve.vms.length ? '' : t('main.proxmox.empty'));
  const kindName = (v: ProxmoxVm) => (v.type === 'lxc' ? 'LXC' : 'QEMU');
  const liveVm = (v: ProxmoxVm) => tree.live[consoleHost({ host: node.id, vm: v.vm, type: v.type, name: v.name })];
  const liveWords = (s: TreeState['live'][string] | undefined) =>
    s === 'open' ? t('main.tree.open') : s === 'connecting' ? t('main.about.connecting') : s === 'waiting' ? t('main.state.waiting') : '';
  const vmAbout = (v: ProxmoxVm) => [`${v.name || v.vm} (${kindName(v)} ${v.vm})`, t(`main.proxmox.status.${v.status}`), liveWords(liveVm(v))].filter(Boolean).join(', ');
  /** Nothing is dropped among the machines (without this it would go to the end of the tree). */
  function noDrop(e: DragEvent) {
    if (!tree.dragging) return;
    e.stopPropagation();
    tree.drop = null;
  }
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
    : [`${node.name} (${PROTOCOLS[node.protocol!].label}, ${node.address})`, color && t('main.colorOf', { color: color.label.toLowerCase() }), (node.protocol === 'telnet' || node.protocol === 'vnc') && t('main.tree.unencrypted'), node.legacySsh && t('main.tree.weaker'), node.hasNotes && t('main.tree.notes'), reachText,
      liveWords(live)].filter(Boolean).join(', '));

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
    tree.unhint();
    tree.selected = node.id;
    tree.menu(e, node);
  }
</script>

{#snippet session(s: TreeState['live'][string])}
  <!-- The words are in the row's tooltip and label. -->
  {#if s === 'open'}<span class="mug"><Icon name="logo" size={14} /></span>
  {:else}<SessionState status={s} />{/if}
{/snippet}

<li class={{ rail: color && node.tabColor !== rail }} style:--rail={color?.css ?? null}>
  <div class={['row', { 'line-before': mark === 'before', 'line-after': mark === 'after' }]} style:padding-left="{8 + depth * 14}px">
    {#if node.folder || node.proxmox}
      <button class={['twisty', { open: expanded }]} aria-label={t(expanded ? 'main.tree.collapse' : 'main.tree.expand')}
        aria-expanded={expanded} disabled={!!tree.filter} onclick={() => (node.folder ? tree.toggle(node.id) : tree.showMachines(node.id, !expanded))}>
        <Icon name="chevron" size={14} />
      </button>
    {:else}
      <span class="twisty"></span>
    {/if}
    <button
      class={['label', { folder: node.folder, off: reach === 'down', selected: tree.selected === node.id, drop: mark === 'into' }]}
      data-node={node.id}
      draggable={!tree.filter}
      title={node.folder ? about : undefined} aria-label={about} aria-describedby={tree.hint?.id === node.id ? 'host-card' : undefined}
      onpointerenter={(e) => { if (!node.folder && !tree.dragging && e.pointerType !== 'touch') tree.hintSoon(node.id, e.currentTarget); }}
      onpointerleave={() => tree.unhint()}
      onpointerdown={() => tree.unhint()}
      onfocus={(e) => { if (!node.folder && e.currentTarget.matches(':focus-visible')) tree.hintSoon(node.id, e.currentTarget); }}
      onblur={() => tree.unhint()}
      onclick={() => (tree.selected = node.id)}
      ondblclick={() => tree.open(node.id)}
      onkeydown={(e) => {
        if (e.key === 'Enter') tree.open(node.id);
        if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) menu(e);
      }}
      oncontextmenu={menu}
      ondragstart={(e) => { tree.unhint(); tree.dragging = node.id; e.dataTransfer?.setData('text/plain', node.id); }}
      ondragend={() => (tree.dragging = tree.drop = null)}
      ondragover={dragOver}
      ondrop={drop}
    >
      {#if !node.folder}<span class={['kind', { up: reach === 'up' }]}><Icon name={isDesktop(node.protocol) ? 'monitor' : 'terminal'} size={14} /></span>{/if}
      <span class="name">{#each highlight(node.name, tree.filter) as part, i (i)}{#if part.hit}<mark>{part.text}</mark>{:else}{part.text}{/if}{/each}</span>
      {#if node.protocol === 'telnet' || node.protocol === 'vnc'}{const plain = $derived(t(node.protocol === 'vnc' ? 'main.vncPlain' : 'main.telnetPlain'))}<span class="warn-mark" role="img" title={plain} aria-label={plain}><Icon name="lockOpen" size={13} /></span>{/if}
      {#if node.legacySsh}<span class="warn-mark" role="img" title={t('main.tree.legacy')} aria-label={t('main.tree.legacy')}><Icon name="alert" size={13} /></span>{/if}
      {#if node.hasNotes}<span class="notes-mark" aria-hidden="true"><Icon name="notes" size={13} /></span>{/if}
      {#if live}{@render session(live)}{/if}
      {#if !node.folder}<span class="meta">{node.address}</span>{/if}
    </button>
  </div>
  {#if node.folder && expanded}
    <ul transition:fold>
      {#each node.children as child, i (child.id)}
        <TreeItem node={child} depth={depth + 1} parent={node.id} next={node.children[i + 1]?.id ?? null} {tree} rail={node.tabColor ?? rail} />
      {/each}
    </ul>
  {:else if node.proxmox && expanded}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <ul transition:fold ondragover={noDrop} ondrop={noDrop}>
      {#each vms as v (v.vm)}
        <li>
          <div class="row" style:padding-left="{8 + (depth + 1) * 14}px">
            <span class="twisty"></span>
            <!-- Focus takes the hosts' selection away: Delete or F2 here must not reach a host. -->
            <button class={['label', 'machine', { off: v.status === 'stopped' }]} data-vm={`pve:${node.id}:${v.vm}`} title={vmAbout(v)} aria-label={vmAbout(v)}
              onfocus={() => (tree.selected = null)}
              onclick={(e) => e.currentTarget.focus()}
              ondblclick={() => tree.pve.open(node.id, v)}
              onkeydown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  tree.pve.open(node.id, v);
                }
                if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
                  e.preventDefault();
                  tree.pve.menu(e, node.id, v);
                }
              }}
              oncontextmenu={(e) => { e.preventDefault(); e.currentTarget.focus(); tree.pve.menu(e, node.id, v); }}>
              <span class={['kind', { up: v.status === 'running' }]}><Icon name={v.type === 'lxc' ? 'terminal' : 'monitor'} size={14} /></span>
              <span class="name">{#each highlight(v.name || String(v.vm), tree.filter) as part, i (i)}{#if part.hit}<mark>{part.text}</mark>{:else}{part.text}{/if}{/each}</span>
              {#if liveVm(v)}{@render session(liveVm(v)!)}{/if}
              <span class="meta">{kindName(v)} {v.vm}</span>
            </button>
          </div>
        </li>
      {/each}
      {#if note}
        <li>
          <div class="row" style:padding-left="{8 + (depth + 1) * 14}px">
            <span class="twisty"></span>
            <button class="label note" title={note} aria-label={t('main.proxmox.title', { name: note })}
              onfocus={() => (tree.selected = null)} onclick={() => tree.pve.window(node.id)}
              oncontextmenu={(e) => { e.preventDefault(); tree.pve.window(node.id); }}>
              {#if pve && 'note' in pve}<span class="warn-mark"><Icon name="alert" size={13} /></span>{/if}
              <span class="name">{note}</span>
            </button>
          </div>
        </li>
      {/if}
    </ul>
  {/if}
</li>

<style>
  li { list-style: none; position: relative; }
  /* The folder's colour (or a host's own) as one rail at the panel's edge, past what is inside. */
  li.rail::before { content: ''; position: absolute; left: 0; top: 3px; bottom: 3px; width: 5px; border-radius: 0 3px 3px 0; background: var(--rail); pointer-events: none; }
  ul { margin: 0; padding: 0; }
  /* While a folder opens or closes its rows move with the drawer's edge (see fold); at rest
     --slide is unset, which leaves no translate at all. */
  ul { --slide: initial; --fade: initial; } /* a folder inside one that moves does not move twice */
  ul > :global(li) { translate: 0 var(--slide); opacity: var(--fade, 1); }
  .row { position: relative; display: flex; align-items: center; gap: 2px; padding-right: var(--space-2); }
  .twisty {
    flex: none; width: 24px; height: 24px; display: grid; place-items: center;
    padding: 0; border: 0; background: none; color: var(--fg-muted); border-radius: var(--radius-sm);
  }
  button.twisty:hover { background: var(--muted); }
  .twisty :global(svg) { transition: transform var(--dur-pop) var(--ease-move); }
  .twisty.open :global(svg) { transform: rotate(90deg); }
  .label {
    flex: 1; min-width: 0; display: flex; align-items: center; gap: var(--space-2);
    height: 26px; padding: 0 var(--space-2); border: 1px solid transparent; border-radius: var(--radius-sm);
    background: none; color: var(--fg); font: inherit; font-weight: 400; text-align: left; cursor: default; container-type: inline-size;
    transition: background-color var(--dur-fast) var(--ease), border-color var(--dur-fast) var(--ease);
  }
  .label.folder { font-weight: 600; }
  /* Rows touch: the focus ring stays inside its own. */
  .label:focus-visible, .twisty:focus-visible { outline-offset: -2px; }
  .label:hover { background: color-mix(in srgb, var(--muted) 55%, transparent); }
  /* The selection is a surface step with a hairline, not an accent fill; keyboard focus keeps the ring. */
  .label.selected { background: var(--muted); border-color: var(--line); }
  .label.drop { border-color: var(--accent); background: var(--selection); }
  /* Drawn over the label: it fills the row, and a selected one would hide a shadow under it. */
  .row.line-before::after, .row.line-after::after { content: ''; position: absolute; left: 0; right: 0; height: 2px; background: var(--accent); pointer-events: none; }
  .row.line-before::after { top: 0; }
  .row.line-after::after { bottom: 0; }
  .label :global(svg) { flex: none; color: var(--fg-muted); }
  /* The address gives way first, then the name. */
  .name, .meta { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name { flex: 1 1 auto; }
  .name mark { background: none; color: inherit; font-weight: 500; text-decoration: underline; text-decoration-color: var(--accent); text-underline-offset: 2px; }
  .warn-mark { display: grid; flex: none; color: var(--warn); }
  .notes-mark { display: grid; flex: none; color: var(--fg-muted); }
  .kind { display: grid; flex: none; }
  /* A reachable host has a green icon; any other stays grey. The words are in its tooltip. */
  .label .kind.up :global(svg) { color: var(--ok); }
  /* Unreachable or stopped: the name is muted too, not told by the icon's colour alone. */
  .label.off .name { color: var(--fg-muted); }
  .label.off .kind :global(svg) { color: var(--border); }
  .mug { display: grid; flex: none; }
  .label .mug :global(svg) { color: var(--accent); }
  .label :global(.state.waiting svg) { color: var(--warn); }
  .label.machine:focus { background: var(--muted); border-color: var(--line); }
  .label.note { color: var(--fg-muted); font-weight: 400; }
  .label .warn-mark :global(svg) { color: var(--warn); }
  .meta { flex: 0 1000 auto; font-size: var(--text-sm); color: var(--fg-muted); font-variant-numeric: tabular-nums; }
  /* On the selection background the muted grey is too faint (below 4.5:1 in dark themes). */
  .label.selected .meta, .label.selected .name { color: var(--fg); }
  /* The narrowest panel: the name keeps the room, not a sliver of an address (it stays in the card). */
  @container (max-width: 150px) { .meta { display: none; } }
  @media (prefers-reduced-motion: reduce) { .twisty :global(svg) { transition: none; } }
</style>
