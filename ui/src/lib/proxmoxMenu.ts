// The texts of Proxmox that the window and the host tree share.
import { PROTOCOLS, type ProxmoxError, type ProxmoxVm } from './api';
import type { MenuItem } from './ContextMenu.svelte';
import { t } from './i18n';
import { DIRECT, type Direct } from './proxmox';

/** Console, SSH, RDP and VNC of a machine. */
export const connectItems = (v: ProxmoxVm, console: () => void, direct: (p: Direct) => void): MenuItem[] => [
  { label: t('main.proxmox.console'), icon: 'terminal', disabled: v.status === 'stopped', action: console },
  ...DIRECT.map((p): MenuItem => ({ label: PROTOCOLS[p].label, icon: p === 'ssh' ? 'plug' : 'monitor', action: () => direct(p) })),
];

export function said(e: unknown): string {
  const p = e as ProxmoxError;
  if (p?.kind === 'changedCert') return t('main.proxmox.changed', { server: p.server, hex: p.hex });
  if (p?.kind === 'failed') return p.message;
  // A question asked twice: the answer did not hold.
  return String((e as { message?: string })?.message ?? e);
}
