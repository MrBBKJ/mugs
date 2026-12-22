import assert from 'node:assert/strict';
import test from 'node:test';
import { certWarning, left } from './cert.ts';

test('a certificate warns only in its last hour and after it', () => {
  const now = 1_000_000;
  assert.equal(certWarning(null, now), '');
  assert.equal(certWarning(now + 3600, now), '');
  assert.equal(certWarning(now + 42 * 60, now), 'Certyfikat SSH wygasa za 42 minuty');
  assert.equal(certWarning(now - 1, now), 'Certyfikat SSH wygasł');
  assert.equal(left(now + 3 * 86400 + 5, now), 'za 3 dni');
  assert.equal(left(now - 3 * 3600, now), '3 godziny temu');
});
