// The program's keyboard shortcuts: what each does, its keys (changeable in Settings, kept on
// this computer like the theme, never in the hosts file). They work outside a session only:
// in a terminal or a remote desktop every key goes to the server.
import { comboOf, shown, usable, type Combo } from './combo';

export { comboOf, shown, usable, type Combo };

export type ActionId =
  | 'search' | 'newHost' | 'settings' | 'lock' | 'closeTab' | 'duplicate' | 'nextTab' | 'prevTab'
  | 'layoutSingle' | 'layoutRow' | 'layoutColumn' | 'layoutGrid' | 'broadcast' | 'sidebar';


export const ACTIONS: { id: ActionId; label: string; keys: Combo[] }[] = [
  { id: 'search', label: 'Szukaj hosta', keys: ['Ctrl+KeyK', 'Ctrl+KeyF'] },
  { id: 'newHost', label: 'Nowy host', keys: ['Ctrl+KeyN'] },
  { id: 'settings', label: 'Ustawienia', keys: ['Ctrl+Comma'] },
  { id: 'lock', label: 'Zablokuj plik z hostami', keys: ['Ctrl+Shift+KeyL'] },
  { id: 'closeTab', label: 'Zamknij kartę', keys: ['Ctrl+Shift+KeyW'] },
  { id: 'duplicate', label: 'Powiel sesję', keys: ['Ctrl+Shift+KeyD'] },
  { id: 'nextTab', label: 'Następna karta', keys: ['Ctrl+Shift+PageDown'] },
  { id: 'prevTab', label: 'Poprzednia karta', keys: ['Ctrl+Shift+PageUp'] },
  { id: 'layoutSingle', label: 'Układ: jedna sesja', keys: ['Ctrl+Alt+Digit1'] },
  { id: 'layoutRow', label: 'Układ: podziel obok siebie', keys: ['Ctrl+Alt+Digit2'] },
  { id: 'layoutColumn', label: 'Układ: podziel jedna pod drugą', keys: ['Ctrl+Alt+Digit3'] },
  { id: 'layoutGrid', label: 'Układ: siatka ze wszystkich kart', keys: ['Ctrl+Alt+Digit4'] },
  { id: 'broadcast', label: 'Pisz do wielu paneli (włącz / wyłącz)', keys: [] },
  { id: 'sidebar', label: 'Pokaż / zwiń drzewo hostów', keys: [] },
];

/** Keys that work in their own places, listed for reference (not changed here). */
export const FIXED: { where: string; items: [string, string][] }[] = [
  {
    where: 'W terminalu',
    items: [
      ['Ctrl Shift C / Ctrl Shift V', 'Kopiuj / wklej (inne klawisze: Ustawienia → Mapy klawiszy)'],
      ['Ctrl + / Ctrl − / Ctrl 0', 'Powiększ / pomniejsz / zwykły rozmiar czcionki'],
      ['Ctrl + kółko myszy', 'Powiększ / pomniejsz czcionkę'],
    ],
  },
  {
    where: 'W drzewie hostów',
    items: [
      ['Enter, dwuklik', 'Połącz (folder: rozwiń)'],
      ['F2', 'Edytuj (folder: zmień nazwę)'],
      ['Delete', 'Usuń (z pytaniem)'],
      ['Alt ↑ / Alt ↓', 'Przesuń w górę / w dół'],
      ['Shift F10, klawisz menu', 'Menu'],
    ],
  },
  {
    where: 'Na pasku kart',
    items: [
      ['← / →, Home, End', 'Przejdź między kartami'],
      ['Środkowy przycisk myszy', 'Zamknij kartę'],
    ],
  },
];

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

  private save() {
    try {
      const changed = Object.fromEntries(ACTIONS.filter((a) => !this.isDefault(a.id)).map((a) => [a.id, this.keys[a.id]]));
      localStorage.setItem(STORE, JSON.stringify(changed));
    } catch {
      // Not kept for next time; works for now.
    }
  }
}

export const shortcuts = new Shortcuts();
