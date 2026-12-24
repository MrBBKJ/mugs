import type { RdpCombo, VncInput } from './api';

/** The keys of a combo as VNC input: pressed in order, let go in reverse.
 *  On a Mac the backend reads Command as Alt and Option as a third level (`vnc.rs`). */
export function vncCombo(combo: RdpCombo, mac: boolean): VncInput[] {
  const ctrl = ['ControlLeft', 'Control'];
  const alt = mac ? ['MetaLeft', 'Meta'] : ['AltLeft', 'Alt'];
  const keys = {
    ctrlAltDel: [ctrl, alt, ['Delete', 'Delete']],
    win: [mac ? ['MetaRight', 'Meta'] : ['MetaLeft', 'Meta']],
    altTab: [alt, ['Tab', 'Tab']],
    ctrlEsc: [ctrl, ['Escape', 'Escape']],
    printScreen: [['PrintScreen', 'PrintScreen']],
  }[combo];
  const send = (down: boolean) => ([code, key]: string[]): VncInput => ({ Key: { code, key, down } });
  return [...keys.map(send(true)), ...keys.reverse().map(send(false))];
}
