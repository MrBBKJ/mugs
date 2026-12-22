/** The page's own settings (`localStorage`) that travel in an export file (`export.rs` has the same list). */
export const PREF_KEYS = ['theme', 'shortcuts', 'language', 'notify', 'terminalPaste'] as const;

/** Only those, only as strings, no longer than the backend takes. `asks`: pasting asks here, and a
 *  file must not turn that off. */
export function pickPrefs(from: Record<string, unknown>, asks: boolean): [string, string][] {
  return PREF_KEYS.flatMap((k): [string, string][] => {
    const v = from[k];
    if (asks && k === 'terminalPaste' && v === 'now') return [];
    return typeof v === 'string' && v.length <= 8192 ? [[k, v]] : [];
  });
}
