// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { changedViews, groupOf, keepSection, sectionsFor } from './hostSections.ts';

test('SSH and Telnet share sections; RDP has its own', () => {
  assert.deepEqual(sectionsFor('ssh').map((s) => s.id), ['ogolne', 'terminal', 'wyglad', 'zaawansowane']);
  assert.deepEqual(sectionsFor('telnet'), sectionsFor('ssh'));
  assert.deepEqual(sectionsFor('rdp').map((s) => s.id), ['ogolne', 'pulpit', 'zasoby', 'zaawansowane']);
});

test('a section the new protocol lacks falls back to the first', () => {
  assert.equal(keepSection('terminal', 'rdp'), 'ogolne');
  assert.equal(keepSection('pulpit', 'ssh'), 'ogolne');
  assert.equal(keepSection('zaawansowane', 'rdp'), 'zaawansowane');
});

test('defaults groups: SSH and Telnet are one, RDP the other', () => {
  assert.equal(groupOf('telnet'), 'terminal');
  assert.equal(groupOf('rdp'), 'rdp');
});

test('each defaults tab is marked by its own fields; scrollback belongs to Terminal', () => {
  const was = { bell: null, sshKey: null, appearance: { fontSize: null, scrollback: null } };
  assert.deepEqual(changedViews(was, was), []);
  assert.deepEqual(changedViews(was, { ...was, appearance: { fontSize: null, scrollback: 5000 } }), ['terminal']);
  assert.deepEqual(changedViews(was, { ...was, appearance: { fontSize: 14, scrollback: null } }), ['wyglad']);
  assert.deepEqual(changedViews(was, { ...was, sshKey: 'k' }), ['ssh']);
});

test('VNC has the clipboard in Resources', () => {
  assert.deepEqual(sectionsFor('vnc').map((s) => s.id), ['ogolne', 'zasoby', 'zaawansowane']);
  assert.equal(groupOf('vnc'), 'terminal');
});
