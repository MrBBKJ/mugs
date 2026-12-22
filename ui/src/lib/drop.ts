/** Files dropped from the file manager go to the file panel really under the point: the
 *  browser's hit test leaves out what is hidden, veiled (inert) or covered by a dialog. */
export function deliverDrop(doc: Pick<Document, 'elementFromPoint'>, drop: { x: number; y: number; token: number }) {
  doc.elementFromPoint(drop.x, drop.y)?.closest('[data-filedrop]')
    ?.dispatchEvent(new CustomEvent('filedrop', { detail: drop.token }));
}

// Windows and macOS: the page takes the drop itself (on Linux the backend does, see above).

/** What `sftp_offer` takes: a folder before what is in it, `path` from the dropped name. */
export interface Offered { path: string; dir: boolean; size: number }
/** A `FileSystemEntry`, or the file itself where the browser gives no entry. */
export type Root = File | {
  name: string; isDirectory: boolean;
  file?: (ok: (f: File) => void, fail: (e: unknown) => void) => void;
  createReader?: () => { readEntries: (ok: (found: Root[]) => void, fail: (e: unknown) => void) => void };
};

/** Call inside the drop handler itself: the `DataTransfer` is empty after it. */
export function droppedRoots(data: DataTransfer): Root[] {
  return [...data.items].filter((i) => i.kind === 'file')
    .map((i) => (i.webkitGetAsEntry?.() ?? i.getAsFile()) as Root | null)
    .filter((r) => r !== null);
}

/** The dropped trees as a flat list; `files[i]` is the file of `entries[i]`. Stops just past
 *  `max` (the backend's limit, so that it refuses the whole drop). Rejects with the path that
 *  could not be read. */
export async function offerList(roots: Root[], max = 100_000) {
  const entries: Offered[] = [];
  const files: (File | undefined)[] = [];
  async function add(node: Root, path: string) {
    if (entries.length > max) return;
    if ('isDirectory' in node && node.isDirectory) {
      entries.push({ path, dir: true, size: 0 });
      files.push(undefined);
      const reader = node.createReader!();
      for (;;) {
        // In parts (Chromium: 100 at a time), to an empty one.
        const found = await new Promise<Root[]>((ok, fail) => reader.readEntries(ok, () => fail(path)));
        if (!found.length || entries.length > max) return;
        for (const child of found) await add(child, `${path}/${child.name}`);
      }
    }
    const file = 'isDirectory' in node ? await new Promise<File>((ok, fail) => node.file!(ok, () => fail(path))) : node;
    entries.push({ path, dir: false, size: file.size });
    files.push(file);
  }
  for (const root of roots) await add(root, root.name);
  return { entries, files };
}

const PIECE = 1 << 20;

/** A file in pieces, one after another. A refused piece ends it quietly (the upload says why);
 *  a file that cannot be read calls `unreadable`. */
export async function sendPieces(file: Blob, send: (piece: Uint8Array, offset: number) => Promise<unknown>, unreadable: () => void) {
  for (let at = 0; at < file.size; at += PIECE) {
    let piece: Uint8Array;
    try {
      piece = new Uint8Array(await file.slice(at, at + PIECE).arrayBuffer());
      if (piece.length !== Math.min(PIECE, file.size - at)) throw new Error('short');
    } catch {
      return unreadable();
    }
    try {
      await send(piece, at);
    } catch {
      return;
    }
  }
}
