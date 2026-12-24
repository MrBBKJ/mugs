// Proxmox: the address to suggest, the questions a call asks before it goes through, and what
// a machine offers (the Proxmox window and the host tree).
import type { ProxmoxAction, ProxmoxAddresses, ProxmoxAnswers, ProxmoxError, ProxmoxVm } from './api';

export const DIRECT = ['ssh', 'rdp', 'vnc'] as const;
export type Direct = (typeof DIRECT)[number];
export const ACTIONS: Record<ProxmoxVm['status'], ProxmoxAction[]> = {
  running: ['shutdown', 'stop'], stopped: ['start'], unknown: ['start', 'shutdown', 'stop'],
};

/** By the name shown; one row per number (the server's numbers are not checked to be unique). */
export function sortVms(vms: ProxmoxVm[]): ProxmoxVm[] {
  const shown = (v: ProxmoxVm) => v.name || String(v.vm);
  return [...new Map(vms.map((v) => [v.vm, v])).values()]
    .sort((a, b) => shown(a).localeCompare(shown(b), undefined, { numeric: true }) || a.vm - b.vm);
}

export type ProxmoxQuestion = Extract<ProxmoxError, { kind: 'approve' | 'unknownCert' }>;

/** `https://host:8006` for a host's address (the port is said: without one it means 443). */
export function urlHint(address: string | null | undefined): string {
  const a = address?.trim() || 'host';
  return `https://${a.includes(':') ? `[${a}]` : a}:8006`;
}

/** Runs `call`, asking and repeating with the answer. `undefined`: the user said no. Anything
 *  else it throws, a question already answered too (no loop). */
export async function answering<T>(call: (a: ProxmoxAnswers) => Promise<T>, ask: (q: ProxmoxQuestion) => Promise<boolean>): Promise<T | undefined> {
  const answers: ProxmoxAnswers = {};
  for (;;) {
    try {
      return await call({ ...answers });
    } catch (e) {
      const q = e as ProxmoxError;
      if (q?.kind === 'approve' && answers.approve !== q.digest) {
        if (!(await ask(q))) return undefined;
        answers.approve = q.digest;
      } else if (q?.kind === 'unknownCert' && answers.trust !== q.fingerprint) {
        if (!(await ask(q))) return undefined;
        answers.trust = q.fingerprint;
      } else throw e;
    }
  }
}

/** A machine's console stands where a host id does (as `localHost.ts`); host ids are UUIDs.
 *  The name comes last: it may hold `:`. */
export interface ConsoleTarget { host: string; vm: number; type: 'qemu' | 'lxc'; name: string }

export const consoleHost = (c: ConsoleTarget) => `pve:${c.host}:${c.vm}:${c.type}:${c.name}`;

export function consoleTarget(id: string): ConsoleTarget | null {
  const m = /^pve:([^:]+):(\d+):(qemu|lxc):(.*)$/s.exec(id);
  return m ? { host: m[1], vm: Number(m[2]), type: m[3] as ConsoleTarget['type'], name: m[4] } : null;
}

/** The host saved for this machine and protocol (`ids`: hosts of that protocol).
 *  shortcut: reads the settings of each in turn; put the link into the tree if this gets slow. */
export async function savedHost(
  ids: string[], server: string, vm: number, settings: (id: string) => Promise<{ proxmoxHost: string | null; vm: number | null }>,
): Promise<string | undefined> {
  for (const id of ids) {
    const s = await settings(id);
    if (s.proxmoxHost === server && s.vm === vm) return id;
  }
}

/** The machine's saved host (its id), or else what a new one starts with. `undefined`: the user
 *  said no to a question. `ids`: hosts of `protocol`. */
export async function directTo(
  calls: {
    proxmoxSettings: (id: string) => Promise<{ proxmoxHost: string | null; vm: number | null }>;
    proxmoxAddresses: (host: string, vm: number, a: ProxmoxAnswers) => Promise<ProxmoxAddresses>;
  },
  ids: string[], server: string, v: ProxmoxVm, protocol: Direct, ask: (q: ProxmoxQuestion) => Promise<boolean>,
) {
  const id = await savedHost(ids, server, v.vm, calls.proxmoxSettings);
  if (id) return id;
  const found = await answering((a) => calls.proxmoxAddresses(server, v.vm, a), ask);
  return found && { name: v.name || String(v.vm), protocol, proxmoxHost: server, vm: v.vm, ...found };
}
