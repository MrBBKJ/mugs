// Hosts connected to lately and the tabs open last time, for the start screen. Kept on this computer only (window
// storage, host ids and times, no names or addresses), never in the hosts file.
import { locale, t } from './i18n.ts';

export interface Recent { id: string; at: number }

const KEY = 'recent';
const MAX = 8;

/** The list, newest first (only well-formed entries). */
export function recentHosts(): Recent[] {
  try {
    const list = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    if (!Array.isArray(list)) return [];
    return list
      .filter((r): r is Recent => typeof r?.id === 'string' && r.id.length <= 64 && Number.isFinite(r?.at))
      .slice(0, MAX);
  } catch {
    return [];
  }
}

/** `id` was connected to now: first in the list, once. */
export function remember(id: string, now = Date.now()) {
  const list = [{ id, at: now }, ...recentHosts().filter((r) => r.id !== id)].slice(0, MAX);
  try {
    localStorage.setItem(KEY, JSON.stringify(list));
  } catch {
    // private window: not remembered
  }
}

/** "dziś, 14:12", "wczoraj, 09:05" or "28 listopada". */
export function when(at: number, now = Date.now()): string {
  const d = new Date(at);
  const day = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const days = Math.round((day(new Date(now)) - day(d)) / 86_400_000);
  const time = d.toLocaleTimeString(locale(), { hour: '2-digit', minute: '2-digit' });
  if (days === 0) return t('main.today', { time });
  if (days === 1) return t('main.yesterday', { time });
  return d.toLocaleDateString(locale(), { day: 'numeric', month: 'long' });
}

/** "dzisiaj", "wczoraj", "3 dni temu"; a date after a month. */
export function ago(at: number, now = Date.now()): string {
  const day = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const days = Math.round((day(new Date(now)) - day(new Date(at))) / 86_400_000);
  if (days > 30) return new Date(at).toLocaleDateString(locale(), { day: 'numeric', month: 'long' });
  return new Intl.RelativeTimeFormat(locale(), { numeric: 'auto' }).format(-days, 'day');
}

const LAST = 'lastTabs';

/** Hosts of the tabs open last time (to offer opening them again), in tab order. */
export function lastTabs(): string[] {
  try {
    const list = JSON.parse(localStorage.getItem(LAST) ?? '[]');
    if (!Array.isArray(list)) return [];
    return list.filter((h): h is string => typeof h === 'string' && h.length <= 64).slice(0, 16);
  } catch {
    return [];
  }
}

/** The tabs open now (host ids), for next time. */
export function rememberTabs(hosts: string[]) {
  try {
    localStorage.setItem(LAST, JSON.stringify(hosts.slice(0, 16)));
  } catch {
    // private window: not remembered
  }
}
