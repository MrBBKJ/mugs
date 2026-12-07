// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { splitAddress } from './address.ts';

test('user, host and port as ssh writes them', () => {
  assert.deepEqual(splitAddress('root@aix01:2222'), { address: 'aix01', user: 'root', port: 2222 });
  assert.deepEqual(splitAddress(' admin@10.0.0.5 '), { address: '10.0.0.5', user: 'admin' });
  assert.deepEqual(splitAddress('db.example.com:2200'), { address: 'db.example.com', port: 2200 });
});

test('a scheme sets the protocol; a Windows domain user stays whole', () => {
  assert.deepEqual(splitAddress('rdp://CORP\\admin@win01/'), { address: 'win01', user: 'CORP\\admin', protocol: 'rdp' });
  assert.deepEqual(splitAddress('telnet://router:23'), { address: 'router', port: 23, protocol: 'telnet' });
});

test('IPv6: bare is left alone, in brackets the port is split', () => {
  assert.equal(splitAddress('fe80::1'), null);
  assert.deepEqual(splitAddress('[fe80::1]:2222'), { address: 'fe80::1', port: 2222 });
  assert.deepEqual(splitAddress('root@[2001:db8::5]'), { address: '2001:db8::5', user: 'root' });
});

test('nothing to split or not an address', () => {
  assert.equal(splitAddress('aix01'), null);
  assert.equal(splitAddress('10.0.0.5'), null);
  assert.equal(splitAddress('host:99999'), null);
  assert.equal(splitAddress('@host'), null);
  assert.equal(splitAddress('root@a b'), null, 'a space in the host');
  assert.deepEqual(splitAddress('Jan Kowalski@win01'), { address: 'win01', user: 'Jan Kowalski' }, 'Windows names may have spaces');
});
