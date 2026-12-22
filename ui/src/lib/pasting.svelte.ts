// Pasting several lines into a terminal: ask first (default) or paste at once, chosen in
// Settings → Program (this computer only, like the theme).

const STORE = 'terminalPaste';

function saved(): boolean {
  try {
    return localStorage.getItem(STORE) !== 'now';
  } catch {
    return true;
  }
}

class Pasting {
  ask = $state(saved());

  /** The saved choice again, after an import wrote it. */
  reload() {
    this.set(saved());
  }

  set(ask: boolean) {
    this.ask = ask;
    try {
      localStorage.setItem(STORE, ask ? 'ask' : 'now');
    } catch {
      // No storage: the choice lasts until the program closes.
    }
  }
}
export const pasting = new Pasting();
