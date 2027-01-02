// Run with `npm run test:ui` (Node's own test runner, types stripped by Node).
import assert from 'node:assert/strict';
import test from 'node:test';
import {
  applyUdk, bytesPreview, deviceAttributes, fits, fontFor, formatSend, keyLabel, matches, MAX_FONT, MIN_FONT,
  clearsScreen, endLine, intoHistory, localStamp, SESSION_END, osc7Path, parseSend, SCHEMES, UDK_MAX_BYTES, vtKeyBytes, xtermTheme, opensLink,
} from './vt.ts';

// A typical monospace cell at 14 px.
const cell = { width: 8.4, height: 17 };
const scaled = (size: number) => ({ width: (cell.width * size) / 14, height: (cell.height * size) / 14 });

test('80x24 and 132x24 fit the window at the largest half-pixel font', () => {
  for (const [w, h, cols, rows] of [[1000, 600, 80, 24], [1000, 600, 132, 24], [640, 900, 80, 24], [1920, 1000, 132, 50]]) {
    const size = fontFor(w, h, cols, rows, cell, 14, MAX_FONT);
    assert.ok(fits(w, h, cols, rows, scaled(size)), `${cols}x${rows} in ${w}x${h} at ${size}`);
    assert.ok(!fits(w, h, cols, rows, scaled(size + 0.5)) || size === MAX_FONT, `${size} is the largest`);
    assert.equal(size * 2, Math.round(size * 2));
  }
});

test('the width alone decides when rows follow the window; bounds hold', () => {
  assert.equal(fontFor(1109, 100, 132, null, cell, 14, 14), 14);
  assert.equal(fontFor(500, 100, 132, null, cell, 14, 14), 6.0);
  assert.equal(fontFor(5000, 5000, 80, 24, cell, 14, MAX_FONT), MAX_FONT);
  assert.equal(fontFor(10, 10, 132, 24, cell, 14, MAX_FONT), MIN_FONT);
  // Measured at another size: same answer.
  assert.equal(fontFor(1000, 600, 80, 24, scaled(20), 20, MAX_FONT), fontFor(1000, 600, 80, 24, cell, 14, MAX_FONT));
});

test('VT220 and VT320 answer the device attributes query as their class', () => {
  assert.equal(deviceAttributes('vt220'), '\x1b[?62;1;6;9c');
  assert.equal(deviceAttributes('VT220'), '\x1b[?62;1;6;9c');
  assert.equal(deviceAttributes('vt320'), '\x1b[?63;1;6;9c');
  assert.equal(deviceAttributes('vt102'), '\x1b[?6c');
  assert.equal(deviceAttributes('vt420'), '\x1b[?64;1;6;9c');
  assert.equal(deviceAttributes('vt525'), '\x1b[?65;1;6;9c');
  for (const t of ['xterm-256color', 'XTERM', 'vt100', 'aixterm', null]) assert.equal(deviceAttributes(t), null);
});

const normal = { appCursor: false, appKeypad: false };
const app = { appCursor: true, appKeypad: true };
const none = new Map<number, string>();

test('terminal keys send VT220 sequences and follow the modes the server set', () => {
  assert.equal(vtKeyBytes('pf1', normal, none), '\x1bOP');
  assert.equal(vtKeyBytes('f6', normal, none), '\x1b[17~');
  assert.equal(vtKeyBytes('f11', normal, none), '\x1b[23~');
  assert.equal(vtKeyBytes('f20', normal, none), '\x1b[34~');
  assert.equal(vtKeyBytes('help', normal, none), '\x1b[28~');
  assert.equal(vtKeyBytes('find', normal, none), '\x1b[1~');
  assert.equal(vtKeyBytes('next', normal, none), '\x1b[6~');
  assert.equal(vtKeyBytes('up', normal, none), '\x1b[A');
  assert.equal(vtKeyBytes('up', app, none), '\x1bOA');
  assert.equal(vtKeyBytes('kp-7', normal, none), '7');
  assert.equal(vtKeyBytes('kp-7', app, none), '\x1bOw');
  assert.equal(vtKeyBytes('kp-enter', normal, none), '\r');
  assert.equal(vtKeyBytes('kp-enter', app, none), '\x1bOM');
  assert.equal(vtKeyBytes('kp-comma', app, none), '\x1bOl');
  assert.equal(vtKeyBytes('udk-f6', normal, none), '', 'unprogrammed: nothing');
  assert.equal(vtKeyBytes('udk-f6', normal, new Map([[6, 'ls\r']])), 'ls\r');
  assert.equal(vtKeyBytes('udk-f5', normal, none), null);
  assert.equal(vtKeyBytes('rm -rf', normal, none), null);
});

test('send strings: escapes in, the same escapes out', () => {
  assert.equal(parseSend('\\e[001q'), '\x1b[001q');
  assert.equal(parseSend('^C^[^?^@'), '\x03\x1b\x7f\x00');
  assert.equal(parseSend('a\\x41\\t\\r\\n\\\\\\^'), 'aA\t\r\n\\^');
  assert.equal(parseSend('x^'), 'x^', 'a trailing caret is itself');
  for (const bad of ['\\', '\\q', '\\x8f', '\\x4', '^1']) assert.throws(() => parseSend(bad), String(bad));
  for (const t of ['\x1b[A', 'ls -l\r', 'a^b\\c\x01\x7f\t']) assert.equal(parseSend(formatSend(t)), t);
  assert.equal(formatSend('\x1bOP\r'), '\\eOP\\r');
  assert.equal(bytesPreview('\x1b[Aż'), '1b 5b 41 c5 bc');
});

test('bindings match the physical key and exactly these modifiers', () => {
  const b = { key: 'F1', shift: true, action: { kind: 'nothing' as const } };
  const ev = (o: Partial<KeyboardEvent>) => ({ code: 'F1', ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...o }) as KeyboardEvent;
  assert.ok(matches(b, ev({ shiftKey: true })));
  assert.ok(!matches(b, ev({})));
  assert.ok(!matches(b, ev({ shiftKey: true, ctrlKey: true })));
  const altGr = { key: 'BracketLeft', ctrl: true, alt: true, action: { kind: 'nothing' as const } };
  const pressed = ev({ code: 'BracketLeft', ctrlKey: true, altKey: true });
  assert.ok(matches(altGr, pressed, false));
  assert.ok(!matches(altGr, { ...pressed, key: '[', getModifierState: (k: string) => k === 'AltGraph' } as KeyboardEvent, false), 'AltGr types a character');
  assert.equal(keyLabel({ key: 'KeyQ', ctrl: true, alt: true }), 'Ctrl+Alt+Q');
  assert.equal(keyLabel({ key: 'Numpad7' }), 'Num 7');
  assert.equal(keyLabel({ key: 'KeyQ', ctrl: true, alt: true }, true), '⌃⌥Q');
  assert.equal(keyLabel({ key: 'F1', shift: true, meta: true }, true), '⇧⌘ F1');
});

test('DECUDK: keys are programmed within the limit, then locked', () => {
  let s = { keys: new Map<number, string>(), locked: false };
  s = applyUdk(s, [1, 1], '17/6c730d;23/7077640d');
  assert.equal(s.keys.get(6), 'ls\r');
  assert.equal(s.keys.get(11), 'pwd\r');
  assert.equal(s.locked, false);
  s = applyUdk(s, [1, 1], '18/41');
  assert.deepEqual([...s.keys.keys()].sort((a, b) => a - b), [6, 7, 11], 'Pc=1 keeps the others');
  const cleared = applyUdk(s, [0, 1], '19/42');
  assert.deepEqual([...cleared.keys.keys()], [8], 'Pc=0 clears first');
  assert.equal(applyUdk(s, [1, 1], '99/41'), s, 'unknown key: nothing changes');
  assert.equal(applyUdk(s, [1, 1], '17/4'), s, 'odd hex: nothing changes');
  assert.equal(applyUdk(s, [1, 1], '17/' + '41'.repeat(UDK_MAX_BYTES)), s, 'over the limit: nothing changes');
  assert.equal(applyUdk(s, [1, 1], '17/41;'.repeat(100_000)), s, 'a huge definition is not even parsed');
  const locked = applyUdk(s, [], '17/41');
  assert.equal(locked.locked, true);
  assert.equal(applyUdk(locked, [0, 1], '17/42'), locked, 'locked keys stay');
});

test('every colour scheme has 16 ANSI colours and becomes an xterm theme', () => {
  for (const [name, p] of Object.entries(SCHEMES)) {
    assert.equal(p.ansi.length, 16, name);
    for (const c of [p.background, p.foreground, p.cursor, p.selection, ...p.ansi]) assert.match(c, /^#[0-9a-f]{6}$/, name);
  }
  const t = xtermTheme({ scheme: 'vt' });
  assert.equal(t.background, '#000000');
  assert.equal(t.brightWhite, '#ffffff');
  assert.equal(t.red, '#cd0000');
});

test('keyboard pictures: no key twice, no overlaps, every VT key is a real terminal key', async () => {
  const { PC, vtKeyboard } = await import('./keyboards.ts');
  const { SCANCODES } = await import('./scancodes.ts');
  const overlap = (a: { x: number; y: number; w: number; h: number }, b: typeof a) =>
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
  for (const caps of [PC, vtKeyboard(false), vtKeyboard(true)]) {
    assert.equal(new Set(caps.map((c) => c.id)).size, caps.length);
    caps.forEach((a, i) => caps.slice(i + 1).forEach((b) => assert.ok(!overlap(a, b), `${a.id} / ${b.id}`)));
  }
  assert.equal(PC.length, 104);
  // Pause is a multi-byte sequence in RDP, not a scancode (the RDP view does not send it).
  for (const c of PC) if (c.id !== 'Pause') assert.ok(SCANCODES[c.id] !== undefined, `${c.id} has a scancode (RDP)`);
  const udk = new Map([[6, 'x']]);
  const shown = new Set([...vtKeyboard(false), ...vtKeyboard(true)].map((c) => c.id));
  for (const id of shown) assert.notEqual(vtKeyBytes(id, normal, udk), null, id);
  // Every terminal key is on the picture (F15 and F16 as Help and Do).
  const all = ['help', 'do', 'find', 'insert-here', 'remove', 'select', 'prev', 'next', 'up', 'down', 'left', 'right',
    'backspace', 'tab', 'return', 'escape', 'kp-minus', 'kp-comma', 'kp-period', 'kp-enter',
    ...[1, 2, 3, 4].map((n) => `pf${n}`), ...Array.from({ length: 10 }, (_, d) => `kp-${d}`),
    ...[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 17, 18, 19, 20].map((n) => `f${n}`),
    ...[6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20].map((n) => `udk-f${n}`)];
  for (const id of all) assert.ok(shown.has(id), id);
});

test('C1 and invisible characters are written out and read back', () => {
  const text = 'a\u009b\u202e\u200b\u2028\u{e0041}ż';
  assert.equal(formatSend(text), 'a\\u{9B}\\u{202E}\\u{200B}\\u{2028}\\u{E0041}ż');
  assert.equal(parseSend(formatSend(text)), text);
  for (const bad of ['\\u', '\\u{}', '\\u{110000}', '\\u{D800}', '\\u{41', '\\u41']) assert.throws(() => parseSend(bad), bad);
});

test('OSC 7 gives only a plain absolute folder', () => {
  const read = (d: string) => { const p = osc7Path(d); return p === null ? null : Buffer.from(p, 'base64').toString(); };
  assert.equal(read('file://web-1/srv/a%20b'), '/srv/a b');
  assert.equal(read('file:///za%C5%BC%C3%B3%C5%82%C4%87/100%'), '/zażółć/100%');
  for (const bad of ['', 'file://host', 'http://host/a', 'kitty-shell-cwd://h/a', '/srv', 'file:///a%0ab', 'file:///a%00', 'file:///a%1b[0m', 'file:///a%C2%9B', 'file:///' + 'a'.repeat(4096)])
    assert.equal(osc7Path(bad), null, JSON.stringify(bad.slice(0, 40)));
});

test('the end of a session: nothing that answers or erases, a dated line under the text', () => {
  // CAN first; no query (DA, DSR, ENQ), no erase and no reset of the whole terminal.
  assert.ok(SESSION_END.startsWith('\x18'));
  assert.doesNotMatch(SESSION_END, /\x1bc|\x05|\x1b\[[\d;?]*[cnJ]/);
  assert.equal(endLine(4, 'Rozłączono'), '\x1b[5;1H\r\n\x1b[0;7m Rozłączono \x1b[0m\r\n');
  assert.equal(localStamp(new Date(2026, 0, 2, 3, 4, 5)), '2026-01-02 03:04:05');
});

test('a clear at the next login is recognised; the old screen goes into the history first', () => {
  for (const s of ['\x1b[2J', 'a\x1bc', '\x1b[H\x1b[J', '\x1b[1;1H\x1b[0J']) assert.ok(clearsScreen(s), JSON.stringify(s));
  for (const s of ['\x1b[J', '\x1b[K$ ', 'text']) assert.ok(!clearsScreen(s), JSON.stringify(s));
  assert.equal(intoHistory(24, 2), '\x1b[24;1H\r\n\r\n\x1b[H');
});

test('a link opens only on Ctrl+click (Cmd on a Mac), and only http and https', () => {
  const click = (keys: Partial<{ button: number; ctrlKey: boolean; metaKey: boolean }>) => ({ button: 0, ctrlKey: false, metaKey: false, ...keys });
  const url = 'https://example.com/a?b=1&c=%20';
  assert.equal(opensLink(click({}), url, false), false);
  assert.equal(opensLink(click({ ctrlKey: true }), url, false), true);
  assert.equal(opensLink(click({ ctrlKey: true }), url, true), false);
  assert.equal(opensLink(click({ metaKey: true }), url, true), true);
  assert.equal(opensLink(click({ metaKey: true }), url, false), false);
  assert.equal(opensLink(click({ ctrlKey: true, button: 2 }), url, false), false);
  for (const bad of ['file:///etc/passwd', 'javascript:alert(1)', 'ssh://host']) assert.equal(opensLink(click({ ctrlKey: true }), bad, false), false, bad);
});
