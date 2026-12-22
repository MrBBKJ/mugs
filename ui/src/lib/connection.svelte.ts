import { untrack } from 'svelte';
import { api, type OpenError } from './api';
import { dropPassword, forget, remember, spend, takeAll, type PendingSave } from './loginSave';
import { answersRevision } from './revision.svelte';
import { t } from './i18n';

export type Stage = 'connecting' | 'open' | 'closed' | 'retry' | 'trust' | 'confirm' | 'changed' | 'password' | 'passphrase' | 'user' | 'key' | 'error';

/** The backend's words, in either language, for a connection that went away by itself
 *  (`sessions::dropped()`). */
export const DROPPED = ['Połączenie zostało zerwane.', 'The connection was dropped.'];
/** Waits before each automatic reconnect, in seconds. */
const RETRY_AFTER = [5, 10, 20, 30, 60];
/** `waiting`: the program asks the user something (host key, password, user name). */
export type TabStatus = 'connecting' | 'waiting' | 'open' | 'closed' | 'error';

/** Connect/retry state shared by terminal and RDP views: host keys and one-time passwords
 * are gathered over retries, one decision per host on the way, and dropped once used (`spend`).
 * Made while a component starts (it watches `answersRevision`). */
export class Connection {
  stage = $state<Stage>('connecting');
  problem = $state<OpenError | null>(null);
  message = $state('');
  /** `saveLogin` failed after a good connect (a short text, never the password). */
  saveError = $state('');
  readonly trust: Record<string, string> = {};
  /** The answer to what the host wants to run by itself; only `'skip'` (no consent) is kept for this view's reconnects. */
  approve: string | undefined;
  /** Set when the view is gone; a session that connects afterwards must be closed. */
  destroyed = false;
  readonly passwords: Record<string, string> = {};
  /** Passphrases of SSH key files, per host. */
  readonly passphrases: Record<string, string> = {};
  /** User names typed for hosts without one; asked again by every new view and after a lock or edit. */
  readonly users: Record<string, string> = {};
  /** "Zapisz w hoście" ticked in a login window: saved only after a connect worked. */
  private readonly pending: PendingSave = {};
  /** `Opened.passwordUsed` of the connect in progress, set by the view: only these passwords are saved. */
  passwordUsed: string[] = [];
  /** Number of the connect in progress, for cancelling it (new for every try). */
  attemptId = 0;
  /** The host asks to connect again by itself after a dropped connection. */
  autoReconnect = false;
  /** Automatic reconnects since the last good connection. */
  retries = 0;
  /** Seconds until the next automatic try (stage `retry`). */
  countdown = $state(0);
  private retryTimer: ReturnType<typeof setInterval> | undefined;

  constructor(
    private readonly onstatus: (s: TabStatus) => void,
    /** One connection attempt using `trust` / `passwords`; throws an OpenError. */
    private readonly attempt: () => Promise<void>,
  ) {
    $effect(() => {
      void answersRevision.n;
      untrack(() => this.forget());
    });
  }

  /** The file was locked or a host may have changed: nothing typed or agreed to before counts. */
  private forget() {
    spend(this, false);
    for (const k of Object.keys(this.users)) delete this.users[k];
    takeAll(this.pending, []);
  }

  private set(s: Stage) {
    this.stage = s;
    // A view that is gone no longer speaks for its tab (a reconnect from the tab menu made a new one).
    if (this.destroyed) return;
    // Waiting for the user's decision (key, password) is not an error.
    const waiting = s === 'trust' || s === 'confirm' || s === 'password' || s === 'passphrase' || s === 'user' || s === 'key';
    this.onstatus(s === 'open' || s === 'closed' ? s : s === 'changed' || s === 'error' ? 'error' : waiting ? 'waiting' : 'connecting');
  }

  async connect() {
    this.attemptId = crypto.getRandomValues(new Uint32Array(1))[0];
    const mine = this.attemptId;
    this.set('connecting');
    this.problem = null;
    this.passwordUsed = [];
    try {
      await this.attempt();
      // A newer attempt (a reconnect from the tab menu) speaks for the view now.
      if (mine !== this.attemptId) return;
      this.retries = 0;
      // Used up: a later reconnect asks again (a removed server key or a changed host must not get them).
      spend(this, false);
      this.set('open');
      // Saved here and nowhere else: the login is known to work. The backend keeps the secret, nothing comes back.
      for (const l of takeAll(this.pending, this.passwordUsed)) api.saveLogin(l.hostId, l.username, l.password).catch((e) => (this.saveError = t('session.saveLoginFailed', { why: String(typeof e === 'object' && e && 'message' in e ? e.message : e) })));
    } catch (e) {
      if (mine !== this.attemptId) return;
      const err = (typeof e === 'object' && e && 'kind' in e ? e : { kind: 'failed', message: String(e) }) as OpenError;
      this.problem = err;
      spend(this, ['unknownHostKey', 'confirmRun', 'authFailed', 'keyPassphrase', 'needUser', 'chooseKey'].includes(err.kind));
      if (err.kind === 'unknownHostKey') this.set('trust');
      else if (err.kind === 'confirmRun') this.set('confirm');
      else if (err.kind === 'hostKeyChanged') this.set('changed');
      else if (err.kind === 'authFailed') {
        if (err.triedPassword) dropPassword(this.pending, err.hostId);
        this.set('password');
      }
      else if (err.kind === 'keyPassphrase') this.set('passphrase');
      else if (err.kind === 'needUser') this.set('user');
      else if (err.kind === 'chooseKey') this.set('key');
      else if (err.kind === 'cancelled') this.closed(t('session.cancelled'));
      else {
        this.message = err.message;
        // An automatic try that failed waits for the next one, while any are left.
        if (!(this.autoReconnect && this.retries > 0 && this.scheduleRetry())) this.set('error');
      }
    }
  }

  trustAndRetry() {
    if (this.problem?.kind === 'unknownHostKey') this.trust[this.problem.hostId] = this.problem.fingerprint;
    this.connect();
  }

  /** `allow`: approved on this computer; otherwise this view connects without it. */
  approveAndRetry(allow: boolean) {
    if (this.problem?.kind === 'confirmRun') this.approve = allow ? this.problem.digest : 'skip';
    this.connect();
  }

  passwordAndRetry(password: string) {
    if (this.problem?.kind === 'authFailed') this.passwords[this.problem.hostId] = password;
    if (this.problem?.kind === 'keyPassphrase') this.passphrases[this.problem.hostId] = password;
    if (this.problem?.kind === 'needUser') this.users[this.problem.hostId] = password;
    this.connect();
  }

  /** User name and/or password from one login window; `save`: also keep them in the host after a good login. */
  loginAndRetry(user: string, password: string, save: boolean) {
    const p = this.problem;
    if (p?.kind !== 'needUser' && p?.kind !== 'authFailed') return;
    if (p.kind === 'needUser') this.users[p.hostId] = user;
    if (password) this.passwords[p.hostId] = password;
    if (save) remember(this.pending, p.hostId, { username: p.kind === 'needUser' ? user : undefined, password });
    else forget(this.pending, p.hostId);
    this.connect();
  }

  /** Stores this computer's default key (`''`: none), then connects with the same answers. */
  async chooseKeyAndRetry(choice: string) {
    const p = this.problem;
    await api.sshDefaultKeySet(choice);
    // Not if the view is gone or another try started meanwhile.
    if (!this.destroyed && this.stage === 'key' && this.problem === p) this.connect();
  }

  /** Whether a "save in host" choice for the host in question is already made (the second window keeps it). */
  get saving() {
    const p = this.problem;
    return !!p && 'hostId' in p && !!this.pending[p.hostId];
  }

  /** The next automatic try, if any is left; false: none. */
  private scheduleRetry(): boolean {
    if (this.destroyed || this.retries >= RETRY_AFTER.length) return false;
    clearInterval(this.retryTimer);
    this.countdown = RETRY_AFTER[this.retries++];
    this.set('retry');
    this.retryTimer = setInterval(() => {
      if (--this.countdown <= 0) this.retryNow();
    }, 1000);
    return true;
  }

  closed(reason: string) {
    this.message = reason;
    if (this.autoReconnect && DROPPED.includes(reason) && this.scheduleRetry()) return;
    this.set('closed');
  }

  /** "Połącz ponownie" by hand: the count of automatic tries starts again (they follow the next
   *  dropped connection; a failed try by hand waits for the user). */
  reconnect() {
    clearInterval(this.retryTimer);
    this.retries = 0;
    this.connect();
  }

  /** "Połącz ponownie" in the tab menu: as a new view would, asking again what was agreed to or typed. */
  restart() {
    this.cancel();
    this.approve = undefined;
    this.forget();
    this.reconnect();
  }

  /** "Połącz teraz" during the countdown, or its end. */
  retryNow() {
    clearInterval(this.retryTimer);
    if (!this.destroyed) this.connect();
  }

  /** "Nie łącz ponownie": the tab ends as closed. */
  stopRetrying() {
    clearInterval(this.retryTimer);
    this.retries = RETRY_AFTER.length;
    this.set('closed');
  }

  /** Stops the connect in progress ("Przerwij", or the view is gone). */
  cancel() {
    if (this.stage === 'connecting') api.cancelOpen(this.attemptId).catch(() => {});
  }

  wipe() {
    clearInterval(this.retryTimer);
    this.cancel();
    this.destroyed = true;
    this.forget();
  }
}
