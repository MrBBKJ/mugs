// This window's settings as they travel in an export file, and back.
import { language } from './language.svelte';
import { NOTIFY_DEFAULTS, QUIET_CHOICES, notifyPrefs, setNotifyPrefs } from './notify';
import { pasting } from './pasting.svelte';
import { pickPrefs, prefChanges } from './prefKeys';
import { LANGS } from './i18n';
import { defaultKeys, shortcuts } from './shortcuts.svelte';
import { THEMES, reloadTheme, theme } from './theme.svelte';

export function collectPrefs(): Record<string, string> {
  return {
    theme: JSON.stringify({ name: theme.name, custom: theme.custom }),
    shortcuts: JSON.stringify(shortcuts.changed()),
    language: language.pref,
    notify: JSON.stringify(notifyPrefs()),
    terminalPaste: pasting.ask ? 'ask' : 'now',
  };
}

/** From a file: each goes through the same reading as what this window saved itself, which
 *  drops what it does not know, and is saved again as read. */
export function applyPrefs(from: Record<string, unknown>) {
  try {
    for (const [k, v] of pickPrefs(from, pasting.ask)) localStorage.setItem(k, v);
  } catch {
    return; // no storage: nothing to take them from
  }
  reloadTheme();
  shortcuts.reload();
  language.reload();
  setNotifyPrefs(notifyPrefs());
  pasting.reload();
}

/** What `applyPrefs(from)` would change here. */
export function changedPrefs(from: Record<string, unknown>) {
  return prefChanges(
    { theme, shortcuts: shortcuts.keys, language: language.pref, notify: notifyPrefs(), terminalPaste: pasting.ask ? 'ask' : 'now' },
    from,
    { themes: THEMES.map((x) => x.id), shortcuts: defaultKeys(), langs: LANGS, notify: NOTIFY_DEFAULTS, quiet: QUIET_CHOICES },
  );
}
