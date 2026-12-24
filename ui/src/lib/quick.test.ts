import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parseQuick } from './quick.ts';

test('what the quick connect field takes', () => {
  assert.deepEqual(parseQuick(' root@10.0.0.5 '), { protocol: 'ssh', user: 'root', address: '10.0.0.5', port: null });
  assert.deepEqual(parseQuick('nas.local:2222'), { protocol: 'ssh', user: null, address: 'nas.local', port: 2222 });
  assert.deepEqual(parseQuick('telnet://router'), { protocol: 'telnet', user: null, address: 'router', port: null });
  assert.deepEqual(parseQuick('rdp://admin@win:3390'), { protocol: 'rdp', user: 'admin', address: 'win', port: 3390 });
  for (const bad of ['', 'two words', 'vnc://win', 'root@', 'ho/st', 'host:99999']) assert.equal(parseQuick(bad), null, bad);
});
