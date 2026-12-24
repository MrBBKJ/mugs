// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { answering, consoleHost, consoleTarget, directTo, savedHost, sortVms, urlHint } from './proxmox.ts';

test('the suggested address names port 8006, IPv6 in brackets', () => {
  assert.equal(urlHint('pve'), 'https://pve:8006');
  assert.equal(urlHint('fd00::1'), 'https://[fd00::1]:8006');
  assert.equal(urlHint(null), 'https://host:8006');
});

const approve = { kind: 'approve', digest: 'd' };
const cert = { kind: 'unknownCert', fingerprint: 'f' };

test('each question is asked once and answered in the next call', async () => {
  const sent: object[] = [];
  const result = await answering(async (a) => {
    sent.push(a);
    if (!a.approve) throw approve;
    if (!a.trust) throw cert;
    return 7;
  }, async () => true);
  assert.equal(result, 7);
  assert.deepEqual(sent, [{}, { approve: 'd' }, { approve: 'd', trust: 'f' }]);
});

test('no stops; a repeated question and other errors are thrown', async () => {
  let calls = 0;
  const refuse = async () => { calls++; throw cert; };
  assert.equal(await answering(refuse, async () => false), undefined);
  assert.equal(calls, 1);
  await assert.rejects(answering(refuse, async () => true), (e) => e === cert);
  assert.equal(calls, 3);
  await assert.rejects(answering(async () => { throw 'x'; }, async () => true), (e) => e === 'x');
});

test('a console id keeps the whole name and is no host id', () => {
  const c = { host: '1f0e', vm: 100, type: 'qemu', name: 'a:b c' } as const;
  assert.deepEqual(consoleTarget(consoleHost(c)), c);
  assert.equal(consoleTarget('1f0e'), null);
  assert.equal(consoleTarget('local'), null);
});

test('the saved host is the one linked to this server and number', async () => {
  const links: Record<string, { proxmoxHost: string | null; vm: number | null }> = {
    a: { proxmoxHost: 'other', vm: 100 }, b: { proxmoxHost: 's', vm: 101 }, c: { proxmoxHost: 's', vm: 100 },
  };
  assert.equal(await savedHost(['a', 'b', 'c'], 's', 100, async (id) => links[id]), 'c');
  assert.equal(await savedHost(['a', 'b'], 's', 100, async (id) => links[id]), undefined);
});

test('machines by shown name, one row per number', () => {
  const vm = (n: number, name: string) => ({ vm: n, name, type: 'qemu' as const, node: 'pve', status: 'running' as const });
  assert.deepEqual(sortVms([vm(300, 'web10'), vm(200, ''), vm(101, 'web2'), vm(101, 'web2')]).map((v) => v.vm), [200, 101, 300]);
});

test('a machine opens its saved host, or else starts a new one', async () => {
  const calls = {
    proxmoxSettings: async (id: string) => ({ proxmoxHost: 'pve', vm: id === 'saved' ? 100 : 5 }),
    proxmoxAddresses: async () => ({ addresses: ['10.0.0.1'], reason: null }),
  };
  const vm = { vm: 100, name: 'web', type: 'qemu' as const, node: 'pve', status: 'running' as const };
  assert.equal(await directTo(calls, ['other', 'saved'], 'pve', vm, 'ssh', async () => false), 'saved');
  assert.deepEqual(await directTo(calls, [], 'pve', vm, 'rdp', async () => false),
    { name: 'web', protocol: 'rdp', proxmoxHost: 'pve', vm: 100, addresses: ['10.0.0.1'], reason: null });
});
