/** The RDP server's sound, played in the webview: 16-bit little-endian PCM blocks, one after
 *  another, a little ahead of now so small delays in the stream do not click. */

/** How far ahead of now the first block of a stretch starts (seconds). */
export const LEAD = 0.08;
/** More than this queued ahead (the server sent faster than it plays): start over at `LEAD`. */
export const MAX_AHEAD = 1;

/** When the next block starts: right after the queued ones, unless the queue ran dry or is too long. */
export function startAt(now: number, queuedUntil: number): number {
  if (queuedUntil < now + 0.005 || queuedUntil > now + MAX_AHEAD) return now + LEAD;
  return queuedUntil;
}

/** Interleaved 16-bit LE samples to one float array per channel (-1..1). */
export function deinterleave(pcm: Uint8Array, channels: number): Float32Array<ArrayBuffer>[] {
  const frames = Math.floor(pcm.byteLength / (2 * channels));
  const v = new DataView(pcm.buffer, pcm.byteOffset, frames * 2 * channels);
  const out = Array.from({ length: channels }, () => new Float32Array(frames));
  for (let f = 0; f < frames; f++) {
    for (let c = 0; c < channels; c++) out[c][f] = v.getInt16((f * channels + c) * 2, true) / 32768;
  }
  return out;
}

/** The server sends faster than it plays: what is queued goes, so neither the delay nor the
 *  memory of blocks waiting to play keeps growing. */
export const tooFarAhead = (now: number, queuedUntil: number) => queuedUntil > now + MAX_AHEAD;

/** Most blocks waiting at once: tiny ones would pile up within `MAX_AHEAD`. */
export const MAX_LIVE = 256;

/** Silence this long, and nothing is being heard any more (ms): a pause between words is not the end. */
export const QUIET_AFTER = 1500;
/** Windows also sends blocks of silence: only something louder counts as sound. */
const heard = (channels: Float32Array[]) => channels.some((c) => c.some((s) => Math.abs(s) > 0.001));

export class RdpAudio {
  private ctx: AudioContext | null = null;
  private queuedUntil = 0;
  /** Scheduled and not yet ended. */
  private live = new Set<AudioBufferSourceNode>();
  private muted = false;
  /** Runs while something is being heard. */
  private quiet: ReturnType<typeof setTimeout> | undefined;
  private readonly onplaying: (on: boolean) => void;

  /** `onplaying`: the server's sound started or stopped (muted or not). */
  constructor(onplaying: (on: boolean) => void = () => {}) {
    this.onplaying = onplaying;
  }

  play(rate: number, channels: number, pcm: Uint8Array) {
    if (typeof AudioContext === 'undefined') return;
    this.ctx ??= new AudioContext();
    // Webviews may start it suspended until the page was clicked: `resume` is retried here and
    // on every click in the session (see `wake`).
    if (this.ctx.state === 'suspended') void this.ctx.resume().catch(() => {});
    // Held back (no click yet): its clock stands still, so blocks would pile up and all sound
    // at once later. They are dropped until it runs.
    if (this.ctx.state !== 'running') return;
    const data = deinterleave(pcm, channels);
    if (!data[0].length) return;
    if (heard(data)) {
      if (this.quiet === undefined) this.onplaying(true);
      clearTimeout(this.quiet);
      this.quiet = setTimeout(() => this.silent(), QUIET_AFTER);
    }
    if (this.muted) return;
    const buffer = this.ctx.createBuffer(channels, data[0].length, rate);
    data.forEach((d, c) => buffer.copyToChannel(d, c));
    const source = this.ctx.createBufferSource();
    source.buffer = buffer;
    source.connect(this.ctx.destination);
    if (tooFarAhead(this.ctx.currentTime, this.queuedUntil) || this.live.size >= MAX_LIVE) {
      this.drop();
      this.queuedUntil = 0;
    }
    const at = startAt(this.ctx.currentTime, this.queuedUntil);
    this.live.add(source);
    source.onended = () => this.live.delete(source);
    source.start(at);
    this.queuedUntil = at + buffer.duration;
  }

  /** What is queued is not played. */
  private drop() {
    for (const s of this.live) s.stop();
    this.live.clear();
  }

  private silent() {
    if (this.quiet === undefined) return;
    clearTimeout(this.quiet);
    this.quiet = undefined;
    this.onplaying(false);
  }

  /** Muted blocks are thrown away: after unmuting, the sound goes on from now. */
  mute(on: boolean) {
    this.muted = on;
    if (on) {
      this.drop();
      this.queuedUntil = 0;
    }
  }

  /** A click in the session: lets a webview that held the sound back start it. */
  wake() {
    if (this.ctx?.state === 'suspended') void this.ctx.resume().catch(() => {});
  }

  close() {
    this.silent();
    void this.ctx?.close().catch(() => {});
    this.ctx = null;
    this.queuedUntil = 0;
    this.live.clear();
  }
}
