// "root@aix01:2222", "rdp://CORP\admin@win01" typed into the address field: split into fields.
import type { Protocol } from './api';

export interface SplitAddress {
  address: string;
  user?: string;
  port?: number;
  protocol?: Protocol;
}

/**
 * The parts of an address written like for ssh / a URL, or `null` when there is nothing to
 * split (a plain name or IP, or a bare IPv6 address, whose colons are not a port).
 */
export function splitAddress(text: string): SplitAddress | null {
  let rest = text.trim().replace(/\/+$/, '');
  let protocol: Protocol | undefined;
  const scheme = /^(ssh|telnet|rdp|vnc):\/\//i.exec(rest);
  if (scheme) {
    protocol = scheme[1].toLowerCase() as Protocol;
    rest = rest.slice(scheme[0].length);
  }
  let user: string | undefined;
  const at = rest.lastIndexOf('@');
  if (at > 0) {
    user = rest.slice(0, at);
    rest = rest.slice(at + 1);
  }
  let port: number | undefined;
  const v6 = /^\[([^\]]+)\](?::(\d+))?$/.exec(rest);
  const single = /^([^:]+):(\d+)$/.exec(rest);
  if (v6) {
    rest = v6[1];
    if (v6[2]) port = Number(v6[2]);
  } else if (single) {
    rest = single[1];
    port = Number(single[2]);
  }
  if (port !== undefined && !(port >= 1 && port <= 65535)) return null;
  if (!rest || /\s/.test(rest) || (user !== undefined && !user)) return null;
  if (!protocol && user === undefined && port === undefined && !v6) return null;
  return { address: rest, ...(user ? { user } : {}), ...(port ? { port } : {}), ...(protocol ? { protocol } : {}) };
}
