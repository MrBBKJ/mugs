/** A meter's reading in words and its share (0–100) for the bar. */
import { bytes } from './fmt.ts';

/** What a parameter of an action may be (`param_value` of the backend), as an input's `pattern`. */
export const PARAM = '[A-Za-z0-9\\/][A-Za-z0-9_.:@%+=,\\/\\-]{0,127}';

/** An action with `output: "terminal"`, waiting for its tab. */
export interface AddonRun {
  session: number; id: string; view: string; action: string; row: string | null; params: string[];
  /** For the tab. */
  title: string; address: string;
}
const runs = new Map<string, AddonRun>();
let made = 0;
/** The host id of such a tab: kept in memory only, never saved. */
export const isAddonHost = (host: string) => host.startsWith('addon:');
export function addonHost(run: AddonRun): string {
  const host = `addon:${++made}`;
  runs.set(host, run);
  return host;
}
export const addonRun = (host: string) => runs.get(host);
/** Runs it once: a reconnect or a second view of the tab gets an error. It may be tried again
 *  only after the backend asked for consent (`confirmRun`). */
export async function openOnce<T>(host: string, open: (run: AddonRun) => Promise<T>, spent: string): Promise<T> {
  const run = runs.get(host);
  runs.delete(host);
  if (!run) throw { kind: 'failed', message: spent };
  try {
    return await open(run);
  } catch (e) {
    if ((e as { kind?: string } | null)?.kind === 'confirmRun') runs.set(host, run);
    throw e;
  }
}

export function reading(value: number, max: number, unit: '%' | 'B'): { text: string; percent: number } {
  const percent = max > 0 ? Math.min(100, Math.max(0, Math.round((value / max) * 100))) : 0;
  return { text: unit === 'B' ? `${bytes(value)} / ${bytes(max)} (${percent}%)` : `${Math.round(value)}%`, percent };
}
