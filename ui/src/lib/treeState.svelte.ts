import { SvelteSet } from 'svelte/reactivity';
import type { TreeNode } from './api';

/** Where a dragged node would land: into `parent`, before `before` (`null` = at the end). */
export interface DropPlace {
  parent: string | null;
  before: string | null;
  /** Row that shows the marker, and where: a line above or below it, or the row framed. */
  row: string | null;
  at: 'before' | 'after' | 'into';
}

/** UI state shared by every row of the host tree. */
export class TreeState {
  selected = $state<string | null>(null);
  expanded = new SvelteSet<string>();
  dragging = $state<string | null>(null);
  /** Where the dragged node would go if dropped now. */
  drop = $state<DropPlace | null>(null);
  /** Search text; while set, the tree shows only what matches, every folder open, no dragging. */
  filter = $state('');
  /** Hosts with a session: connected (`open`), connecting, or waiting for the user (a host
   *  key, a password), shown next to their name. */
  live = $state<Record<string, 'open' | 'connecting' | 'waiting'>>({});

  /** Host status checks: reachable or not by host id (no entry: unknown); `null`: off. */
  reach = $state<Record<string, boolean> | null>(null);

  constructor(
    readonly open: (id: string) => void,
    readonly move: (id: string, parent: string | null, before: string | null) => void,
    /** Right click (or the menu key) on a row; `node` is `null` for the empty area. */
    readonly menu: (e: MouseEvent | KeyboardEvent, node: TreeNode | null) => void,
    /** Whether `id` lies somewhere inside folder `folder`. */
    readonly inside: (id: string, folder: string) => boolean = () => false,
  ) {}

  toggle(id: string) {
    if (!this.expanded.delete(id)) this.expanded.add(id);
  }
}
