import assert from 'node:assert/strict';
import { test } from 'node:test';
import { localTarget, serialHost, SHELL_HOST } from './localHost.ts';

test('local tabs are told from host ids', () => {
  assert.deepEqual(localTarget(SHELL_HOST), { kind: 'shell' });
  assert.deepEqual(localTarget(serialHost('COM3', 9600)), { kind: 'serial', port: 'COM3', baud: 9600 });
  // A port name may hold colons (by-path links).
  assert.equal((localTarget(serialHost('/dev/serial/by-path/pci-0:1', 115200)) as { port: string }).port, '/dev/serial/by-path/pci-0:1');
  assert.equal(localTarget('8f0c1c2e-6f0a-4e55-9d0e-3c1f7b1a2b3c'), null);
});
