/** A meter's reading in words and its share (0–100) for the bar. */
import { bytes } from './fmt.ts';

/** Add-ons are hidden until 0.7.1: no tab in Settings, button, panel, meters or import lines.
 *  `true` brings all of it back. */
export const ADDONS_ENABLED: boolean = false;

export function reading(value: number, max: number, unit: '%' | 'B'): { text: string; percent: number } {
  const percent = max > 0 ? Math.min(100, Math.max(0, Math.round((value / max) * 100))) : 0;
  return { text: unit === 'B' ? `${bytes(value)} / ${bytes(max)} (${percent}%)` : `${Math.round(value)}%`, percent };
}
