import { untrack } from 'svelte';
import { api, type LoginQuestion, type OpenError } from './api';
import { dropPassword, forget, remember, spend, takeAll, type PendingSave } from './loginSave';
import { answersRevision, appLock } from './revision.svelte';
import { closedReason, retryWait, slept, STABLE_MS } from './retry';
import { t } from './i18n';

export type Stage = 'connecting' | 'open' | 'closed' | 'retry' | 'trust' | 'confirm' | 'changed' | 'password' | 'passphrase' | 'user' | 'key' | 'error';

/** `waiting`: the program asks the user something (host key, password, user name). */
export type TabStatus = 'connecting' | 'waiting' | 'open' | 'closed' | 'error';

/** Connect/retry state shared by terminal and RDP views: host keys and one-time passwords
 * are gathered over retries, one decision per host on the way, and dropped once used (`spend`).
 * Made while a component starts (it watches `answersRevision`). */
export class Connection {
  stage = $state<Stage>('connecting');
  problem = $state<OpenError | null>(null);
  /** The server's login question, while the connect waits for the answer. `auto`: asked during
   *  an automatic try. */
  question = $state<(LoginQuestion & { auto: boolean }) | null>(null);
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
  /** Automatic reconnects in this series (it ends once a connection has lasted). */
  retries = 0;
  private openedAt = 0;
  /** Seconds until the next automatic try (stage `retry`). */
  countdown = $state(0);
  private retryTimer: ReturnType<typeof setInterval> | undefined;
  /** When this series of automatic tries began, when the next is due, the last tick (ms). */
  private since = 0;
  private due = 0;
  private ticked = 0;

  constructor(
    private readonly onstatus: (s: TabStatus) => void,
    /** One connection attempt using `trust` / `passwords`; throws an OpenError. */
    private readonly attempt: () => Promise<void>,
  ) {
    $effect(() => {
      void answersRevision.n;
      untrack(() => this.forget());
    });
    // The network is back: no use waiting out the countdown.
    $effect(() => {
      const online = () => {
        // Also during an attempt: if it still fails, the next wait is short.
        if (!this.retries || (this.stage !== 'retry' && this.stage !== 'connecting')) return;
        this.hurry();
        this.tick();
      };
      window.addEventListener('online', online);
      return () => window.removeEventListener('online', online);
    });
  }

  /** The file was locked or a host may have changed: nothing typed or agreed to before counts. */
  private forget() {
    if (this.question) this.cancel();
    this.question = null;
    spend(this, false);
    for (const k of Object.keys(this.users)) delete this.users[k];
    takeAll(this.pending, []);
  }

  private set(s: Stage) {
    this.stage = s;
    // The countdown's timer also runs through an attempt, to notice a sleep during it.
    if (s !== 'retry' && s !== 'connecting') clearInterval(this.retryTimer);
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
    this.question = null;
    this.passwordUsed = [];
    try {
      await this.attempt();
      // A newer attempt (a reconnect from the tab menu) speaks for the view now.
      if (mine !== this.attemptId) return;
      this.question = null;
      // Used up: a later reconnect asks again (a removed server key or a changed host must not get them).
      spend(this, false);
      // It ended before the answer came: `closed` has spoken.
      if (this.stage !== 'connecting') return;
      this.openedAt = Date.now();
      this.set('open');
      // Saved here and nowhere else: the login is known to work. The backend keeps the secret, nothing comes back.
      for (const l of takeAll(this.pending, this.passwordUsed)) api.saveLogin(l.hostId, l.username, l.password).catch((e) => (this.saveError = t('session.saveLoginFailed', { why: String(typeof e === 'object' && e && 'message' in e ? e.message : e) })));
    } catch (e) {
      if (mine !== this.attemptId) return;
      this.question = null;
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

  /** Takes the server's questions of the attempt in progress. */
  asker() {
    const mine = this.attemptId;
    return (q: LoginQuestion) => {
      if (mine !== this.attemptId || this.destroyed) return;
      // A server that asks ends the automatic tries: they must not ask over and over.
      this.question = { ...q, auto: this.retries > 0 };
      this.retries = 0;
      this.onstatus('waiting');
    };
  }

  answer(answers: string[]) {
    const q = this.question;
    if (!q) return;
    this.question = null;
    this.onstatus('connecting');
    api.answerLogin(q.turn, answers).catch(() => {});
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
    const now = Date.now();
    if (this.retries === 0) this.since = now;
    else this.wake(now);
    const wait = retryWait(this.retries, this.since, now);
    if (this.destroyed || wait === null) return false;
    clearInterval(this.retryTimer);
    this.retries++;
    this.countdown = wait;
    this.due = now + wait * 1000;
    this.ticked = now;
    this.set('retry');
    this.retryTimer = setInterval(() => this.tick(), 1000);
    return true;
  }

  /** Try at once; if that fails, the short waits start over. */
  private hurry() {
    this.retries = 1;
    this.due = Date.now();
  }

  private wake(now: number) {
    if (slept(this.ticked, now)) {
      this.hurry();
      this.since = now; // the hour counts from waking up
    }
    this.ticked = now;
  }

  private tick() {
    const now = Date.now();
    this.wake(now);
    if (this.stage !== 'retry') return;
    // By the clock: a hidden window's timer may be slowed down.
    this.countdown = Math.max(0, Math.ceil((this.due - now) / 1000));
    // Locked: the file gives no logins; the try waits for unlocking.
    if (this.countdown === 0 && !appLock.on) this.retryNow();
  }

  closed(reason: string) {
    const { dropped, text } = closedReason(reason);
    this.message = text;
    // Only a connection that lasted starts a new series: a server that lets in and drops at once
    // gets longer waits, and gives up as any other.
    if (this.stage === 'open' && Date.now() - this.openedAt >= STABLE_MS) this.retries = 0;
    if (this.autoReconnect && dropped && this.scheduleRetry()) return;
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
    if (!this.destroyed) this.connect();
  }

  /** "Nie łącz ponownie": the tab ends as closed. */
  stopRetrying() {
    clearInterval(this.retryTimer);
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
