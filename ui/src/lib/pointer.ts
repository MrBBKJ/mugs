/** A server's pointer image (RGBA) and its click point. */
export interface Pointer { rgba: Uint8ClampedArray<ArrayBuffer>; w: number; h: number; hx: number; hy: number }

/** CSS cursor from it, `k` CSS pixels per pixel of the server's. */
export function pointerCursor({ rgba, w, h, hx, hy }: Pointer, k: number) {
  const img = document.createElement('canvas');
  [img.width, img.height] = [w, h];
  img.getContext('2d')!.putImageData(new ImageData(rgba, w, h), 0, 0);
  // Engines ignore cursors over 128 px.
  k = Math.min(k, 128 / Math.max(w, h));
  const out = document.createElement('canvas');
  [out.width, out.height] = [Math.max(1, Math.round(w * k)), Math.max(1, Math.round(h * k))];
  out.getContext('2d')!.drawImage(img, 0, 0, out.width, out.height);
  return `url(${out.toDataURL()}) ${Math.round(hx * k)} ${Math.round(hy * k)}, default`;
}
