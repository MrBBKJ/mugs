// The program's keyboard shortcuts: what each does, its keys (changeable in Settings, kept on
// this computer like the theme, never in the hosts file). Most work outside a session only (in a
// terminal or a remote desktop every key goes to the server); `EVERYWHERE` ones work in a session too.
import { MAC, comboOf, shown, usable, type Combo } from './combo';
import { t } from './i18n';

export { MAC, comboOf, shown, usable, type Combo };

export type ActionId =
  | 'search' | 'find' | 'newHost' | 'settings' | 'lock' | 'closeTab' | 'duplicate' | 'nextTab' | 'prevTab'
  | 'layoutSingle' | 'layoutRow' | 'layoutColumn' | 'layoutGrid' | 'nextPane' | 'prevPane' | 'broadcast' | 'sidebar';


/** The actions, in the order Settings lists them; their names come from `actionLabel`. */
export const ACTIONS: { id: ActionId; keys: Combo[] }[] = [
  { id: 'search', keys: ['Ctrl+KeyK'] },
  // A terminal tab only. Ctrl+F is the server's there (readline), so Windows/Linux use Ctrl+Shift+F; ⌘F is free on a Mac.
  { id: 'find', keys: [MAC ? 'Ctrl+KeyF' : 'Ctrl+Shift+KeyF'] },
  { id: 'newHost', keys: ['Ctrl+KeyN'] },
  { id: 'settings', keys: ['Ctrl+Comma'] },
  { id: 'lock', keys: ['Ctrl+Shift+KeyL'] },
  { id: 'closeTab', keys: ['Ctrl+Shift+KeyW'] },
  { id: 'duplicate', keys: ['Ctrl+Shift+KeyD'] },
  { id: 'nextTab', keys: ['Ctrl+Shift+PageDown'] },
  { id: 'prevTab', keys: ['Ctrl+Shift+PageUp'] },
  { id: 'layoutSingle', keys: ['Ctrl+Alt+Digit1'] },
  { id: 'layoutRow', keys: ['Ctrl+Alt+Digit2'] },
  { id: 'layoutColumn', keys: ['Ctrl+Alt+Digit3'] },
  { id: 'layoutGrid', keys: ['Ctrl+Alt+Digit4'] },
  // Not Ctrl+Alt+Arrow: GNOME switches workspaces with it, Windows graphics drivers rotate the screen.
  { id: 'nextPane', keys: ['Ctrl+Alt+BracketRight'] },
  { id: 'prevPane', keys: ['Ctrl+Alt+BracketLeft'] },
  { id: 'broadcast', keys: [] },
  { id: 'sidebar', keys: [] },
];

/** The action's name in the program's language. */
export const actionLabel = (id: ActionId) => t(`settings.action.${id}`);

/** Moving between tabs and panes, duplicating and closing: these work in a session too, before the
 *  server and the key map get the key (the user's decision, 2026-12-08). */
export const EVERYWHERE: ReadonlySet<ActionId> = new Set(['nextPane', 'prevPane', 'nextTab', 'prevTab', 'duplicate', 'closeTab']);

/** Keys that work in their own places, listed for reference (not changed here); written for the
 *  system the program runs on (a Mac has ⌘, Fn and no menu key). */
export function fixedKeys(mac = MAC): { where: string; items: [string, string][] }[] {
  return [
    {
      where: t('settings.fixed.terminal'),
      items: mac
        ? [
            ['⌘C / ⌘V, ⌃⇧C / ⌃⇧V', t('settings.fixed.copyPasteMap')],
            ['⌘+ / ⌘− / ⌘0', t('settings.fixed.zoomKeys')],
            [t('settings.fixed.wheelMac'), t('settings.fixed.zoomWheel')],
          ]
        : [
            ['Ctrl Shift C / Ctrl Shift V', t('settings.fixed.copyPasteMap')],
            ['Ctrl Insert / Shift Insert', t('settings.fixed.copyPaste')],
            ['Ctrl + / Ctrl − / Ctrl 0', t('settings.fixed.zoomKeys')],
            [t('settings.fixed.wheel'), t('settings.fixed.zoomWheel')],
          ],
    },
    {
      where: t('settings.fixed.tree'),
      items: [
        [t(mac ? 'settings.fixed.connectKeysMac' : 'settings.fixed.connectKeys'), t('settings.fixed.connect')],
        [mac ? 'Fn F2' : 'F2', t('settings.fixed.edit')],
        [mac ? '⌘⌫' : 'Delete', t('settings.fixed.remove')],
        [mac ? '⌥↑ / ⌥↓' : 'Alt ↑ / Alt ↓', t('settings.fixed.move')],
        [t(mac ? 'settings.fixed.menuKeysMac' : 'settings.fixed.menuKeys'), t('settings.fixed.menu')],
      ],
    },
    {
      where: t('settings.fixed.tabs'),
      items: [[t('settings.fixed.middleClick'), t('settings.fixed.closeTab')]],
    },
  ];
}

/** The tree's own keys, as shown in its menu: rename/edit and delete. */
export const TREE_KEYS = MAC ? { edit: 'Fn F2', remove: '⌘⌫' } : { edit: 'F2', remove: 'Delete' };

const STORE = 'shortcuts';

function load(): Record<ActionId, Combo[]> {
  const keys = Object.fromEntries(ACTIONS.map((a) => [a.id, [...a.keys]])) as Record<ActionId, Combo[]>;
  try {
    const saved = JSON.parse(localStorage.getItem(STORE) ?? '{}') as Record<string, unknown>;
    for (const a of ACTIONS) {
      const v = saved[a.id];
      // Only well-formed entries (the storage may hold anything).
      if (Array.isArray(v) && v.length <= 4 && v.every((c) => typeof c === 'string' && /^[A-Za-z0-9+]{1,40}$/.test(c) && !usable(c))) {
        keys[a.id] = v as Combo[];
      }
    }
  } catch {
    // No storage, or garbage in it: the defaults.
  }
  return keys;
}

class Shortcuts {
  keys = $state(load());

  /** The action of a key press, if any. */
  match(e: KeyboardEvent): ActionId | null {
    const c = comboOf(e);
    return c ? this.usedBy(c) : null;
  }

  /** A key press that is a shortcut working in a session too: the session leaves it alone. */
  everywhere(e: KeyboardEvent): boolean {
    const id = this.match(e);
    return id !== null && EVERYWHERE.has(id);
  }

  /** Which action has `c` already. */
  usedBy(c: Combo): ActionId | null {
    return ACTIONS.find((a) => this.keys[a.id].includes(c))?.id ?? null;
  }

  /** How the action's keys are written (the first set), `''` when it has none. */
  label(id: ActionId): string {
    const c = this.keys[id][0];
    return c ? shown(c) : '';
  }

  /** Sets the action's keys: one combination (`null`: none). */
  set(id: ActionId, c: Combo | null) {
    this.keys[id] = c ? [c] : [];
    this.save();
  }

  reset(id?: ActionId) {
    for (const a of ACTIONS) if (!id || a.id === id) this.keys[a.id] = [...a.keys];
    this.save();
  }

  isDefault(id: ActionId): boolean {
    return JSON.stringify(this.keys[id]) === JSON.stringify(ACTIONS.find((a) => a.id === id)!.keys);
  }

  /** The saved keys again, after an import wrote them. */
  reload() {
    this.keys = load();
    this.save();
  }

  /** The actions whose keys differ from the program's own: what is saved. */
  changed(): Partial<Record<ActionId, Combo[]>> {
    return Object.fromEntries(ACTIONS.filter((a) => !this.isDefault(a.id)).map((a) => [a.id, this.keys[a.id]]));
  }

  private save() {
    try {
      localStorage.setItem(STORE, JSON.stringify(this.changed()));
    } catch {
      // Not kept for next time; works for now.
    }
  }
}

export const shortcuts = new Shortcuts();
