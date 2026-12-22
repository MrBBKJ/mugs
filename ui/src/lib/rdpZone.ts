/** Is the point (from the desktop area's top left) in the strip at the top middle that brings out
 *  the handle? The corners stay free: the remote windows have their buttons there. */
export function inZone(x: number, y: number, width: number, depth: number): boolean {
  return y >= 0 && y < depth && Math.abs(x - width / 2) <= Math.max(60, width * 0.2);
}
