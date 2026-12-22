/** Files dropped from the file manager go to the file panel really under the point: the
 *  browser's hit test leaves out what is hidden, veiled (inert) or covered by a dialog. */
export function deliverDrop(doc: Pick<Document, 'elementFromPoint'>, drop: { x: number; y: number; token: number }) {
  doc.elementFromPoint(drop.x, drop.y)?.closest('[data-filedrop]')
    ?.dispatchEvent(new CustomEvent('filedrop', { detail: drop.token }));
}
