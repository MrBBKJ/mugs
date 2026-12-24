import assert from 'node:assert/strict';
import test from 'node:test';
import { maySpread, typingElsewhere } from './focus.ts';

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

test('a desktop spreads by itself only with the keyboard and nothing else asking for it', () => {
  const view = { contains: () => false, closest: () => null } as unknown as Element;
  const may = (keyboard = true, focused = true, dialog = false, el: object | null = null) => maySpread(keyboard, view, {
    hasFocus: () => focused,
    querySelector: () => (dialog ? {} : null) as Element | null,
    activeElement: el && ({ closest: () => null, ...el } as unknown as Element),
  });
  assert.ok(may());
  assert.ok(may(true, true, false, { tagName: 'BUTTON' }));
  assert.ok(!may(false));
  assert.ok(!may(true, false));
  assert.ok(!may(true, true, true));
  assert.ok(!may(true, true, false, { tagName: 'INPUT' }));
  assert.ok(may(true, true, false, { tagName: 'TEXTAREA', checkVisibility: () => false }), 'left in a hidden tab');
  const slot = {};
  const inSlot = { contains: () => false, closest: () => slot } as unknown as Element;
  assert.ok(!maySpread(true, inSlot, {
    hasFocus: () => true,
    querySelector: () => null,
    activeElement: { tagName: 'BUTTON', closest: () => ({ closest: () => slot }) } as unknown as Element,
  }), 'its own notes');
});
