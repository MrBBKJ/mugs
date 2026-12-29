import { SvelteSet } from 'svelte/reactivity';
import type { ProxmoxVm, TreeNode } from './api';

/** What stands under a host with a Proxmox: its machines, or why they are not listed. */
export type Machines =
  | { vms: ProxmoxVm[] }
  | { note: 'approve' | 'unknownCert' | 'changedCert' | 'failed'; message: string };

function readShut(): string[] {
  try {
    const ids: unknown = JSON.parse(localStorage.getItem('proxmoxShut') ?? '[]');
    return Array.isArray(ids) ? ids.filter((i) => typeof i === 'string') : [];
  } catch {
    return [];
  }
}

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

  /** Machines by the id of their Proxmox host. Never part of the hosts file. */
  machines = $state<Record<string, Machines>>({});
  /** Proxmox hosts closed by the user (the others are open). Remembered per device. */
  shut = new SvelteSet<string>(readShut());
  /** Set by the program: a machine's console or menu, and its host's Proxmox window. */
  pve!: {
    open: (host: string, v: ProxmoxVm) => void;
    menu: (e: MouseEvent | KeyboardEvent, host: string, v: ProxmoxVm) => void;
    window: (host: string) => void;
  };

  showMachines(id: string, open: boolean) {
    if (open) this.shut.delete(id);
    else this.shut.add(id);
    try {
      localStorage.setItem('proxmoxShut', JSON.stringify([...this.shut]));
    } catch {
      // Not remembered.
    }
  }

  toggle(id: string) {
    if (!this.expanded.delete(id)) this.expanded.add(id);
  }

  /** The host whose card is shown beside the tree, and its row. */
  hint = $state.raw<{ id: string; row: HTMLElement } | null>(null);
  private hintTimer?: ReturnType<typeof setTimeout>;

  /** The card, once the pointer or the keyboard stays on the row. */
  hintSoon(id: string, row: HTMLElement) {
    this.unhint();
    this.hintTimer = setTimeout(() => (this.hint = { id, row }), 500);
  }

  unhint() {
    clearTimeout(this.hintTimer);
    this.hint = null;
  }
}
