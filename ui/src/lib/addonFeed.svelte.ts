/** What the addon panel and the status bar share: the user's choices (this computer) and one
 *  queue of commands per session (the backend runs one at a time). */
import { api, type AddonData } from './api';

function saved(key: string): string {
  try {
    return localStorage.getItem(key) ?? '';
  } catch {
    return '';
  }
}
function save(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // No storage: the choice lasts until the program closes.
  }
}

class Feed {
  /** The addon the panel shows. */
  chosen = $state(saved('addon'));
  /** Addons whose meters stand on the status bar. */
  onBar = $state<string[]>(saved('addonBar').split(',').filter(Boolean));
  /** What an open panel reads, by session: the status bar takes it from there (`null`: nothing
   *  to show, or the last read failed). */
  panel = $state<Record<number, { id: string; view: string; got: AddonData | null } | undefined>>({});

  choose(id: string) {
    this.chosen = id;
    save('addon', id);
  }

  setBar(id: string, on: boolean) {
    this.onBar = [...this.onBar.filter((x) => x !== id), ...(on ? [id] : [])];
    save('addonBar', this.onBar.join());
  }
}
export const feed = new Feed();

const queues = new Map<number, Promise<unknown>>();
export function inTurn<T>(session: number, call: () => Promise<T>): Promise<T> {
  const run = (queues.get(session) ?? Promise.resolve()).then(call);
  queues.set(session, run.catch(() => {}));
  return run;
}

/** Reads the view every `every` seconds, the next only after the answer, until stopped. */
export function poll(session: number, id: string, view: string, every: number, done: (got: AddonData | null, error: string) => void): () => void {
  let current = true;
  let timer: ReturnType<typeof setTimeout>;
  const read = async () => {
    try {
      // Stopped while it waited its turn: nothing is sent.
      const got = await inTurn(session, async () => (current ? api.addonView(session, id, view) : null));
      if (!current) return;
      done(got, '');
    } catch (e) {
      if (!current) return;
      done(null, String(e));
    }
    timer = setTimeout(read, every * 1000);
  };
  read();
  return () => { current = false; clearTimeout(timer); };
}
