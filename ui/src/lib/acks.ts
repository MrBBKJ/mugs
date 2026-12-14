/** Bytes acknowledged in one call (well under the backend's 1 MiB of unacknowledged output). */
const ACK_BATCH = 64 * 1024;

/**
 * Acknowledgements of drawn output (the flow control), sent in batches: one call per 64 KiB, or
 * 50 ms after the last chunk, instead of one per chunk or frame. Output that arrives before the
 * session's id is known waits for `start`.
 */
export class Acks {
  private readonly send: (id: number, bytes: number) => void;
  private pending = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private id: number | null = null;
  /** Bumped by `stop`: a chunk of an ended session drawn late acknowledges nothing. */
  gen = 0;

  constructor(send: (id: number, bytes: number) => void) {
    this.send = send;
  }

  /** `gen`: read when the chunk arrived (it is drawn later). */
  add(bytes: number, gen = this.gen) {
    if (gen !== this.gen) return;
    this.pending += bytes;
    if (this.pending >= ACK_BATCH) this.flush();
    else this.timer ??= setTimeout(() => this.flush(), 50);
  }

  start(id: number) {
    this.id = id;
    this.flush();
  }

  /** The session ended: nothing more to acknowledge. */
  stop() {
    this.gen++;
    clearTimeout(this.timer);
    this.timer = undefined;
    this.id = null;
    this.pending = 0;
  }

  private flush() {
    clearTimeout(this.timer);
    this.timer = undefined;
    if (this.id === null || !this.pending) return;
    const n = this.pending;
    this.pending = 0;
    this.send(this.id, n);
  }
}
