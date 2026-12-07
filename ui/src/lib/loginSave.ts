/** "Zapisz w hoście": what the user typed and asked to keep, per host id, until the login is known to work. */
export type PendingSave = Record<string, { username?: string; password?: string }>;

/** Remembers `patch` for a host; an empty field leaves what was there. */
export function remember(p: PendingSave, hostId: string, patch: { username?: string; password?: string }) {
  const cur = (p[hostId] ??= {});
  if (patch.username) cur.username = patch.username;
  if (patch.password) cur.password = patch.password;
}

/** The server refused the password that was tried: it is never saved (the user name stays until the login works). */
export function dropPassword(p: PendingSave, hostId: string) {
  if (p[hostId]) delete p[hostId].password;
}

/** "Zapisz w hoście" unticked in a later window: nothing about the host is saved. */
export function forget(p: PendingSave, hostId: string) {
  delete p[hostId];
}

/** What to save after a successful connect (and forget it). `passwordUsed`: hosts whose server checked the
 * password (`Opened.passwordUsed`); any other typed password was never checked (a key logged in) and is not saved. */
export function takeAll(p: PendingSave, passwordUsed: string[]): { hostId: string; username: string | null; password: string | null }[] {
  const out = Object.entries(p)
    .map(([hostId, v]) => ({ hostId, username: v.username ?? null, password: passwordUsed.includes(hostId) ? (v.password ?? null) : null }))
    .filter((l) => l.username || l.password);
  for (const k of Object.keys(p)) delete p[k];
  return out;
}
