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
export function inOwnNotes(view: Element | undefined): boolean {
  const notes = document.activeElement?.closest('.notes');
  return !!notes && notes.closest('.slot') === view?.closest('.slot');
}
