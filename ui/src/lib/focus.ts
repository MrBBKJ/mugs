/** A field outside `view` is being typed in: an automatic reconnect must not take the focus. */
export function typingElsewhere(
  focused: { tagName: string; isContentEditable?: boolean } | null,
  view: { contains(node: never): boolean },
): boolean {
  return !!focused
    && (focused.tagName === 'INPUT' || focused.tagName === 'TEXTAREA' || !!focused.isContentEditable)
    && !view.contains(focused as never);
}

/** A note is being typed beside this very session: what happens there must not take the keyboard. */
export function inOwnNotes(view: Element | undefined, focused: Element | null = document.activeElement): boolean {
  const notes = focused?.closest('.notes');
  return !!notes && notes.closest('.slot') === view?.closest('.slot');
}

type Doc = Pick<Document, 'activeElement' | 'hasFocus' | 'querySelector'>;

/** A desktop may take the focus by itself: nothing is typed or asked elsewhere. A field left
 *  focused in a hidden tab is not being typed in. */
export function mayFocus(view: Element, doc: Doc = document): boolean {
  const el = doc.activeElement;
  return !doc.querySelector('dialog[open], [role="menu"]') && !inOwnNotes(view, el)
    && (el?.checkVisibility?.({ visibilityProperty: true }) === false || !typingElsewhere(el, view));
}

/** ... and spread over every monitor: its windows take the keyboard, so only while it has it. */
export function maySpread(keyboard: boolean, view: Element, doc: Doc = document): boolean {
  return keyboard && doc.hasFocus() && mayFocus(view, doc);
}
