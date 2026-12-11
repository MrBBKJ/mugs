# Mugs

SSH, Telnet and RDP session manager for administrators who work with many servers, old ones
included (IBM AIX, for example). Hosts sit in a folder tree on the left, sessions open as tabs on
the right. Built with Rust, Tauri 2 and Svelte 5.

[Polski opis](README.pl.md) · The interface is in English and Polish: it follows the system
language and can be switched in Settings.

## Features

- **SSH:** key file, SSH agent or password; jump hosts; an opt-in mode with legacy algorithms
  for old servers; SFTP file panel next to the session.
- **Telnet:** own RFC 854 client with terminal type and window size negotiation, shown with a
  warning.
- **RDP:** built-in client (IronRDP) in a separate process, with text, image and file clipboard
  and resizing with the window. On Windows also the system client (`mstsc`), standalone or inside
  a tab.
- **Terminal:** xterm.js; key maps for VT100, VT220, VT320, aixterm and SCO with a visual editor;
  user-defined keys (UDK); character sets such as ISO-8859-2, CP852 and CP1250; two sessions side
  by side.
- **Host file:** one file encrypted with a master password (Argon2id + XChaCha20-Poly1305),
  automatic lock, optional unlock with a YubiKey.
- **Sync:** the host file can live in a shared folder; when two copies differ you pick a version.
- **Import:** from mRemoteNG (with passwords) and from `~/.ssh/config`.

Passwords never reach the interface or the logs. Data from servers (RDP clipboard, Telnet, synced
files) is treated as untrusted and size-limited.

## Status

Version 0.5.2. Linux is the main platform. Windows packages are built, but get less testing on
real Windows; macOS builds are experimental.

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
[dmgbuild](https://pypi.org/project/dmgbuild/) (`pip install dmgbuild==1.6.7`):

```bash
npm run package -- --bundles app && packaging/macos/build-dmg.sh
```

All packages from one Mac (Apple Silicon), into `wydanie/<version>/{macos,windows,linux}/`:

```bash
scripts/build-all.sh
```

Or one at a time: `scripts/build-mac.sh [arm64|x64|all]` (zipped `Mugs.app`, plus a `.dmg` when
dmgbuild is installed), `scripts/build-windows.sh` (NSIS installer and a portable zip, cross-built;
needs `brew install llvm makensis` and the MSVC CRT and SDK from
`xwin --accept-license splat --output ~/.xwin`), `scripts/build-linux.sh [x64|arm64]` (`.deb` and
`.AppImage` built in a Podman container from `packaging/linux/Containerfile`).

`.github/workflows/package.yml` builds packages for Linux, Windows and macOS (Apple Silicon and
Intel) by hand, and on a `v*` tag also publishes them with checksums as a GitHub release.
Packages are not code-signed.

### Checks (the same as CI)

```bash
npm run check && npm run test:ui && npm run build && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
```

The RDP process is a separate Cargo workspace (`crates/rdp`), because IronRDP and russh need
incompatible dependency versions:

```bash
cargo test --locked --manifest-path crates/rdp/Cargo.toml --target-dir target
```

## Layout

| Path | What it is |
|---|---|
| `crates/app` | Tauri layer: sessions, settings, file lock |
| `crates/vault` | encrypted host file |
| `crates/model` | host tree, inheritance, key maps |
| `crates/ssh`, `crates/telnet` | protocol clients |
| `crates/rdp`, `crates/rdp-proto` | RDP process and its protocol |
| `crates/sync` | change and conflict detection for synced files |
| `crates/mstsc`, `crates/keygrab` | Windows system RDP client and key capture |
| `crates/yubikey` | YubiKey unlock |
| `ui/` | Svelte frontend |
| `packaging/` | deb, Arch Linux and Windows MSI packaging |

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.
