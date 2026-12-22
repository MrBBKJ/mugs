// System notifications: which events tell the user, on this computer only.
import { api } from './api';

export interface NotifyPrefs {
  /** A connection that was open ended. */
  ended: boolean;
  /** A connect waits for an answer (password, server key). */
  waiting: boolean;
  /** The server rang the bell. */
  bell: boolean;
  /** A session the user watches went quiet (a long command finished). */
  quiet: boolean;
  /** How long without output counts as quiet. */
  quietSecs: number;
}

export const QUIET_CHOICES = [5, 10, 30, 60];

const KEY = 'notify';
const DEFAULTS: NotifyPrefs = { ended: true, waiting: true, bell: false, quiet: true, quietSecs: 10 };

export function notifyPrefs(): NotifyPrefs {
  try {
    const stored = JSON.parse(localStorage.getItem(KEY) ?? '{}');
    const out = { ...DEFAULTS };
    for (const k of ['ended', 'waiting', 'bell', 'quiet'] as const) if (typeof stored[k] === 'boolean') out[k] = stored[k];
    if (QUIET_CHOICES.includes(stored.quietSecs)) out.quietSecs = stored.quietSecs;
    return out;
  } catch {
    return { ...DEFAULTS };
  }
}

export function setNotifyPrefs(p: NotifyPrefs) {
  try {
    localStorage.setItem(KEY, JSON.stringify(p));
  } catch {
    // private window: not remembered
  }
}

/** Sent only if the user wants this kind, and (the backend checks) the window is not in front. */
export function tell(kind: 'ended' | 'waiting' | 'bell' | 'quiet', title: string, body: string) {
  if (notifyPrefs()[kind]) api.notify(title, body).catch(() => {});
}
