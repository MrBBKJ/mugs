// Drawing the terminal with the graphics card (WebGL), chosen in Settings → Program (this
// computer only, like the theme). Without it, or when the card refuses, xterm.js draws itself.
import { WebglAddon } from '@xterm/addon-webgl';
import type { Terminal } from '@xterm/xterm';

const STORE = 'terminalGpu';

function saved(): boolean {
  try {
    return localStorage.getItem(STORE) !== 'off';
  } catch {
    return true;
  }
}

class Gpu {
  on = $state(saved());

  set(on: boolean) {
    this.on = on;
    try {
      localStorage.setItem(STORE, on ? 'on' : 'off');
    } catch {
      // No storage: the choice lasts until the program closes.
    }
  }
}
export const gpu = new Gpu();

/** Gives the card's resources back now: a page gets about 16 contexts, then the oldest is lost. */
const free = (c: HTMLCanvasElement | null | undefined) =>
  (c?.getContext('webgl2') as WebGL2RenderingContext | null)?.getExtension('WEBGL_lose_context')?.loseContext();

/** Whether a real card draws here: WebGL done by the processor is slower than no WebGL. */
let real: boolean | undefined;
function realCard(): boolean {
  if (real === undefined) {
    const c = document.createElement('canvas');
    real = !!c.getContext('webgl2', { failIfMajorPerformanceCaveat: true });
    free(c);
  }
  return real;
}

/** Draws `term` with the card until the returned function is called; `null`: not possible here.
 *  `onlost`: the card went away (sleep, driver restart) and the plain drawing is back. */
export function drawWithGpu(term: Terminal, onlost: () => void): (() => void) | null {
  if (!realCard()) return null;
  const addon = new WebglAddon();
  try {
    term.loadAddon(addon);
  } catch {
    addon.dispose();
    return null;
  }
  const canvas = term.element?.querySelector<HTMLCanvasElement>('.xterm-screen canvas:not(.xterm-link-layer)');
  let done = false;
  const stop = () => {
    if (done) return;
    done = true;
    addon.dispose();
    free(canvas);
  };
  addon.onContextLoss(() => {
    stop();
    onlost();
  });
  return stop;
}
