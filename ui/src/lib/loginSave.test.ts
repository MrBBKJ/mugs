import assert from 'node:assert/strict';
import test from 'node:test';
import { dropPassword, forget, remember, takeAll, type PendingSave } from './loginSave.ts';

test('user name and password of one host are merged, empty fields change nothing', () => {
  const p: PendingSave = {};
  remember(p, 'h1', { username: 'admin' });
  remember(p, 'h1', { password: 'x', username: '' });
  assert.deepEqual(takeAll(p, ['h1', 'a']), [{ hostId: 'h1', username: 'admin', password: 'x' }]);
});

test('a refused password is dropped, the rest is kept', () => {
  const p: PendingSave = {};
  remember(p, 'h1', { username: 'admin', password: 'bad' });
  dropPassword(p, 'h1');
  assert.deepEqual(takeAll(p, ['h1', 'a']), [{ hostId: 'h1', username: 'admin', password: null }]);
});

test('taking forgets everything; a host with nothing to save is skipped', () => {
  const p: PendingSave = {};
  remember(p, 'a', { password: 'x' });
  remember(p, 'b', {});
  dropPassword(p, 'a');
  assert.deepEqual(takeAll(p, ['h1', 'a']), []);
  assert.deepEqual(p, {});
});

test('unticking the box forgets the host', () => {
  const p: PendingSave = {};
  remember(p, 'h1', { username: 'admin', password: 'x' });
  dropPassword(p, 'h1');
  forget(p, 'h1');
  assert.deepEqual(takeAll(p, ['h1', 'a']), []);
});

test('a password the server never checked (a key logged in) is not saved, the user name is', () => {
  const p: PendingSave = {};
  remember(p, 'h1', { username: 'admin', password: 'typed' });
  remember(p, 'h2', { password: 'typed' });
  assert.deepEqual(takeAll(p, ['other']), [{ hostId: 'h1', username: 'admin', password: null }]);
  remember(p, 'h2', { password: 'checked' });
  assert.deepEqual(takeAll(p, ['h2']), [{ hostId: 'h2', username: null, password: 'checked' }]);
});
