import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { MIN_PASSWORD_CHARS, passwordChecks, passwordOk } from './validate.ts';

test('master password rule: length, upper-case letter, special character', () => {
  assert.equal(passwordOk('Haslo-testowe-123!'), true);
  assert.equal(passwordOk('Ab1!xyz'), false); // 7 characters
  assert.equal(passwordOk('Ab1!xyzq'), true); // exactly 8
  assert.equal(passwordOk('haslo-testowe!'), false); // no upper-case
  assert.equal(passwordOk('Haslotestowe1'), false); // no special
  assert.equal(passwordOk('Hasło testowe'), false); // a space is not special
  assert.deepEqual(passwordChecks('Zażółć-gęślą'), { length: true, upper: true, special: true });
  assert.equal(passwordChecks('Łódź1234').length, true); // 8 characters, 12 bytes
  assert.equal(passwordChecks('Łódź123').length, false);
});

test('the same numbers and classes as the backend (store.rs)', () => {
  const rs = readFileSync(new URL('../../../crates/app/src/store.rs', import.meta.url), 'utf8');
  assert.equal(Number(/MIN_PASSWORD_CHARS: usize = (\d+)/.exec(rs)?.[1]), MIN_PASSWORD_CHARS);
  assert.match(rs, /any\(char::is_uppercase\)/);
  assert.match(rs, /any\(\|c\| !c\.is_alphanumeric\(\) && !c\.is_whitespace\(\)\)/);
});
