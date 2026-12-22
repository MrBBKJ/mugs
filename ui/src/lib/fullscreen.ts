import { api } from './api';

/** One change of the window at a time: a quick enter and leave must not finish in the wrong order. */
let queue: Promise<unknown> = Promise.resolve();

/** Makes the window full screen until the returned function is called, which puts it back as it
 *  was. `onleft`: the system left full screen by itself (macOS's green button, a window key). */
export function fullScreen(onleft: () => void, onerror: (why: string) => void): () => void {
  let was: boolean | undefined;
  /** Seen full screen: on the way there (macOS animates) the window still says it is not. */
  let seen = false;
  let over = false;
  queue = queue.then(async () => {
    was = await api.isFullscreen();
    if (was) seen = true;
    else await api.setFullscreen(true);
  }).catch((e) => { if (!over) { onleft(); onerror(String(e)); } });
  const look = () => api.isFullscreen().then((full) => {
    if (over) return;
    if (full) seen = true;
    else if (seen) onleft();
  }, () => {});
  window.addEventListener('resize', look);
  return () => {
    over = true;
    window.removeEventListener('resize', look);
    queue = queue.then(() => (was === undefined ? undefined : api.setFullscreen(was))).catch((e) => onerror(String(e)));
  };
}
