/** Waits before the first automatic reconnects, in seconds; then every `STEADY`. */
const SHORT = [5, 10, 20, 30, 60];
const STEADY = 90;
const GIVE_UP_MS = 3_600_000;
/** Open this long, a later drop starts the waits over. Below `SLEPT_MS`: `ticked` is that old. */
export const STABLE_MS = 60_000;
// A hidden window's timers may tick only once a minute: that is not a sleep.
const SLEPT_MS = 150_000;

/** `sessions::DROPPED_CODE`: before the words of an end that may be connected again after. */
const CODE = '[dropped] ';
/** The same without a code (the dev mock). */
const DROPPED = ['Połączenie zostało zerwane.', 'The connection was dropped.'];
export const closedReason = (reason: string) => reason.startsWith(CODE)
  ? { dropped: true, text: reason.slice(CODE.length) }
  : { dropped: DROPPED.includes(reason), text: reason };

/** Seconds before the next try of a series that began at `since` with `done` tries so far; null: give up. */
export const retryWait = (done: number, since: number, now: number): number | null =>
  now - since >= GIVE_UP_MS ? null : (SHORT[done] ?? STEADY);

/** Whether the computer was asleep between two ticks of the countdown. */
export const slept = (last: number, now: number) => now - last >= SLEPT_MS;
