<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/banner-dark.png">
    <img src="docs/banner.png" width="480" alt="Mugs">
  </picture>
</h1>

<img src="https://img.shields.io/badge/version-0.9.0-3cc8b4" alt="version 0.9.0">
<img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="license MIT OR Apache-2.0">
<img src="https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-lightgrey" alt="platform Linux, Windows, macOS">
<img src="https://img.shields.io/badge/protocols-SSH%20%7C%20Telnet%20%7C%20RDP%20%7C%20VNC-5b6b7d" alt="protocols SSH, Telnet, RDP, VNC">

SSH, Telnet, RDP and VNC in one window, for administrators who look after many servers, old ones
included (IBM AIX, for example). Hosts sit in a folder tree, sessions open in tabs, and passwords
stay in one encrypted file. Runs on Linux, Windows and macOS, in English and Polish.

[Website](https://mrbbkj.github.io/mugs/) | [Download](#download) | [Polski](README.pl.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/main-en-dark.webp">
  <img src="docs/assets/img/main-en-light.webp" alt="Mugs with the host tree on the left and two SSH sessions side by side: AIX and Debian">
</picture>

## Download

Packages are on the [Releases](../../releases) page, with SHA-256 checksums.

| System | Package | First start |
|---|---|---|
| Linux, x86-64 | `.deb` or `.AppImage`; `PKGBUILD` for Arch Linux in `packaging/arch` | |
| Windows 10 and 11, x86-64 | `.exe` installer | "More info", then "Run anyway" |
| macOS, Apple Silicon (M1 and newer) | `.dmg` | Try to open Mugs once, then "Open Anyway" in System Settings, Privacy & Security. Allow Local Network access when asked |

The system warns on first start because the packages are not code-signed.

**From a terminal and from links:** `mugs name` searches your hosts, and `ssh://` and `rdp://` links open in Mugs.
Nothing connects until you confirm it, and a link with a password in it is refused. The Windows installer and the
Linux packages set up the `mugs` command themselves. On macOS add to `~/.zshrc`:

```sh
mugs() { open -na Mugs --args "$@"; }
```

For an AppImage, link it into a folder of your `PATH`:

```sh
ln -s ~/Applications/Mugs.AppImage ~/.local/bin/mugs
```

**Updating from a version older than 0.7.1:** the hosts file gets a new format, and older versions cannot open it
afterwards. Update every computer that shares the file.

**How far it is tested:** Mugs is developed on Linux. Automated tests run on all three systems, but
the Windows and macOS builds have not been tested by hand yet.

## Features

- **SSH:** keys, SSH agent, passwords, certificates, one-time codes (2FA), jump hosts, port
  forwarding (`-L`, `-R`, `-D`) with a Tunnels view to switch each rule on and off
- **SFTP:** files next to the terminal; download whole folders, drag files in to upload
- **RDP:** sound, clipboard with files, several monitors, shared folders, printers and smart cards
- **VNC and Telnet:** built-in clients, clearly marked as not encrypted
- **Many sessions at once:** split tabs, a grid of up to 16, typing into several together, saved
  commands and workspaces
- **Old systems:** key maps for VT100, VT220, VT320, aixterm and SCO, older character sets, legacy
  SSH algorithms when you turn them on
- **Proxmox VE:** virtual machines and containers in the host tree, with console, start and shutdown
- **Add-ons:** resource monitor, services and logs, Docker, disks, network, updates, security
- **Import:** mRemoteNG with passwords, PuTTY, RDCMan, `~/.ssh/config`, `.rdp` files
- **Links:** Ctrl+click (⌘+click on a Mac) opens a web address from the terminal
- **Window and tray:** Mugs draws its own title bar (the system one is an option in Settings); an icon
  in the system tray shows the state and offers Show window, Lock and Quit
- **Also:** local terminal, serial port, notes, session logs, themes, your own shortcuts

More about each in [Details](#details).

## Security

- The hosts file is encrypted with your master password (Argon2id, XChaCha20-Poly1305). It can lock
  itself, and a YubiKey can open it.
- Saved passwords never reach the interface or the error log.
- What a hosts file would make a computer do (port forwarding, commands after login, sharing
  folders or smart cards, RDP without NLA) waits until you allow it on that computer. After a change
  Mugs asks again.
- Data from servers and synced files is treated as untrusted and limited in size.
- Telnet and VNC are not encrypted, and a VNC server is not checked.

Found a security problem? Report it privately, see [SECURITY.md](SECURITY.md).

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

`.github/workflows/package.yml` builds packages for Linux, Windows and macOS (Apple Silicon)
by hand, and on a `v*` tag also publishes them with checksums as a GitHub release.

## Details

### SSH and SFTP

- Login with a key file, the SSH agent, a password, a certificate or Kerberos (experimental).
  Certificates show how long they are valid and Mugs warns before they end. You can trust
  certificate authorities.
- Questions from the server work: one-time codes, and a new password when the server demands one.
- Port forwarding is set per host. The SOCKS5 tunnel (`-D`) listens on this computer only. Tunnels…
  in the menu lists the rules of an open session, and each one can be switched on or off there.
- The SFTP panel can follow the folder of the terminal. Mugs asks before it replaces a file on the
  server.
- SSH, Telnet and RDP hosts can be set to reconnect after a drop.

### RDP

- The built-in client (IronRDP) runs in a separate process. The desktop resizes with the window,
  goes full screen, moves to a window of its own or spreads over several monitors. There is scaling
  per host and a mode for slow links.
- The clipboard carries text, images, files and whole folders. Files copied on the server go to this
  computer's clipboard at once or wait until you save them.
- Shared folders are read-only or writable. Printers are shared on Linux (needs `lp` from CUPS) and
  macOS; on Windows through the system client.
- Smart cards and a YubiKey (PIV) of this computer can be used on the server. A browser there can
  sign in with a FIDO2 key plugged in here; you are asked each time.
- On Windows the system client (`mstsc`) works too, on its own or inside a tab.
- Sign-in with Kerberos is experimental.
- A server without NLA is refused unless the host has "Allow without NLA" turned on. The password
  then goes to the server inside TLS, checked only by its certificate.
- KDE's remote desktop server needs that option, and H.264 on the server (on Fedora, for example,
  the full ffmpeg from RPM Fusion).
- On Linux, install `gstreamer1.0-plugins-bad` to decode RDP video on the graphics card. Mugs names
  the right package if it is missing; without it the processor does the work.

### VNC and Telnet

- VNC signs in with a password, or with the account of macOS screen sharing, and has a text
  clipboard.
- Telnet is Mugs' own RFC 854 client. It negotiates the terminal type and window size.

### Terminal and keys

- Search in the output, keys programmed by the server (UDK), character sets such as ISO-8859-2,
  CP852 and CP1250.
- The key map editor shows which PC key sends which VT220 key:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/keymap-en-dark.webp">
  <img src="docs/assets/img/keymap-en-light.webp" alt="Key map editor: the VT220 keyboard above the PC keyboard, F1 mapped to PF1">
</picture>

### Sessions and look

- Quick connect takes `user@host`, `host:port`, `telnet://host` or `rdp://host` and does not save the
  host.
- Mugs can notify you when a long command finishes and write sessions to a folder.
- Themes are light, dark or your own. A host can have its own terminal look, a host or folder its own
  tab colour.

### Proxmox VE and add-ons

- With an API token, the machines of a Proxmox VE server appear under it. Open the screen of a virtual
  machine or the terminal of a container, connect by SSH, RDP or VNC, start, shut down or power off.
- Add-ons run on the server of an SSH session. The official ones are made for Linux servers; Docker
  also works on macOS.
- An add-on is downloaded from a repository, shows its commands and runs only after you approve it on
  this computer. The seven official ones are in `addons/` and are checked against SHA-256 sums built
  into the program. Others come from a GitHub repository with a `mugs-addon.json` file.

### Hosts file

- The file can live in a shared folder. When two copies differ, you pick the version host by host.
- Mugs keeps the last three versions of the file. Settings shows what restoring one would change.
- Hosts, folders and settings you choose can be exported to a file and imported on another computer.
- After a password change Mugs asks whether to delete the copies on this computer that still open with
  the old password.

### Updates, error log and package origin

- Once a day Mugs asks GitHub for the number of the newest release. It sends nothing about you or
  your hosts and installs nothing. To turn it off: Settings, About, New versions.
- The error log stays on your computer and holds only fixed codes and numbers. Copy it from Settings,
  About for a bug report.
- To check that a package was built on GitHub from this repository:
  `gh attestation verify <file> --repo MrBBKJ/mugs`.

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

### Layout

| Path | What it is |
|---|---|
| `crates/app` | Tauri layer: sessions, settings, file lock |
| `crates/vault` | encrypted host file |
| `crates/model` | host tree, inheritance, key maps |
| `crates/ssh`, `crates/telnet` | protocol clients |
| `crates/local` | the local terminal and the serial port |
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
| `addons/` | the official add-ons |
| `vendor/` | changed copy of the VNC library |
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
