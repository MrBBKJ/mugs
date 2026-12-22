// The quick connect field: `user@host`, `host:port`, `telnet://host`. Such a host is kept in
// memory only, never in the hosts file.
import { splitAddress } from './address.ts';

export interface QuickTarget { protocol: 'ssh' | 'telnet'; user: string | null; address: string; port: number | null }

/** `null`: nothing to connect to (empty, spaces inside, an RDP address). */
export function parseQuick(text: string): QuickTarget | null {
  const typed = text.trim();
  if (!typed || /\s/.test(typed)) return null;
  const parts = splitAddress(typed);
  if (parts?.protocol === 'rdp') return null;
  const address = parts?.address ?? typed;
  // One colon left over is a port that did not parse; an IPv6 address has two or more.
  if (!/^[A-Za-z0-9._:%-]+$/.test(address) || /^[^:]*:[^:]*$/.test(address)) return null;
  return { protocol: parts?.protocol ?? 'ssh', user: parts?.user ?? null, address, port: parts?.port ?? null };
}

/** What a tab of a quick host shows, by the id the backend gave. */
export const quickHosts = new Map<string, { name: string; address: string; protocol: 'ssh' | 'telnet' }>();
