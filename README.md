<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/banner-dark.png">
    <img src="docs/banner.png" width="480" alt="Mugs">
  </picture>
</h1>

<img src="https://img.shields.io/badge/version-0.7.0-3cc8b4" alt="version 0.7.0">
<img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="license MIT OR Apache-2.0">
<img src="https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-lightgrey" alt="platform Linux, Windows, macOS">
<img src="https://img.shields.io/badge/protocols-SSH%20%7C%20Telnet%20%7C%20RDP-5b6b7d" alt="protocols SSH, Telnet, RDP">

SSH, Telnet and RDP session manager for administrators who work with many servers, old ones
included (IBM AIX, for example). Hosts sit in a folder tree on the left, sessions open as tabs on
the right. Built with Rust, Tauri 2 and Svelte 5.

The interface is in English and Polish: it follows the system language and can be switched in
Settings. [Polski opis](README.pl.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/main-en-dark.webp">
  <img src="docs/assets/img/main-en-light.webp" alt="Mugs with the host tree on the left and two SSH sessions side by side: AIX on the left, Debian on the right">
</picture>

## Features

- **SSH:** key file, SSH agent, password, SSH certificates (with their validity on the host and a
  warning before they end) or Kerberos (experimental); trusted certificate authorities; jump hosts; an opt-in mode with legacy algorithms
  for old servers; SFTP file panel next to the session (on Linux files and folders can be dragged onto it); port forwarding per host, local (`-L`)
  and remote (`-R`); automatic reconnect.
- **Telnet:** own RFC 854 client with terminal type and window size negotiation, shown with a
  warning.
- **RDP:** built-in client (IronRDP) in a separate process, with the server's sound, text, image
  and file clipboard (whole folders too), and resizing with the window. Files copied on the server
  go straight to this computer's clipboard or wait until you save them. A host can be allowed to use
  this computer's smart cards and YubiKey (PIV), once you allow it on this computer; a browser on
  the server can sign in with a FIDO2 key plugged in here, asking each time. Folders and printers
  of this computer can be shared with the server (folders read-only or writable); full screen,
  scaling per host and a low-bandwidth mode. Sign-in with Kerberos (experimental). On Windows also the
  system client (`mstsc`), standalone or inside a tab.
- **Terminal:** xterm.js; search in the output; key maps for VT100, VT220, VT320, aixterm and SCO
  with a visual editor; user-defined keys (UDK); character sets such as ISO-8859-2, CP852 and
  CP1250.
- **Working with many sessions:** split a tab side by side or one under the other, or put up to
  16 sessions in a grid; save the layout under a name; notes for every connection; type into several at once; saved commands; a notice when a long command
  finishes; session logs to a folder.
- **Host file:** one file encrypted with a master password (Argon2id + XChaCha20-Poly1305),
  automatic lock, optional unlock with a YubiKey.
- **Sync:** the host file can live in a shared folder; when two copies differ you pick a version.
- **Import and export:** from mRemoteNG (with passwords), `~/.ssh/config` and `.rdp` files; hosts,
  folders and settings you pick can be exported to a file and imported on another computer.
- **Look and keys:** light, dark and custom themes, the terminal's own look per host, a tab
  colour per host or folder, and shortcuts you can change. Moving between tabs and panes works
  inside a session too. macOS shows its own keys (⌘ ⌥ ⇧).

What a host does by itself after login (its commands and port forwarding), and what an RDP server
gets from this computer (smart cards and, on Linux and macOS, folders and printers; with the Windows client also
drives and printers), works on a computer only after you allow it there, and Mugs asks again when any
of it changes.

Passwords never reach the interface or the logs. Data from servers (RDP clipboard, Telnet, synced
files) is treated as untrusted and size-limited.

The key map editor shows which PC key sends which VT220 key.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/keymap-en-dark.webp">
  <img src="docs/assets/img/keymap-en-light.webp" alt="Key map editor: the VT220 keyboard above the PC keyboard, F1 mapped to PF1">
</picture>

Themes for the program, and the default terminal look that hosts inherit.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/appearance-en-dark.webp">
  <img src="docs/assets/img/appearance-en-light.webp" alt="Settings, Appearance: six program themes and the default terminal look">
</picture>

## Download

Packages for each version are on the [Releases](../../releases) page, with SHA-256 checksums:

- **Linux:** `.deb` and `.AppImage` (an Arch Linux `PKGBUILD` is in `packaging/arch`). For RDP video
  on the graphics card install `gstreamer1.0-plugins-bad` (Mugs names the package if it is missing);
  without it the processor does the work. Printers on an RDP server need CUPS' `lp`
- **Windows:** installer `.exe`
- **macOS:** `.dmg` for Apple Silicon and Intel

From 0.6 on, GitHub also confirms that a package was built from this repository. To check a
file you downloaded: `gh attestation verify <file> --repo MrBBKJ/mugs`.

Mugs tells you about a new version: once a day it asks GitHub for the number of the newest release,
sends nothing about you or your hosts, and installs nothing. To turn it off: Settings, About, New
versions.

The packages are not code-signed, so the system warns on first start. On Windows choose
"More info", then "Run anyway". On macOS try to open it once, then
choose "Open Anyway" in System Settings, Privacy & Security.

## Status

Version 0.7.0. Linux, Windows and macOS are supported alike.

Found a security problem? Please report it privately, see [SECURITY.md](SECURITY.md).

## Building

Requirements everywhere: Rust stable and Node.js 22+ with npm.

- **Linux:** `webkit2gtk-4.1`, `libsoup-3.0`, `gtk3`, `librsvg`, a C compiler and `pkg-config`.
- **Windows:** Visual Studio Build Tools with "Desktop development with C++" (MSVC and the Windows
  SDK); WebView2 (included in Windows 10 and 11).
- **macOS:** Xcode Command Line Tools (`xcode-select --install`).

```bash
npm ci
```

```bash
npm run tauri dev
```

Packages (Linux; use `nsis` on Windows):

```bash
npm run package -- --bundles deb,appimage
```

On macOS build the app, then the disk image with
[dmgbuild](https://pypi.org/project/dmgbuild/) (`pip install --require-hashes --only-binary :all: -r packaging/macos/dmg-requirements.txt`):

```bash
npm run package -- --bundles app && packaging/macos/build-dmg.sh
```

`.github/workflows/package.yml` builds packages for Linux, Windows and macOS (Apple Silicon and
Intel) by hand, and on a `v*` tag also publishes them with checksums as a GitHub release.

### Checks (the same as CI)

```bash
npm run check && npm run test:ui && npm run build && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
```

The RDP process is a separate Cargo workspace (`crates/rdp`), because IronRDP and russh need
incompatible dependency versions. Its tests start the RDP test server, a third workspace
(`crates/rdp-testserver`) that never goes into a release. CI checks both as well:

```bash
cargo fmt --manifest-path crates/rdp/Cargo.toml --check && cargo clippy --manifest-path crates/rdp/Cargo.toml --all-targets --locked -- -D warnings && cargo test --locked --manifest-path crates/rdp/Cargo.toml --target-dir target
cargo fmt --manifest-path crates/rdp-testserver/Cargo.toml --check && cargo clippy --manifest-path crates/rdp-testserver/Cargo.toml --all-targets --locked -- -D warnings
```

CI also runs `cargo deny check`, `cargo audit` and `npm audit` (see `.github/workflows/ci.yml`).

## Layout

| Path | What it is |
|---|---|
| `crates/app` | Tauri layer: sessions, settings, file lock |
| `crates/vault` | encrypted host file |
| `crates/model` | host tree, inheritance, key maps |
| `crates/ssh`, `crates/telnet` | protocol clients |
| `crates/tcp` | connecting, shared by SSH, Telnet and RDP |
| `crates/rdp`, `crates/rdp-proto` | RDP process and its protocol |
| `crates/rdp-testserver` | RDP server for the RDP tests (not shipped) |
| `crates/h264` | H.264 video of RDP sessions, decoded by the system |
| `crates/sync` | change and conflict detection for synced files |
| `crates/mstsc`, `crates/keygrab` | Windows system RDP client and key capture |
| `crates/yubikey` | YubiKey unlock, FIDO2 security keys |
| `crates/scard` | smart cards (PC/SC) for RDP sessions |
| `crates/gss` | Kerberos sign-in with the system's ticket (GSS-API, SSPI) |
| `crates/lang` | Polish and English texts of the backend |
| `ui/` | Svelte frontend |
| `packaging/` | Linux (deb, AppImage, Arch Linux) and macOS disk image packaging |

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

The fonts that come with it, Inter and JetBrains Mono, are under the SIL Open Font License 1.1
([LICENSE-FONTS](LICENSE-FONTS)).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.
