// Requests from outside (`mugs name`, ssh://, rdp://): taken one at a time, never over an open window.

/**
 * `poke` after unlocking and on every signal. `free`: nothing is asked now and the file is open.
 * A closed window tells nobody, so it is looked at again after `wait` ms.
 */
export function launchLine<T>(next: () => Promise<T | null>, free: () => boolean, show: (r: T) => void, wait = 300) {
  let held: T | null = null;
  let wanted = false;
  let running = false;
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  async function run() {
    if (running || stopped) return;
    running = true;
    clearTimeout(timer);
    if (!held && free()) {
      // A signal that comes during the call sets it again.
      wanted = false;
      held = await next().catch(() => null);
      if (held) wanted = true;
    }
    // Taken, but a window opened (or the file locked) meanwhile: kept for later.
    if (held && !stopped && free()) {
      show(held);
      held = null;
    }
    running = false;
    if (!stopped && (wanted || held)) timer = setTimeout(run, wait);
  }
  return {
    poke() {
      wanted = true;
      void run();
    },
    stop() {
      stopped = true;
      clearTimeout(timer);
    },
  };
}
