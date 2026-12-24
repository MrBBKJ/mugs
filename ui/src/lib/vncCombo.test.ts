import { test } from 'node:test';
import assert from 'node:assert/strict';
import { vncCombo } from './vncCombo.ts';

const told = (mac: boolean) => vncCombo('ctrlAltDel', mac).map((i) => (typeof i === 'object' && 'Key' in i ? `${i.Key.code}${i.Key.down ? '+' : '-'}` : ''));

test('Ctrl+Alt+Del: pressed in order, let go in reverse', () => {
  assert.deepEqual(told(false), ['ControlLeft+', 'AltLeft+', 'Delete+', 'Delete-', 'AltLeft-', 'ControlLeft-']);
});

test('on a Mac, Command stands for Alt', () => {
  assert.deepEqual(told(true), ['ControlLeft+', 'MetaLeft+', 'Delete+', 'Delete-', 'MetaLeft-', 'ControlLeft-']);
});
