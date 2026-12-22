import assert from 'node:assert/strict';
import test from 'node:test';
import { deliverDrop, offerList, sendPieces, type Root } from './drop.ts';

test('a drop reaches only the file panel under it', () => {
  const got: number[] = [];
  const panel = { dispatchEvent: (e: CustomEvent<number>) => got.push(e.detail) };
  const at = (found: unknown) => ({ elementFromPoint: (x: number, y: number) => (x === 10 && y === 20 ? found : null) }) as unknown as Document;
  deliverDrop(at({ closest: () => panel }), { x: 1, y: 1, token: 1 });
  deliverDrop(at({ closest: () => null }), { x: 10, y: 20, token: 2 });
  deliverDrop(at({ closest: (s: string) => (s === '[data-filedrop]' ? panel : null) }), { x: 10, y: 20, token: 3 });
  assert.deepEqual(got, [3]);
});

const file = (name: string, size = 1) => ({ name, isDirectory: false, file: (ok: (f: File) => void) => ok(new File([new Uint8Array(size)], name)) });
const dir = (name: string, ...parts: Root[][]): Root => ({
  name, isDirectory: true,
  createReader: () => { let i = 0; return { readEntries: (ok) => ok(parts[i++] ?? []) }; },
});

test('dropped trees: folders before their content, every part read, empty folders kept', async () => {
  const { entries, files } = await offerList([dir('a', [file('1', 3), dir('b', [file('2', 0)])], [dir('empty')]), new File(['xy'], 'c')]);
  assert.deepEqual(entries.map((e) => [e.path, e.dir, e.size]), [
    ['a', true, 0], ['a/1', false, 3], ['a/b', true, 0], ['a/b/2', false, 0], ['a/empty', true, 0], ['c', false, 2],
  ]);
  assert.deepEqual(files.map((f) => f?.name), [undefined, '1', undefined, '2', undefined, 'c']);
  assert.equal((await offerList([file('1'), file('2'), file('3')], 1)).entries.length, 2);
  const gone = { name: 'g', isDirectory: false, file: (_ok: unknown, fail: (e: unknown) => void) => fail(new Error('gone')) };
  await assert.rejects(offerList([dir('d', [gone])]), (e) => e === 'd/g');
});

test('a file goes in pieces; a refused one stops it, an unreadable one is told', async () => {
  const MiB = 1 << 20;
  const sent: [number, number][] = [];
  let unreadable = 0;
  const run = (blob: Blob, refuse = false) => sendPieces(blob, async (p, at) => { sent.push([at, p.length]); if (refuse) throw 'x'; }, () => unreadable++);
  await run(new Blob([new Uint8Array(2 * MiB + 5)]));
  await run(new Blob([new Uint8Array(MiB)]));
  assert.deepEqual(sent.splice(0), [[0, MiB], [MiB, MiB], [2 * MiB, 5], [0, MiB]]);
  await run(new Blob([new Uint8Array(2 * MiB)]), true);
  assert.equal(sent.length, 1);
  assert.equal(unreadable, 0);
  await run({ size: 4, slice: () => ({ arrayBuffer: () => Promise.reject(new Error('gone')) }) } as unknown as Blob);
  assert.equal(unreadable, 1);
});
