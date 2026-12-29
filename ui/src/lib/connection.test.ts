import { afterEach, beforeEach, mock, test } from 'node:test';
import assert from 'node:assert/strict';
import { backend, called, settle } from './runesHooks.mjs';
const { flushSync } = await import('svelte');
const { Connection } = await import('./connection.svelte.ts');
const { answersRevision, appLock, forgetAnswers } = await import('./revision.svelte.ts');

const DROPPED = '[dropped] The connection was dropped.';
let dispose: (() => void)[] = [];

/** A connection whose tries are answered by hand: `tries[n].ok()` / `.fail(error)`. */
function make(autoReconnect = false) {
  const statuses: string[] = [];
  const tries: { ok: () => void; fail: (e: unknown) => void }[] = [];
  let conn!: InstanceType<typeof Connection>;
  dispose.push($root(() => {
    conn = new Connection((s: string) => statuses.push(s), () => new Promise<void>((ok, fail) => tries.push({ ok, fail })));
  }));
  flushSync();
  conn.autoReconnect = autoReconnect;
  return { conn, tries, statuses };
}
const { effect_root: $root } = await import('svelte/internal/client' as string);

const open = async (c: ReturnType<typeof make>) => {
  c.conn.connect();
  c.tries.at(-1)!.ok();
  await settle();
};
const pass = (seconds: number) => { for (let i = 0; i < seconds; i++) mock.timers.tick(1000); };

beforeEach(() => {
  mock.timers.enable({ apis: ['setInterval', 'Date'] });
  backend.calls.length = 0;
  appLock.on = false;
});
afterEach(() => {
  dispose.forEach((d) => d());
  dispose = [];
  mock.timers.reset();
});

test('a dropped connection is made again, only if the host asks for it', async () => {
  for (const auto of [true, false]) {
    const c = make(auto);
    await open(c);
    c.conn.closed(DROPPED);
    assert.equal(c.conn.stage, auto ? 'retry' : 'closed');
    assert.equal(c.conn.message, 'The connection was dropped.');
    pass(5);
    assert.equal(c.tries.length, auto ? 2 : 1);
  }
});

test('an ending that is not a drop stays closed', async () => {
  const c = make(true);
  await open(c);
  c.conn.closed('The server ended the session.');
  assert.equal(c.conn.stage, 'closed');
  pass(120);
  assert.equal(c.tries.length, 1);
});

test('a failed automatic try waits for the next; a failed one by hand does not', async () => {
  const c = make(true);
  await open(c);
  c.conn.closed(DROPPED);
  pass(5);
  c.tries[1].fail('refused');
  await settle();
  assert.equal(c.conn.stage, 'retry');
  assert.equal(c.conn.countdown, 10);
  c.conn.reconnect();
  c.tries[2].fail('refused');
  await settle();
  assert.equal(c.conn.stage, 'error');
  assert.equal(c.conn.message, 'refused');
  pass(120);
  assert.equal(c.tries.length, 3);
});

test('a server that lets in and drops at once gets longer waits; a lasting connection starts over', async () => {
  const c = make(true);
  await open(c);
  for (const wait of [5, 10, 20]) {
    c.conn.closed(DROPPED);
    assert.equal(c.conn.countdown, wait);
    pass(wait);
    c.tries.at(-1)!.ok();
    await settle();
    assert.equal(c.conn.stage, 'open');
  }
  pass(60);
  c.conn.closed(DROPPED);
  assert.equal(c.conn.countdown, 5);
});

test('no try while locked; one as soon as unlocked', async () => {
  const c = make(true);
  await open(c);
  c.conn.closed(DROPPED);
  appLock.on = true;
  pass(60);
  assert.equal(c.tries.length, 1);
  appLock.on = false;
  pass(1);
  assert.equal(c.tries.length, 2);
});

test('the network is back: the try is made at once', async () => {
  const c = make(true);
  await open(c);
  c.conn.closed(DROPPED);
  window.dispatchEvent(new Event('online'));
  assert.equal(c.tries.length, 2);
});

test('"do not connect again" stops the countdown', async () => {
  const c = make(true);
  await open(c);
  c.conn.closed(DROPPED);
  c.conn.stopRetrying();
  pass(60);
  assert.equal(c.conn.stage, 'closed');
  assert.equal(c.tries.length, 1);
});

test('only the newest try speaks, and an end before its answer stays', async () => {
  const c = make();
  c.conn.connect();
  c.conn.connect();
  c.tries[0].fail('old');
  await settle();
  assert.equal(c.conn.stage, 'connecting');
  c.conn.closed('gone');
  c.tries[1].ok();
  await settle();
  assert.equal(c.conn.stage, 'closed');
});

test('errors lead to their question; answers go with the next try and are dropped once used', async () => {
  const c = make();
  c.conn.connect();
  c.tries[0].fail({ kind: 'unknownHostKey', hostId: 'h', fingerprint: 'fp' });
  await settle();
  assert.equal(c.conn.stage, 'trust');
  assert.equal(c.statuses.at(-1), 'waiting');
  c.conn.trustAndRetry();
  assert.deepEqual(c.conn.trust, { h: 'fp' });
  c.tries[1].fail({ kind: 'authFailed', hostId: 'h' });
  await settle();
  assert.equal(c.conn.stage, 'password');
  c.conn.passwordAndRetry('pw');
  assert.deepEqual(c.conn.trust, { h: 'fp' });
  c.tries[2].ok();
  await settle();
  assert.equal(c.conn.stage, 'open');
  assert.deepEqual([c.conn.trust, c.conn.passwords], [{}, {}]);
});

test('a typed login is saved after a good connect, the password only if the server checked it', async () => {
  for (const checked of [true, false]) {
    backend.calls.length = 0;
    const c = make();
    c.conn.connect();
    c.tries[0].fail({ kind: 'needUser', hostId: 'h' });
    await settle();
    c.conn.loginAndRetry('bob', 'pw', true);
    assert.deepEqual(called(), []);
    c.conn.passwordUsed = checked ? ['h'] : [];
    c.tries[1].ok();
    await settle();
    const [cmd, args] = backend.calls.at(-1)!;
    assert.equal(cmd, 'node_save_login');
    assert.equal(args.password?.value ?? null, checked ? 'pw' : null);
  }
});

test('a lock or an edit drops what was typed', async () => {
  const c = make();
  c.conn.connect();
  c.tries[0].fail({ kind: 'needUser', hostId: 'h' });
  await settle();
  c.conn.loginAndRetry('bob', 'pw', true);
  const before = answersRevision.n;
  forgetAnswers();
  assert.equal(answersRevision.n, before + 1);
  flushSync();
  assert.deepEqual([c.conn.users, c.conn.passwords, c.conn.saving], [{}, {}, false]);
});

test('a closed tab cancels its connect and tells no one any more', async () => {
  const c = make(true);
  c.conn.connect();
  c.conn.wipe();
  assert.deepEqual(called(), ['session_cancel']);
  const told = c.statuses.length;
  c.tries[0].fail('late');
  await settle();
  c.conn.retryNow();
  assert.equal(c.statuses.length, told);
  assert.equal(c.tries.length, 1);
});
