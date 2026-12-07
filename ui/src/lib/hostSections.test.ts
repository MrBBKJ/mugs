// Run with `npm run test:ui`.
import assert from 'node:assert/strict';
import test from 'node:test';
import { groupOf, keepSection, sectionsFor } from './hostSections.ts';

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
