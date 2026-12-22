// The language the program speaks, chosen in Settings → Program (this computer only, like the theme).
import { LANGS, systemLang, useLanguage, type Lang } from './i18n.ts';
import { api } from './api';

export type LangPref = 'system' | Lang;
const STORE = 'language';

function saved(): LangPref {
  try {
    const v = localStorage.getItem(STORE);
    return v === 'system' || LANGS.includes(v as Lang) ? (v as LangPref) : 'system';
  } catch {
    return 'system';
  }
}

class Language {
  pref = $state<LangPref>(saved());
  lang = $derived<Lang>(this.pref === 'system' ? systemLang() : this.pref);

  /** The saved choice again, after an import wrote it. */
  reload() {
    this.set(saved());
  }

  set(p: LangPref) {
    this.pref = p;
    try {
      localStorage.setItem(STORE, p);
    } catch {
      // No storage: the choice lasts until the program closes.
    }
  }
}

export const language = new Language();
useLanguage(language);
$effect.root(() => {
  $effect(() => {
    document.documentElement.lang = language.lang;
    // The backend's messages (errors, notices) in the same language.
    api.setLanguage(language.lang).catch(() => {});
  });
});
