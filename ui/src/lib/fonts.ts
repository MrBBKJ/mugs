import { api } from './api';
import { fontInstalled } from './vt';

const loads = new Map<string, Promise<boolean>>();

/**
 * Makes an installed font usable here; resolves whether it is. WebKit on macOS shows web content
 * only the system's own fonts, not those the user installed (~/Library/Fonts), and a restart
 * does not change that: such a font's files come from the backend and are registered with the
 * `FontFace` API. Elsewhere the font is usable already and nothing is loaded.
 */
export function loadFont(family: string): Promise<boolean> {
  if (typeof document === 'undefined' || !family || fontInstalled(family)) return Promise.resolve(true);
  const key = family.toLowerCase();
  let p = loads.get(key);
  if (!p) {
    p = (async () => {
      const faces = await api.fontFaces(family);
      await Promise.all(faces.map(async (f) => {
        const face = new FontFace(family, await api.fontFaceData(family, f.n), {
          weight: `${f.weight}`, style: f.italic ? 'italic' : 'normal',
        });
        document.fonts.add(await face.load());
      }));
      return fontInstalled(family);
    })().catch(() => false);
    // A failure is not kept: the font may be installed (or fixed) before the next try.
    p.then((ok) => { if (!ok) loads.delete(key); });
    loads.set(key, p);
  }
  return p;
}
