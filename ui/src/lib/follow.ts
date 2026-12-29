/**
 * Where the file panel goes as the terminal moves, and which folder is only the server's
 * word (OSC 7: any output can send it), so an upload there is asked about first.
 * Pure (tested by `npm run test:ui`).
 */
export function follower<L extends { path: string }>(io: {
  read: (path: string) => Promise<L>;
  /** A folder is being opened here, or the screen is locked: later (`drain`). */
  blocked: () => boolean;
  show: (listing: L) => void;
}) {
  // What each source said last: the panel moves only on a change, so that browsing is not
  // undone by the next prompt.
  let lastReported: string | null = null;
  let lastAsked: string | null = null;
  /** Only the latest one waits; one read at a time, however often the server reports. */
  let want: { path: string; reported: boolean } | null = null;
  let reading = false;
  /** Raised when the panel is moved by hand: a read on its way is not shown. */
  let moves = 0;
  let fromReport: string | null = null;
  const trusted = new Set<string>();

  async function drain() {
    if (reading) return;
    reading = true;
    while (want && !io.blocked()) {
      const { path, reported } = want;
      const at = moves;
      want = null;
      try {
        const got = await io.read(path);
        if (at !== moves || want) continue;
        fromReport = reported ? got.path : null;
        io.show(got);
      } catch {
        // Not to be read (no permission, a shell on another server): stay where we are.
      }
    }
    reading = false;
  }

  return {
    drain,
    /** OSC 7. */
    reported(path: string) {
      if (path !== lastReported) want = { path, reported: true };
      lastReported = path;
      return drain();
    },
    /** What `exec` found. */
    asked(path: string) {
      if (path !== lastAsked && path !== lastReported) {
        want = { path, reported: false };
        // The shell's next report moves back, even to the folder it gave before.
        lastReported = null;
      }
      lastAsked = path;
      return drain();
    },
    /** A folder is being opened by hand: what the terminal asked for is dropped. The mark stays
     *  while the reported folder is still on screen (the read may fail). */
    byHand() {
      moves++;
      want = null;
    },
    /** It was read and is on screen; `same`: the folder that was there, read again. */
    shownByHand(same: boolean) {
      if (!same) fromReport = null;
    },
    /** Following turned off or on again. */
    reset() {
      moves++;
      want = lastReported = lastAsked = null;
    },
    mustAsk: (dir: string) => dir === fromReport && !trusted.has(dir),
    trust: (dir: string) => void trusted.add(dir),
  };
}
