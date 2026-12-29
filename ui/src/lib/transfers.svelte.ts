// The SFTP transfers of each session, one at a time (the backend runs one per session). Kept
// outside the file panel: what waits goes on when the panel is closed.
import { api, type SftpProgress } from './api';
import { sendPieces } from './drop';
import { t } from './i18n';

type Work =
  | { kind: 'download'; dir: string; batch: number; names: string[]; label: string }
  | { kind: 'upload'; dir: string; batch: number; replace: boolean; label: string;
    /** Dragged into the page: its files, held until the job ends. */
    files?: (File | undefined)[] };
export type Job = Work & { n: number };
/** A job that ended (without its files: they are not held any longer). */
export type Finished = { n: number; kind: Job['kind']; label: string; ok: boolean };
const KEPT = 50;

export class Transfers {
  /** The first one is running (or asks about replacing). */
  jobs = $state<Job[]>([]);
  progress = $state<SftpProgress | null>(null);
  error = $state('');
  done = $state('');
  /** Server files the running upload would replace: asked first. */
  replaceAsk = $state<{ names: string[]; total: number } | null>(null);
  /** Counts finished uploads, with the folder of the last: the panel reads it again. */
  uploaded = $state({ n: 0, dir: '' });
  waiting = $derived(this.jobs.slice(1));
  /** Newest last. */
  finished = $state<Finished[]>([]);
  private next = 1;
  private running = false;

  constructor(private readonly id: number) {}

  add(work: Work) {
    // Failures stay on screen until everything queued is done and something new starts.
    if (!this.jobs.length) this.error = '';
    this.jobs.push({ ...work, n: this.next++ });
    this.run();
  }

  remove(n: number) {
    const job = this.jobs.find((j, i) => i > 0 && j.n === n);
    if (job) api.sftpForget(this.id, job.batch).catch(() => {});
    this.jobs = this.jobs.filter((j, i) => i === 0 || j.n !== n);
  }

  /** Stops the running job (or answers its question with "no"). */
  stop() {
    if (this.replaceAsk) this.answerReplace(false);
    else if (this.jobs.length) api.sftpCancel(this.id).catch(() => {});
  }

  /** The waiting ones first, so that none of them starts. */
  cancelAll() {
    for (const job of [...this.waiting]) this.remove(job.n);
    this.stop();
  }

  private end({ n, kind, label }: Job, ok: boolean) {
    this.finished = [...this.finished, { n, kind, label, ok }].slice(-KEPT);
  }

  answerReplace(yes: boolean) {
    // Answered already: `indexOf` would give -1 and take another session's question.
    if (!this.replaceAsk) return;
    this.replaceAsk = null;
    asking.splice(asking.indexOf(this), 1);
    const job = this.jobs[0];
    if (yes && job?.kind === 'upload') job.replace = true;
    else {
      if (job) api.sftpForget(this.id, job.batch).catch(() => {});
      this.jobs.shift();
    }
    this.run();
  }

  private async run() {
    if (this.running || this.replaceAsk) return;
    this.running = true;
    const show = (p: SftpProgress) => (this.progress = p);
    while (this.jobs.length) {
      const job = this.jobs[0];
      this.done = '';
      // Dragged files: sent when the upload asks. `live`: a late failure must not stop the next job.
      let live = true;
      let unreadable = '';
      const feed = (p: SftpProgress) => {
        show(p);
        const item = p.want;
        const file = job.kind === 'upload' && item !== undefined ? job.files?.[item] : undefined;
        if (!file) return;
        void sendPieces(file, (data, offset) => api.sftpChunk(this.id, job.batch, item!, offset, data), () => {
          if (!live) return;
          unreadable = p.file;
          api.sftpCancel(this.id).catch(() => {});
        });
      };
      try {
        if (job.kind === 'download') {
          const r = await api.sftpDownload(this.id, job.batch, job.dir, $state.snapshot(job.names), show);
          this.done = t('session.sftp.downloaded', { n: r.saved, folder: r.folder }) + (r.skipped.length ? ' ' + t('session.sftp.skipped', { list: r.skipped.join(', ') }) : '');
        } else {
          const r = await api.sftpUpload(this.id, job.dir, job.batch, job.replace, feed);
          // Forgotten meanwhile (another file): nothing left to ask about.
          if (this.jobs[0] !== job) break;
          if (r.total) {
            this.replaceAsk = { names: r.exists, total: r.total };
            asking.push(this);
            break;
          }
          this.done = t('session.sftp.uploaded', { n: r.sent });
          this.uploaded = { n: this.uploaded.n + 1, dir: job.dir };
        }
        this.end(job, true);
      } catch (e) {
        this.end(job, false);
        // This one failed; the ones behind it still get their turn.
        this.error += (this.error ? '\n' : '') + `${job.label}: ${unreadable ? t('session.sftp.unreadable', { name: unreadable }) : String(e)}`;
      } finally {
        live = false;
        this.progress = null;
      }
      this.jobs.shift();
    }
    this.running = false;
  }
}

/** Queues waiting for "replace the files?", asked over the whole window: the file panel of
 *  that session may be closed. */
export const asking = $state<Transfers[]>([]);

const all = new Map<number, Transfers>();

/** Another file was opened: no queue, name or question of the old sessions stays. */
export function forgetTransfers() {
  for (const q of all.values()) {
    q.jobs = [];
    q.replaceAsk = null;
  }
  all.clear();
  asking.length = 0;
}

/** The queue of session `id` (session ids are never used twice). */
export function transfers(id: number): Transfers {
  let q = all.get(id);
  if (!q) all.set(id, (q = new Transfers(id)));
  return q;
}
