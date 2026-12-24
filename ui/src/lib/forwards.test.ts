// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { exposed, formatForwards, parseForwards, validDest, validSocks, validSource } from './forwards.ts';

test('rules read and written as ssh writes them', () => {
  const text = '-L 8080:db.internal:5432\n\n-R0.0.0.0:9000:localhost:3000\n-L [::1]:2222:[fe80::1]:22';
  const rules = parseForwards(text);
  assert.deepEqual(rules, [
    { remote: false, src: '8080', dest: 'db.internal:5432' },
    { remote: true, src: '0.0.0.0:9000', dest: 'localhost:3000' },
    { remote: false, src: '[::1]:2222', dest: '[fe80::1]:22' },
  ]);
  assert.equal(formatForwards(rules), '-L 8080:db.internal:5432\n-R 0.0.0.0:9000:localhost:3000\n-L [::1]:2222:[fe80::1]:22');
});

test('source is [address:]port, destination host:port', () => {
  for (const ok of ['8080', '*:8080', 'localhost:8080', '127.0.0.1:22', '[::1]:22']) assert.ok(validSource(ok), ok);
  for (const bad of ['', '0', '08080', '+8080', '70000', 'db', 'a b:22', '8080:db:22', '[*]:80', '[db]:80', '0:80', '0x0:80', '127.1:80', 'lan.example.com:80', '[1:2]:80']) assert.ok(!validSource(bad), bad);
  for (const ok of ['db:5432', 'db1:5432', '1.db-2.example.com.:80', '10.0.0.5:80', 'localhost:80', '[fe80::1]:22']) assert.ok(validDest(ok), ok);
  for (const bad of ['', 'db', '5432', 'db:0', 'db:99999', '*:80', '0:22', '2130706433:22', '0x7F000001:22', '127.0.0.01:22', '127.1.:22', '.:22', '[a:b]:22', '[:1]:22']) assert.ok(!validDest(bad), bad);
});

test('a SOCKS rule listens on loopback only', () => {
  const rules = parseForwards('-D1080\n-D localhost:1081\n-D [::1]:1082\n-D 127.0.0.2:1083\n-D [0:0:0:0:0:0:0:1]:1084');
  assert.ok(rules.every((r) => !r.raw && !r.remote && r.dest === ''));
  assert.equal(formatForwards(rules.slice(0, 3)), '-D 1080\n-D localhost:1081\n-D [::1]:1082');
  for (const bad of ['0.0.0.0:1080', '*:1080', '[::]:1080', '[::ffff:127.0.0.1]:1080', '10.0.0.1:1080', '1080:', 'db:1080', '1080:db:80', '0']) {
    assert.ok(!validSocks(bad), bad);
    assert.equal(parseForwards(`-D ${bad}`)[0].raw, `-D ${bad}`, bad);
  }
});

test('a port open to the network is told from a local one', () => {
  for (const s of ['8080', 'localhost:8080', '127.0.0.1:8080', '[::1]:8080']) assert.ok(!exposed(s), s);
  for (const s of ['*:8080', '0.0.0.0:8080', '192.168.1.5:8080', '[::]:8080']) assert.ok(exposed(s), s);
});

test('a line the form does not understand stays visible and is written back as it was', () => {
  const text = '-L [*]:8080:intranet:80\n-L 8080:db:5432';
  const rules = parseForwards(text);
  assert.deepEqual(rules[0], { remote: false, src: '', dest: '', raw: '-L [*]:8080:intranet:80' });
  assert.equal(formatForwards(rules), text);
});
