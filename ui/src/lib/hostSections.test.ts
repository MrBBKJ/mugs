// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { changedViews, foldsFor, groupOf, hasOwn } from './hostSections.ts';

test('each protocol has its own folded sections', () => {
  assert.deepEqual(foldsFor('ssh'), ['klucz', 'przez', 'terminal', 'polaczenie', 'folder']);
  assert.deepEqual(foldsFor('telnet'), ['przez', 'terminal', 'polaczenie', 'folder']);
  assert.deepEqual(foldsFor('rdp'), ['pulpit', 'zasoby', 'polaczenie', 'folder']);
  assert.deepEqual(foldsFor('vnc'), ['przez', 'pulpit', 'zasoby', 'polaczenie', 'folder']);
});

test('a section counts only the values it shows for the protocol', () => {
  const none = { encoding: null, keymap: null, sshCompression: null, appearance: { tabColor: null, fontSize: null } };
  for (const p of ['ssh', 'rdp', 'vnc'] as const) assert.equal(hasOwn('pulpit', p, none) || hasOwn('polaczenie', p, none), false);
  assert.equal(hasOwn('terminal', 'ssh', none), false);
  assert.equal(hasOwn('terminal', 'ssh', { ...none, appearance: { fontSize: 14 } }), true);
  assert.equal(hasOwn('pulpit', 'vnc', { ...none, keymap: 'x' }), false);
  assert.equal(hasOwn('pulpit', 'rdp', { ...none, keymap: 'x' }), true);
  assert.equal(hasOwn('pulpit', 'vnc', { ...none, appearance: { tabColor: 'red' } }), true);
  assert.equal(hasOwn('polaczenie', 'ssh', { ...none, sshCompression: false }), true);
  assert.equal(hasOwn('polaczenie', 'telnet', { ...none, sshCompression: false }), false);
  assert.equal(hasOwn('polaczenie', 'ssh', { ...none, loginCommands: 'uptime' }), true);
  // Windows' own RDP client hides reconnect and Kerberos.
  assert.equal(hasOwn('polaczenie', 'rdp', { ...none, autoReconnect: true }), true);
  assert.equal(hasOwn('polaczenie', 'rdp', { ...none, autoReconnect: true, kerberos: true }, false), false);
});

test('defaults groups: SSH and Telnet are one, RDP the other', () => {
  assert.equal(groupOf('telnet'), 'terminal');
  assert.equal(groupOf('rdp'), 'rdp');
  assert.equal(groupOf('vnc'), 'terminal');
});

test('each defaults tab is marked by its own fields; scrollback belongs to Terminal', () => {
  const was = { bell: null, sshKey: null, appearance: { fontSize: null, scrollback: null } };
  assert.deepEqual(changedViews(was, was), []);
  assert.deepEqual(changedViews(was, { ...was, appearance: { fontSize: null, scrollback: 5000 } }), ['terminal']);
  assert.deepEqual(changedViews(was, { ...was, appearance: { fontSize: 14, scrollback: null } }), ['wyglad']);
  assert.deepEqual(changedViews(was, { ...was, sshKey: 'k' }), ['ssh']);
});
