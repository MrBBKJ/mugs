# vnc-rs 0.6.1 with Mugs' changes

A copy of the crate from crates.io (MIT or Apache-2.0, see the licence files), used through
`[patch.crates-io]`. Changed, and only this:

- Extended Clipboard: the pseudo-encoding, cut text with a negative length, and raw bytes in
  both directions (`VncEvent::CutText`, `X11Event::CutText`), so that the clipboard carries
  UTF-8. The messages inside are handled by the program (`crates/app/src/vnc/clipboard.rs`).
- The queue of what is to be sent to the server holds 64 messages, not 4096
  (`INPUT_CHANNEL_SIZE`): a server that stops reading cannot make us pile up clipboard texts.
- `VncError::NoSecurityType`, so that a server offering only Apple's login can be asked for.
- The ZRLE decoder (`src/codec/zrle.rs`) is our own (RFC 6143, 7.7.6). It unpacks in constant
  memory, skips at most 64 KiB of extra data after a rectangle and accepts only 32-bit
  little-endian formats.
- `RFB 003.889` (macOS) is answered with 3.8, with or without a user name. A refused VNC
  password with no reason given is `WrongPassword`.
- A clipboard text of the server over 1 MiB is read and thrown away, not an error.
- A failed write no longer stops the reading: the input queue closes and the rest of what the
  server said is decoded.
- Apple's password is kept in `Zeroizing`; a name or password over 63 bytes is
  `VncError::ArdTooLong` instead of being cut.
- Added dependency: `zeroize`. Removed: the old ZRLE tests and `ZlibReader::read_u8`, which
  only the old decoder used.

Examples, tests and their dependencies are not copied; `#[cfg(test)]` modules left in `src`
refer to the old API. When updating, `cargo audit` does not check a patched crate: watch the
advisories for `vnc-rs` by hand.
