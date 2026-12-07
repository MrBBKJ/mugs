/** Svelte action: the field is invalid (blocks the form, shows the message) while `rule` returns
 *  a message for its value. For limits `maxlength`/`min`/`max` cannot say: the backend's. */
export function validate(node: HTMLInputElement | HTMLTextAreaElement, rule: (value: string) => string) {
  const check = () => node.setCustomValidity(rule(node.value));
  node.addEventListener('input', check);
  check();
  return {
    update(next: typeof rule) { rule = next; check(); },
    destroy() { node.removeEventListener('input', check); },
  };
}

/** The backend counts these limits in UTF-8 bytes; `maxlength` counts characters, and a Polish
 *  letter takes two bytes. */
export const maxBytes = (max: number) => (value: string) => {
  const n = new TextEncoder().encode(value).length;
  return n > max ? `Za długie: ${n} z ${max} bajtów (litery z ogonkami liczą się podwójnie).` : '';
};

/** Keepalive: empty (inherit), 0 (off) or 5–3600 seconds, as `model::check_keepalive`. */
export const keepaliveRule = (value: string) =>
  value === '' || value === '0' || (Number(value) >= 5 && Number(value) <= 3600)
    ? '' : 'Podtrzymanie połączenia: 0 (wyłączone) albo od 5 do 3600 sekund.';

/** The rule of `store::check_master_password` (a new master password; opening a file never checks it):
 *  at least 8 characters, an upper-case letter and a special character (not a letter, digit or
 *  space). Counted in characters like Rust's `chars()`; the Unicode classes match `char::is_uppercase`,
 *  `is_alphanumeric` and `is_whitespace`. `validate.test.ts` compares the numbers with store.rs. */
export const MIN_PASSWORD_CHARS = 8;
export function passwordChecks(p: string) {
  return {
    length: [...p].length >= MIN_PASSWORD_CHARS,
    upper: /\p{Uppercase}/u.test(p),
    special: /[^\p{Alphabetic}\p{N}\p{White_Space}]/u.test(p),
  };
}
export const passwordOk = (p: string) => Object.values(passwordChecks(p)).every(Boolean);
