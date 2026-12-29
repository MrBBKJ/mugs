import { beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { backend, called, settle } from './runesHooks.mjs';
const { asking, forgetTransfers, transfers } = await import('./transfers.svelte.ts');

/** The backend's running job: answered by hand. */
let running: { args: any; ok: (v: unknown) => void; fail: (e: unknown) => void }[] = [];
let id = 0;

beforeEach(() => {
  backend.calls.length = 0;
  running = [];
  asking.length = 0;
  id++;
  backend.answer = (cmd: string, args: any) =>
    cmd === 'sftp_upload' || cmd === 'sftp_download' ? new Promise((ok, fail) => running.push({ args, ok, fail })) : undefined;
});

const up = (label: string, files?: File[]) => ({ kind: 'upload' as const, dir: '/srv', batch: ++id, replace: false, label, files });
const down = (label: string) => ({ kind: 'download' as const, dir: '/srv', batch: ++id, names: ['a'], label });
const sent = { sent: 1, exists: [], total: 0 };

test('one job at a time; a failure does not hold the next and stays on screen', async () => {
  const q = transfers(++id);
  q.add(down('first'));
  q.add(up('second'));
  assert.equal(running.length, 1);
  assert.equal(q.waiting.length, 1);
  running[0].fail('no space');
  await settle();
  assert.equal(running.length, 2);
  running[1].ok(sent);
  await settle();
  assert.equal(q.error, 'first: no space');
  assert.equal(q.jobs.length, 0);
  assert.equal(q.uploaded.dir, '/srv');
  q.add(down('third'));
  assert.equal(q.error, '');
});

test('the running job cannot be removed, a waiting one is let go of', async () => {
  const q = transfers(++id);
  q.add(down('first'));
  q.add(down('second'));
  q.remove(q.jobs[0].n);
  assert.equal(q.jobs.length, 2);
  q.remove(q.jobs[1].n);
  assert.equal(q.jobs.length, 1);
  assert.ok(called().includes('sftp_forget'));
});

test('files that would be replaced are asked about: yes sends again', async () => {
  const q = transfers(++id);
  q.add(up('up'));
  running[0].ok({ sent: 0, exists: ['a'], total: 1 });
  await settle();
  assert.deepEqual([asking.length, q.replaceAsk?.total], [1, 1]);
  // What is added meanwhile waits for the answer.
  q.add(down('next'));
  assert.equal(running.length, 1);
  q.answerReplace(true);
  assert.equal(asking.length, 0);
  assert.equal(running[1].args.replace, true);
});

test('no drops the upload and goes on; answering twice leaves other questions alone', async () => {
  const q = transfers(++id);
  const other = transfers(++id);
  for (const x of [q, other]) {
    x.add(up('up'));
    running.at(-1)!.ok({ sent: 0, exists: ['a'], total: 1 });
    await settle();
  }
  q.add(down('next'));
  q.answerReplace(false);
  assert.equal(called().at(-1), 'sftp_download');
  q.answerReplace(false);
  assert.equal(asking.length, 1);
  assert.equal(asking[0], other);
  assert.equal(q.jobs.length, 1);
});

test('dragged files are sent when asked for; an unreadable one ends the upload with its name', async () => {
  const bad = { size: 3, slice: () => ({ arrayBuffer: () => Promise.reject(new Error('gone')) }) } as unknown as File;
  const q = transfers(++id);
  q.add(up('up', [new File(['abc'], 'ok.txt'), bad]));
  const { progress } = running[0].args;
  progress.onmessage({ file: 'ok.txt', want: 0 });
  await new Promise((r) => setTimeout(r, 20));
  assert.ok(called().includes('sftp_chunk'));
  progress.onmessage({ file: 'bad.txt', want: 1 });
  await settle();
  assert.ok(called().includes('sftp_cancel'));
  running[0].fail('cancelled');
  await settle();
  assert.match(q.error, /bad\.txt/);
  assert.equal(q.progress, null);
});

test('what ended is listed, without its files; a failure too', async () => {
  const q = transfers(++id);
  q.add(down('first'));
  q.add(up('second', []));
  running[0].fail('no space');
  await settle();
  running[1].ok(sent);
  await settle();
  assert.deepEqual(q.finished.map(({ label, ok }) => [label, ok]), [['first', false], ['second', true]]);
  assert.ok(!('files' in q.finished[1]));
});

test('cancel all: what waits is let go of before the running one is stopped, and nothing starts', async () => {
  const q = transfers(++id);
  for (const label of ['a', 'b', 'c']) q.add(down(label));
  q.cancelAll();
  assert.deepEqual(called(), ['sftp_download', 'sftp_forget', 'sftp_forget', 'sftp_cancel']);
  running[0].fail('cancelled');
  await settle();
  assert.equal(running.length, 1);
  assert.equal(q.jobs.length, 0);
});

test('cancel all during the replace question answers "no" and leaves other questions alone', async () => {
  const q = transfers(++id);
  const other = transfers(++id);
  for (const x of [q, other]) {
    x.add(up('up'));
    running.at(-1)!.ok({ sent: 0, exists: ['a'], total: 1 });
    await settle();
  }
  q.add(down('next'));
  q.cancelAll();
  await settle();
  assert.ok(!called().includes('sftp_cancel'));
  assert.equal(q.jobs.length, 0);
  assert.equal(running.length, 2);
  assert.deepEqual([asking.length, asking[0] === other], [1, true]);
});

test('another file opened: questions and queues are gone, also one answered late', async () => {
  const q = transfers(++id);
  const late = transfers(++id);
  q.add(up('up'));
  running[0].ok({ sent: 0, exists: ['a'], total: 1 });
  late.add(up('up'));
  await settle();
  forgetTransfers();
  running[1].ok({ sent: 0, exists: ['b'], total: 1 });
  await settle();
  assert.deepEqual([asking.length, q.jobs.length, q.replaceAsk, late.replaceAsk], [0, 0, null, null]);
  assert.notEqual(transfers(id), late);
});
