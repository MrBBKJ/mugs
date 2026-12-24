// SSH port forwarding rules as the host form edits them. The hosts file keeps them as text,
// one `-L`/`-R`/`-D` rule per line (`model::parse_forwards` checks it again on save).

export interface Rule {
  /** `-R`: a port on the server leads here; `-L`: a port here leads through the server. */
  remote: boolean;
  /** `[address:]port` where it listens. */
  src: string;
  /** `host:port` it leads to; `''`: `-D`, a SOCKS proxy whose client names it. */
  dest: string;
  /** A line that is no rule the form understands (written by hand or by another version): shown
   *  as it is, so nothing runs that the form does not show. */
  raw?: string;
}

/** As many as the backend takes. */
export const MAX_FORWARDS = 16;

// The same as `model::parse_forwards`: brackets only around an IPv6 address; the addresses
// themselves are checked in `bindOk` and `hostOk`.
const ADDR = String.raw`(?:\[[0-9A-Fa-f.]*:[0-9A-Fa-f:.]*\]|[A-Za-z0-9._-]+)`;
const PORT = String.raw`[1-9]\d{0,4}`;
const SRC = String.raw`(?:(?:${ADDR}|\*):)?${PORT}`;
const DEST = String.raw`${ADDR}:${PORT}`;
const LINE = new RegExp(String.raw`^-([LR])\s*(${SRC}):(${DEST})$`);

const SOCKS = new RegExp(String.raw`^-D\s*(${SRC})$`);

const portOk = (s: string) => Number(s.slice(s.lastIndexOf(':') + 1)) <= 65535;
/** The address in front of the port, `''` without one. */
const address = (s: string) => s.slice(0, Math.max(0, s.lastIndexOf(':')));

function isIp(a: string): boolean {
  if (a.startsWith('[')) return URL.canParse(`http://${a}/`);
  const parts = a.split('.');
  return parts.length === 4 && parts.every((p) => /^(0|[1-9]\d{0,2})$/.test(p) && Number(p) <= 255);
}
/** Where it listens decides who can reach it: an address, never a name to look up. */
const bindOk = (a: string) => !a || a === '*' || a === 'localhost' || isIp(a);
/** A name ending in a number is no name: the resolver reads `0` as 0.0.0.0, `127.1` as 127.0.0.1. */
const hostOk = (h: string) => isIp(h) || (!h.startsWith('[') && h.length <= 253 && !/(^|\.)(\d*|0x[0-9a-f]*)$/i.test(h.replace(/\.$/, '')));

export const validSource = (s: string) => new RegExp(`^${SRC}$`).test(s) && portOk(s) && bindOk(address(s));
export const validDest = (s: string) => new RegExp(`^${DEST}$`).test(s) && portOk(s) && hostOk(address(s));

/** A SOCKS proxy has no password: it listens on loopback only, however `::1` is spelled. */
export const validSocks = (s: string) => {
  if (!validSource(s)) return false;
  const a = address(s);
  return !exposed(s) || (a.startsWith('[') && new URL(`http://${a}/`).hostname === '[::1]');
};

/** The port can be reached from the network, not only from the machine it is on. */
export function exposed(src: string): boolean {
  const a = address(src);
  return !!a && a !== 'localhost' && a !== '[::1]' && !a.startsWith('127.');
}

/** The rules in `text`; empty lines are skipped, any other line that is no rule comes back
 *  with `raw`. */
export function parseForwards(text: string): Rule[] {
  return text
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l)
    .map((l) => {
      const d = SOCKS.exec(l);
      if (d && validSocks(d[1])) return { remote: false, src: d[1], dest: '' };
      const m = LINE.exec(l);
      return m && validSource(m[2]) && validDest(m[3]) ? { remote: m[1] === 'R', src: m[2], dest: m[3] } : { remote: false, src: '', dest: '', raw: l };
    });
}

export const formatForwards = (rules: Rule[]) =>
  rules.map((r) => r.raw ?? (r.dest ? `-${r.remote ? 'R' : 'L'} ${r.src}:${r.dest}` : `-D ${r.src}`)).join('\n');

/** The port a rule listens on (the backend allows one rule per port and direction). */
export const listenPort = (src: string) => Number(src.slice(src.lastIndexOf(':') + 1));
