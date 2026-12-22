// SSH user certificates: how long they still last, said in the form and on the tab.
import { locale, t } from './i18n.ts';

/** Below this many seconds left the tab warns. */
export const CERT_SOON = 3600;

/** "in 3 days", "in 42 minutes", "2 hours ago" (`until` and `now`: Unix seconds). */
export function left(until: number, now: number): string {
  const s = until - now;
  const a = Math.abs(s);
  const [size, unit] = a >= 172800 ? [86400, 'day'] as const : a >= 7200 ? [3600, 'hour'] as const : [60, 'minute'] as const;
  return new Intl.RelativeTimeFormat(locale()).format((s < 0 ? -1 : 1) * Math.max(1, Math.floor(a / size)), unit);
}

/** The warning for the certificate a session logged in with; '' while there is nothing to say. */
export function certWarning(until: number | null | undefined, now: number): string {
  if (until == null || until - now >= CERT_SOON) return '';
  return until <= now ? t('main.cert.expired') : t('main.cert.soon', { when: left(until, now) });
}
