/** A field outside `view` is being typed in: an automatic reconnect must not take the focus. */
export function typingElsewhere(
  focused: { tagName: string; isContentEditable?: boolean } | null,
  view: { contains(node: never): boolean },
): boolean {
  return !!focused
    && (focused.tagName === 'INPUT' || focused.tagName === 'TEXTAREA' || !!focused.isContentEditable)
    && !view.contains(focused as never);
}
