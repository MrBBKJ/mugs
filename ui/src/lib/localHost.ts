// Tabs on this computer (no host in the file): the user's shell or a serial port. They stand
// where a host id does; ids are UUIDs, so the two never meet.

export type LocalTarget = { kind: 'shell' } | { kind: 'serial'; port: string; baud: number };

export const SHELL_HOST = 'local';
export const BAUDS = [1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];

export const serialHost = (port: string, baud: number) => `serial:${baud}:${port}`;

export function localTarget(host: string): LocalTarget | null {
  if (host === SHELL_HOST) return { kind: 'shell' };
  const m = /^serial:(\d+):(.+)$/.exec(host);
  return m ? { kind: 'serial', port: m[2], baud: Number(m[1]) } : null;
}
