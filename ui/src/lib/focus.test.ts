import assert from 'node:assert/strict';
import test from 'node:test';
import { typingElsewhere } from './focus.ts';

test('only a text field outside the view holds the focus against an automatic reconnect', () => {
  const inside = { tagName: 'INPUT' };
  const view = { contains: (n: unknown) => n === inside };
  assert.ok(typingElsewhere({ tagName: 'INPUT' }, view));
  assert.ok(typingElsewhere({ tagName: 'TEXTAREA' }, view));
  assert.ok(typingElsewhere({ tagName: 'DIV', isContentEditable: true }, view));
  assert.ok(!typingElsewhere(inside, view));
  assert.ok(!typingElsewhere({ tagName: 'BUTTON' }, view));
  assert.ok(!typingElsewhere(null, view));
});
