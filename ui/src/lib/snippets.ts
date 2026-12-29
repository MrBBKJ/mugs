// Sending a saved command: only as it was shown, only to the sessions chosen at the click.

export interface Session {
  status: string;
  /** A new function for every connection of a tab (Terminal.svelte), so it names the session. */
  write?: (data: string, how?: 'exact') => void;
}

/** Fixes what is sent and where. The returned call sends nothing when the session of tab `from`
 *  is gone; of the other panes, only those still in their session get it. */
export function snippetSend(
  s: { text: string; enter: boolean }, from: number, others: number[], find: (key: number) => Session | undefined,
): () => void {
  const data = s.text.replace(/\n/g, '\r') + (s.enter ? '\r' : '');
  const to = [from, ...others.filter((k) => k !== from)].map((key) => ({ key, write: find(key)?.write }));
  const there = ({ key, write }: (typeof to)[number]) => {
    const now = find(key);
    return !!write && now?.status === 'open' && now.write === write;
  };
  return () => {
    if (there(to[0])) for (const x of to) if (there(x)) x.write!(data, 'exact');
  };
}

/** Records the approval of the shown version first; if that fails, nothing is sent. */
export async function approveAndSend(
  s: { id: string; digest: string }, send: () => void, approve: (id: string, digest: string) => Promise<void>,
): Promise<void> {
  await approve(s.id, s.digest);
  send();
}
