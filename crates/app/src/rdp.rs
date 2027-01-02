//! RDP runs in the separate `mugs-rdp` process (crates/rdp); this side starts
//! it, keeps the pinned server keys and turns its events into frames for the webview.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use rdp_proto::{Connect, Event, Request};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use zeroize::Zeroize;

/// Frame message kinds sent to the webview (first byte of the 12-byte header).
pub const FRAME: u8 = 0;
pub const RESIZED: u8 = 1;
/// Pointer image: x/y = click point, w/h = size, then RGBA.
pub const POINTER: u8 = 2;
pub const POINTER_DEFAULT: u8 = 3;
pub const POINTER_HIDDEN: u8 = 4;
/// The server copied files: the payload is their list as JSON (`[{name, size}]`, safe names).
pub const FILES: u8 = 5;
/// Sound: x/y = the rate in Hz (low, high 16 bits), w = channels, then 16-bit LE PCM.
pub const AUDIO: u8 = 6;
/// Linux: a GStreamer plugin for RDP video is missing; the payload is its package's name.
pub const PLUGIN: u8 = 7;
/// The question about a security key as JSON (`security_key::Prompt`), or `null`: none.
pub const SECURITY_KEY: u8 = 8;
/// The server measured the link: x = 1 weak (suggest a slower mode), 0 good again.
pub const WEAK_LINK: u8 = 9;
/// A print job was lost; the data is the queue's name (UTF-8).
pub const PRINT_FAILED: u8 = 10;
/// To the tab only: x = 1 the picture left for the session's own window, 0 it is back.
pub const VIEW: u8 = 11;
/// The tab's sound is muted (x = 1): told to the window.
pub const MUTED: u8 = 12;
/// To the session's windows only: x = 1 the hosts file is locked, they cover the desktop.
pub const LOCKED: u8 = 13;
/// Largest desktop side the webview will size a canvas for (as in the RDP process).
pub(crate) const MAX_SIDE: u16 = 8192;

pub struct Proc {
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub child: Child,
}

/// The RDP binary next to the app's own executable.
fn exe() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = me.with_file_name(format!("mugs-rdp{}", std::env::consts::EXE_SUFFIX));
    if path.exists() {
        Ok(path)
    } else {
        Err(tr!(
            "Brak programu {} (zbuduj: cargo build --manifest-path crates/rdp/Cargo.toml).",
            "The program {} is missing (build it: cargo build --manifest-path crates/rdp/Cargo.toml).",
            path.display()
        ))
    }
}

/// The RDP process of an AppImage takes this computer's libraries first: GStreamer's plugins
/// (sound, the graphics card) are the system's and do not load into the older GStreamer and
/// GLib of the image. The image's stay for what the system does not have.
fn rdp_process() -> Result<Command, String> {
    let mut command = Command::new(exe()?);
    if cfg!(target_os = "linux") && std::env::var_os("APPIMAGE").is_some() {
        let set = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
        if let Some(path) = system_libs_first(&set, |d| d.is_dir()) {
            command.env("LD_LIBRARY_PATH", path);
        }
    }
    Ok(command)
}

fn system_libs_first(
    set: &std::ffi::OsStr,
    is_dir: impl Fn(&std::path::Path) -> bool,
) -> Option<std::ffi::OsString> {
    let system = ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"]
        .into_iter()
        .map(PathBuf::from)
        .filter(|d| is_dir(d));
    let image = std::env::split_paths(set).filter(|p| !p.as_os_str().is_empty());
    std::env::join_paths(system.chain(image)).ok()
}

/// Print queues of this computer (CUPS), the system's default one first; none when `lpstat`
/// is missing, fails or takes too long.
pub async fn printers() -> Vec<String> {
    async fn lpstat(arg: &str) -> String {
        let mut command = Command::new("/usr/bin/lpstat");
        command.arg(arg).env("LC_ALL", "C").stdin(Stdio::null());
        // An AppImage's own libraries are not for the system's programs.
        if std::env::var_os("APPIMAGE").is_some() {
            command.env_remove("LD_LIBRARY_PATH");
        }
        let output = command.kill_on_drop(true).output();
        match tokio::time::timeout(std::time::Duration::from_secs(5), output).await {
            Ok(Ok(o)) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
            _ => String::new(),
        }
    }
    let (all, default) = tokio::join!(lpstat("-e"), lpstat("-d"));
    queues(&all, &default)
}

/// `lpstat -e` (a name per line) and `lpstat -d`. A name that `lp` could take for an option
/// is left out.
fn queues(all: &str, default: &str) -> Vec<String> {
    let mut names: Vec<String> = all
        .lines()
        .map(str::trim)
        .filter(|n| !n.is_empty() && !n.starts_with('-'))
        .map(String::from)
        .collect();
    let default = default.trim().strip_prefix("system default destination: ");
    if let Some(i) = names.iter().position(|n| Some(n.as_str()) == default) {
        names[..=i].rotate_right(1);
    }
    names
}

/// Pinned RDP server keys, one `host:port SHA256:...` per line.
pub struct KnownCerts(pub PathBuf);

impl KnownCerts {
    /// The recorded fingerprint and its 1-based line, if any. A file that exists but cannot
    /// be read is an error, never "unknown host" (that would turn into a first-use prompt);
    /// so are two different fingerprints for one server.
    pub fn lookup(&self, host: &str, port: u16) -> std::io::Result<Option<(usize, String)>> {
        let wanted = Some((tcp::canonical(host), port));
        let text = match std::fs::read_to_string(&self.0) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut found: Option<(usize, String)> = None;
        for (i, line) in text.lines().enumerate() {
            let Some((key, fp)) = line.split_once(' ') else {
                continue;
            };
            if server_key(key) != wanted {
                continue;
            }
            match &found {
                None => found = Some((i + 1, fp.trim().to_string())),
                Some((first, known)) if known != fp.trim() => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        tr!(
                            "różne klucze tego serwera w wierszach {first} i {}: usuń błędny w Ustawieniach",
                            "different keys for this server on lines {first} and {}: remove the wrong one in Settings",
                            i + 1
                        ),
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(found)
    }

    /// Adds `host:port fingerprint`. The host comes from a synced file and the fingerprint
    /// from the RDP process (which parses server data): both are checked, so neither can add
    /// a line about another server.
    pub fn learn(&self, host: &str, port: u16, fingerprint: &str) -> std::io::Result<()> {
        if model::check_address(host) != Ok(host) || !fingerprint_shape(fingerprint) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                trs!(
                    "nieprawidłowy adres albo odcisk",
                    "invalid address or fingerprint"
                ),
            ));
        }
        let _pin = ssh::known_hosts::PIN_FILES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Read again under the lock: two tabs may have asked about a new server at once.
        if let Some((_, known)) = self.lookup(host, port)? {
            return if known == fingerprint {
                Ok(())
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    trs!(
                        "dla tego serwera zapisano już inny klucz",
                        "another key is already saved for this server"
                    ),
                ))
            };
        }
        if let Some(dir) = self.0.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = vault::open_private(
            std::fs::OpenOptions::new()
                .read(true)
                .append(true)
                .create(true),
            &self.0,
        )?;
        // A last line without its end would swallow the new one.
        let len = file.metadata()?.len();
        let mut last = *b"\n";
        if len > 0 {
            use std::io::{Read as _, Seek as _, SeekFrom};
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
        }
        let sep = if last[0] == b'\n' { "" } else { "\n" };
        writeln!(file, "{sep}{host}:{port} {fingerprint}")
    }
}

/// `host:port` as compared: see [`tcp::canonical`].
pub(crate) fn server_key(server: &str) -> Option<(String, u16)> {
    let (host, port) = server.rsplit_once(':')?;
    Some((tcp::canonical(host), port.parse().ok()?))
}

/// `SHA256:` and 43 base64 characters (32 bytes, unpadded), as the RDP process writes it.
fn fingerprint_shape(fp: &str) -> bool {
    fp.strip_prefix("SHA256:").is_some_and(|b| {
        b.len() == 43
            && b.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
    })
}

pub enum Outcome {
    Connected {
        width: u16,
        height: u16,
        fingerprint: String,
        proc: Box<Proc>,
    },
    UnknownCert(String),
    ChangedCert(String),
    AuthFailed,
    Failed(String),
}

/// `CREATE_NO_WINDOW` of the Windows API.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Starts the process and connects. The password travels only over the child's stdin.
pub async fn open(c: Connect) -> Result<Outcome, String> {
    let mut command = rdp_process()?;
    // Windows opens a console window for a console program started by one without a console.
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Debug builds (`tauri dev`) show the sidecar's notes, e.g. a skipped clipboard PDU, in the
        // terminal; release builds only when asked (MUGS_RDP_NOTES), to find out what a server does.
        .stderr(
            if cfg!(debug_assertions) || std::env::var_os("MUGS_RDP_NOTES").is_some() {
                Stdio::inherit()
            } else {
                Stdio::null()
            },
        )
        // TLS key logging (SSLKEYLOGFILE) must never apply to RDP sessions.
        .env_remove("SSLKEYLOGFILE")
        .env("MUGS_LANG", if lang::is_en() { "en" } else { "pl" })
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            tr!(
                "Nie udało się uruchomić procesu RDP: {e}",
                "Could not start the RDP process: {e}"
            )
        })?;
    // Windows: ends with this program even after a crash, and has the same memory ceiling
    // the process sets itself on Linux (rdp::MAX_DATA, 1.5 GiB).
    #[cfg(windows)]
    if let Some(h) = child.raw_handle() {
        mstsc::contain(h as isize, Some(1536 * 1024 * 1024));
    }
    let mut stdin = child.stdin.take().ok_or(trs!(
        "brak stdin procesu RDP",
        "no stdin of the RDP process"
    ))?;
    let mut stdout = child.stdout.take().ok_or(trs!(
        "brak stdout procesu RDP",
        "no stdout of the RDP process"
    ))?;
    // Longer than the process's own limit on the whole connect (`connect_timeout` + 45 s), so
    // that its own error comes first.
    let wait = Duration::from_secs(u64::from(c.connect_timeout.clamp(5, 300)) + 60);
    let request = Request::Connect(c);
    let sent = rdp_proto::write(&mut stdin, &request).await;
    if let Request::Connect(mut c) = request {
        c.password.zeroize();
    }
    sent.map_err(|e| {
        tr!(
            "Proces RDP nie przyjął polecenia: {e}",
            "The RDP process did not take the command: {e}"
        )
    })?;

    loop {
        let event = tokio::time::timeout(wait, rdp_proto::read::<_, Event>(&mut stdout))
            .await
            .map_err(|_| {
                trs!(
                    "Przekroczono czas łączenia RDP.",
                    "RDP connection timed out."
                )
                .to_string()
            })?
            .map_err(|e| tr!("Błąd procesu RDP: {e}", "RDP process error: {e}"))?;
        return Ok(match event {
            Some(Event::Connected { width, height, .. })
                if width > MAX_SIDE || height > MAX_SIDE =>
            {
                Outcome::Failed(
                    trs!(
                        "Proces RDP podał zbyt duży rozmiar pulpitu.",
                        "The RDP process gave a desktop size that is too large."
                    )
                    .into(),
                )
            }
            Some(Event::Connected {
                width,
                height,
                fingerprint,
            }) => Outcome::Connected {
                width,
                height,
                fingerprint,
                proc: Box::new(Proc {
                    stdin,
                    stdout,
                    child,
                }),
            },
            Some(Event::UnknownCertificate { fingerprint }) => Outcome::UnknownCert(fingerprint),
            Some(Event::CertificateChanged { fingerprint }) => Outcome::ChangedCert(fingerprint),
            Some(Event::Error { message }) if rdp_proto::is_auth_failure(&message) => {
                Outcome::AuthFailed
            }
            Some(Event::Error { message }) => Outcome::Failed(shown_reason(&message)),
            Some(Event::Closed { reason }) => Outcome::Failed(shown_reason(&reason)),
            None => {
                Outcome::Failed(trs!("Proces RDP zakończył się.", "The RDP process ended.").into())
            }
            Some(_) => continue,
        });
    }
}

/// How long mstsc may need the stored password (it reads it when connecting, which can
/// wait for the user to accept a certificate dialog). Removed earlier if mstsc exits.
const MSTSC_CREDENTIAL_TTL: Duration = Duration::from_secs(60);

/// A running `mstsc`: the sender that ends it, the reason once it has ended, and `true`
/// while the hosts file is locked (its windows are minimized).
type Mstsc = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<String>,
    tokio::sync::watch::Sender<bool>,
);

/// Starts Windows' own RDP client in its own window. The returned sender ends it (also when
/// dropped); the receiver fires when it has exited. The stored credential and `.rdp` file are
/// removed after [`MSTSC_CREDENTIAL_TTL`] or on exit, whichever comes first.
pub fn start_mstsc(launch: &mstsc::Launch<'_>) -> Result<Mstsc, String> {
    let prepared = mstsc::prepare(launch)?;
    let cleanup = prepared.cleanup;
    let mut child = Command::from(prepared.command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            tr!(
                "Nie udało się uruchomić mstsc: {e}",
                "Could not start mstsc: {e}"
            )
        })?;
    // mstsc's window closes with this program (also after a crash), not left behind.
    #[cfg(windows)]
    if let Some(h) = child.raw_handle() {
        mstsc::contain(h as isize, None);
    }
    let (kill_tx, mut kill_rx) = tokio::sync::oneshot::channel::<()>();
    let (exited_tx, exited_rx) = tokio::sync::oneshot::channel();
    let (locked_tx, mut locked) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        // A window may only appear later (still connecting), so it is looked for again.
        let mut look = tokio::time::interval(Duration::from_millis(500));
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let ttl = tokio::time::sleep(MSTSC_CREDENTIAL_TTL);
        tokio::pin!(ttl);
        let mut cleaned = false;
        loop {
            tokio::select! {
                () = &mut ttl, if !cleaned => {
                    cleanup.now();
                    cleaned = true;
                }
                // Wakes the loop, so that a lock starts the looking below.
                Ok(()) = locked.changed() => {}
                _ = look.tick(), if *locked.borrow() => {
                    // Only our own child's windows: its id is not reused while we hold it.
                    if let Some(pid) = child.id() {
                        mstsc::minimize_windows(pid);
                    }
                }
                _ = child.wait() => break,
                _ = &mut kill_rx => {
                    let _ = child.kill().await;
                    break;
                }
            }
        }
        cleanup.now();
        let _ = exited_tx.send(trs!("Połączenie zakończone.", "Connection ended.").to_string());
    });
    Ok((kill_tx, exited_rx, locked_tx))
}

/// 12-byte header (kind, 3 bytes padding, x, y, width, height as u16 LE) + RGBA pixels.
pub fn frame(kind: u8, x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + rgba.len());
    out.extend_from_slice(&[kind, 0, 0, 0]);
    for v in [x, y, w, h] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(rgba);
    out
}

/// Next webview message from the process, or `None` when the session is over (with the
/// process's reason in `ended`, when it gave one). Server clipboard text reaches the local
/// clipboard only while `focused()`; `seen()`: the user works in this session now.
pub async fn next(
    stdout: &mut ChildStdout,
    (focused, seen): (&crate::sessions::Focused, &crate::sessions::Focused),
    (files, keys): (
        &crate::rdp_files::RdpFiles,
        &std::sync::Arc<crate::security_key::SecurityKeys>,
    ),
    // Answers [`Event::MayReconnect`].
    reconnect: &(dyn Fn() + Send + Sync),
    ended: &mut Option<String>,
) -> Option<Vec<u8>> {
    loop {
        match rdp_proto::read::<_, Event>(stdout).await.ok()?? {
            // The UI connects again after these words (`ui/src/lib/retry.ts`).
            Event::Dropped => *ended = Some(crate::sessions::dropped_reason()),
            Event::Frame {
                x,
                y,
                width,
                height,
                rgba,
            } => return Some(frame(FRAME, x, y, width, height, &rgba)),
            // The RDP process parses untrusted server data: its sizes are checked again here
            // before the webview sizes a canvas by them.
            Event::Resized { width, height } if width <= MAX_SIDE && height <= MAX_SIDE => {
                return Some(frame(RESIZED, 0, 0, width, height, &[]));
            }
            Event::Resized { .. } => return None,
            // A server in a background tab must not swap what the user is about to paste
            // elsewhere (e.g. into an SSH session).
            Event::ClipboardText(text) if focused() => crate::os_clipboard::set_text(text),
            // Decoded off the session's thread (a screenshot takes a while); focus is checked
            // again just before the clipboard is set.
            Event::ClipboardImage(png) if focused() => {
                crate::os_clipboard::set_image_png(png, focused.clone());
            }
            Event::Pointer(p) => {
                return Some(match p {
                    rdp_proto::Pointer::Default => frame(POINTER_DEFAULT, 0, 0, 0, 0, &[]),
                    rdp_proto::Pointer::Hidden => frame(POINTER_HIDDEN, 0, 0, 0, 0, &[]),
                    rdp_proto::Pointer::Bitmap {
                        width,
                        height,
                        hot_x,
                        hot_y,
                        rgba,
                    } if width <= rdp_proto::MAX_POINTER_SIDE
                        && height <= rdp_proto::MAX_POINTER_SIDE
                        && rgba.len() == usize::from(width) * usize::from(height) * 4 =>
                    {
                        frame(POINTER, hot_x, hot_y, width, height, &rgba)
                    }
                    rdp_proto::Pointer::Bitmap { .. } => frame(POINTER_DEFAULT, 0, 0, 0, 0, &[]),
                });
            }
            Event::RemoteFiles(list) => {
                let shown = files.set_remote(list);
                let json = serde_json::to_vec(&shown).unwrap_or_default();
                return Some(frame(FILES, 0, 0, 0, 0, &json));
            }
            // Checked again before the webview builds audio buffers from it.
            Event::Audio {
                rate,
                channels,
                pcm,
            } if (8_000..=48_000).contains(&rate)
                && (1..=2).contains(&channels)
                && !pcm.is_empty()
                && pcm.len() <= rdp_proto::MAX_AUDIO_BYTES
                && pcm.len().is_multiple_of(usize::from(channels) * 2) =>
            {
                let (lo, hi) = ((rate & 0xffff) as u16, (rate >> 16) as u16);
                return Some(frame(AUDIO, lo, hi, channels, 0, &pcm));
            }
            Event::MissingPlugin { nvidia } => {
                let system = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
                let package = plugin_package(&system, nvidia);
                return Some(frame(PLUGIN, 0, 0, 0, 0, package.as_bytes()));
            }
            Event::FileChunk { index, data } => files.piece((index, data)),
            Event::FileRead {
                stream_id,
                offer,
                index,
                position,
                size,
            } => files.read_for_server(stream_id, (offer, index), position, size),
            Event::SecurityKey(request) => keys.asked(request, seen()),
            Event::SecurityKeyStopped(id) => keys.stopped(id),
            Event::SecurityKeyDone(id) => keys.done(id),
            Event::MayReconnect => reconnect(),
            Event::WeakLink(weak) => return Some(frame(WEAK_LINK, weak.into(), 0, 0, 0, &[])),
            Event::PrintFailed(queue) => {
                return Some(frame(PRINT_FAILED, 0, 0, 0, 0, queue.as_bytes()));
            }
            // An error comes first, then `Closed` with the general reason; both are shown.
            Event::Error { message } => *ended = Some(shown_reason(&message)),
            Event::Closed { reason } => {
                let reason = shown_reason(&reason);
                *ended = Some(match ended.take() {
                    Some(said) if said == crate::sessions::dropped_reason() => {
                        format!("{said} ({reason})")
                    }
                    Some(error) => format!("{reason} ({error})"),
                    None => reason,
                });
                return None;
            }
            _ => {}
        }
    }
}

/// A graphics card of this computer, as Settings shows it.
#[derive(serde::Serialize, Debug, PartialEq, Eq)]
pub struct Card {
    name: &'static str,
    plugin: &'static str,
    present: bool,
    /// What has the plugin, and the command that installs it (none for a distribution not known).
    package: &'static str,
    command: Option<String>,
}

/// Linux: the graphics cards, asked of the RDP process (nothing elsewhere). Nothing is installed.
#[tauri::command]
pub async fn rdp_graphics_cards() -> Result<Vec<Card>, String> {
    if !cfg!(target_os = "linux") {
        return Ok(Vec::new());
    }
    let mut command = rdp_process()?;
    command
        .arg("--cards")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // A first run of GStreamer reads all its plugins.
    let out = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .map_err(|_| {
            trs!(
                "Sprawdzanie karty graficznej trwa zbyt długo.",
                "Checking the graphics card takes too long."
            )
            .to_string()
        })?
        .map_err(|e| {
            tr!(
                "Nie udało się uruchomić procesu RDP: {e}",
                "Could not start the RDP process: {e}"
            )
        })?;
    let system = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    Ok(cards_from(&String::from_utf8_lossy(&out.stdout), &system))
}

/// The RDP process says only who made each card and whether its plugin is there: what is to be
/// installed is chosen here.
fn cards_from(said: &str, os_release: &str) -> Vec<Card> {
    said.lines()
        .take(8)
        .filter_map(|line| {
            let (maker, present) = line.split_once(' ')?;
            let name = match maker {
                "intel" => "Intel",
                "amd" => "AMD",
                "nvidia" => "NVIDIA",
                _ => return None,
            };
            let nvidia = maker == "nvidia";
            let package = plugin_package(os_release, nvidia);
            Some(Card {
                name,
                plugin: if nvidia { "nvcodec" } else { "va" },
                present: present == "1",
                package,
                command: installer(os_release).map(|with| format!("{with} {package}")),
            })
        })
        .collect()
}

/// The package with GStreamer's plugin for an NVIDIA card, or for an Intel or AMD one, in the
/// distribution this `os-release` describes. Chosen here: the RDP process parses untrusted data,
/// so it must not name what the user is told to install.
fn plugin_package(os_release: &str, nvidia: bool) -> &'static str {
    match family(os_release) {
        Some(Family::Arch) if nvidia => "gst-plugins-bad-libs",
        Some(Family::Arch) => "gst-plugin-va",
        Some(Family::Debian) => "gstreamer1.0-plugins-bad",
        Some(Family::Fedora) => "gstreamer1-plugins-bad-free",
        Some(Family::Suse) => "gstreamer-plugins-bad",
        None => "gst-plugins-bad",
    }
}

fn installer(os_release: &str) -> Option<&'static str> {
    Some(match family(os_release)? {
        Family::Arch => "sudo pacman -S",
        Family::Debian => "sudo apt install",
        Family::Fedora => "sudo dnf install",
        Family::Suse => "sudo zypper install",
    })
}

enum Family {
    Arch,
    Debian,
    Fedora,
    Suse,
}

/// The kind of distribution this `os-release` describes, if one that is known.
fn family(os_release: &str) -> Option<Family> {
    let like = |names: &[&str]| {
        os_release
            .lines()
            .filter_map(|l| l.strip_prefix("ID=").or(l.strip_prefix("ID_LIKE=")))
            .flat_map(|ids| ids.trim_matches(['"', '\'']).split_whitespace())
            .any(|id| names.contains(&id))
    };
    if like(&["arch"]) {
        Some(Family::Arch)
    } else if like(&["debian", "ubuntu"]) {
        Some(Family::Debian)
    } else if like(&["fedora", "rhel"]) {
        Some(Family::Fedora)
    } else if like(&["suse", "opensuse"]) {
        Some(Family::Suse)
    } else {
        None
    }
}

/// A reason from the process as the tab shows it: may quote the server (error texts), so
/// without control or hidden characters and short.
pub(crate) fn shown_reason(text: &str) -> String {
    text.chars()
        .filter(|&c| !c.is_control() && !model::hidden_char(c))
        .take(300)
        .collect()
}

pub async fn send(stdin: &mut ChildStdin, r: Request) -> bool {
    rdp_proto::write(stdin, &r).await.is_ok()
}

/// Asks the process to end the session, then lets `kill_on_drop` finish it.
pub async fn close(stdin: &mut ChildStdin, child: &mut Child) {
    let _ = rdp_proto::write(stdin, &Request::Close).await;
    let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_queues_start_with_the_default_one() {
        let all = "one\n-o\ntwo\nthree\n";
        let default = "system default destination: three\n";
        assert_eq!(queues(all, default), ["three", "one", "two"]);
        assert_eq!(
            queues(all, "no system default destination\n"),
            ["one", "two", "three"]
        );
        assert!(queues("", default).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn an_appimage_searches_the_system_libraries_first() {
        let set = std::ffi::OsStr::new("/tmp/.mount_x/usr/lib:");
        let path = system_libs_first(set, |d| d == std::path::Path::new("/usr/lib")).unwrap();
        let dirs: Vec<_> = std::env::split_paths(&path).collect();
        assert_eq!(
            dirs,
            [PathBuf::from("/usr/lib"), "/tmp/.mount_x/usr/lib".into()]
        );
    }

    #[test]
    fn each_card_gets_the_command_of_the_distribution() {
        let cards = cards_from("intel 0\nnvidia 1\nevil; rm 0\nfoo 0\n", "ID=fedora\n");
        assert_eq!(cards.len(), 2);
        assert_eq!(
            cards[0].command.as_deref(),
            Some("sudo dnf install gstreamer1-plugins-bad-free")
        );
        assert!(!cards[0].present && cards[1].present);
        assert_eq!((cards[1].name, cards[1].plugin), ("NVIDIA", "nvcodec"));
        for (system, command) in [
            ("ID=arch", "sudo pacman -S gst-plugin-va"),
            (
                "ID=ubuntu\nID_LIKE=debian",
                "sudo apt install gstreamer1.0-plugins-bad",
            ),
            (
                "ID=\"opensuse-leap\"\nID_LIKE=\"suse opensuse\"",
                "sudo zypper install gstreamer-plugins-bad",
            ),
        ] {
            assert_eq!(
                cards_from("amd 0", system)[0].command.as_deref(),
                Some(command)
            );
        }
        let unknown = &cards_from("amd 0", "ID=nixos")[0];
        assert_eq!(
            (unknown.package, &unknown.command),
            ("gst-plugins-bad", &None)
        );
    }

    #[test]
    fn the_plugin_package_follows_the_distribution() {
        for (system, nvidia, package) in [
            ("NAME=x\nID=arch\n", false, "gst-plugin-va"),
            ("ID=arch", true, "gst-plugins-bad-libs"),
            ("ID=cachyos\nID_LIKE=arch", false, "gst-plugin-va"),
            (
                "ID=linuxmint\nID_LIKE=\"ubuntu debian\"",
                false,
                "gstreamer1.0-plugins-bad",
            ),
            ("ID=debian", true, "gstreamer1.0-plugins-bad"),
            ("ID=fedora", false, "gstreamer1-plugins-bad-free"),
            (
                "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"",
                false,
                "gstreamer-plugins-bad",
            ),
            ("VERSION_ID=arch", false, "gst-plugins-bad"),
            ("", false, "gst-plugins-bad"),
        ] {
            assert_eq!(plugin_package(system, nvidia), package, "{system}");
        }
    }

    const ONE: &str = "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU";
    const TWO: &str = "SHA256:ypeBEsobvcr6wjGzmiPcTaeG7/gUfE5yuYB3ha/uSLs";

    #[test]
    fn only_a_plain_address_and_a_real_fingerprint_are_learned() {
        let dir = tempfile::tempdir().unwrap();
        let k = KnownCerts(dir.path().join("rdp_known_hosts"));
        for host in ["a b", "a\nevil:3389", "a#b", " a", ""] {
            assert!(k.learn(host, 3389, ONE).is_err(), "{host:?}");
        }
        let long = format!("{ONE}A");
        let newline = format!("{ONE}\nevil:3389 {TWO}");
        for fp in ["SHA256:two", &long, &newline, &ONE[..ONE.len() - 1], ""] {
            assert!(k.learn("win", 3389, fp).is_err(), "{fp:?}");
        }
        assert!(!k.0.exists(), "nothing written");
        k.learn("fe80::1%eth0", 3389, ONE).unwrap();
    }

    #[test]
    fn learning_a_key_keeps_lines_apart_and_the_file_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rdp_known_hosts");
        std::fs::write(&path, format!("a:3389 {ONE}")).unwrap(); // no end of line
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let known = KnownCerts(path.clone());
        known.learn("b", 3389, TWO).unwrap();
        assert_eq!(known.lookup("a", 3389).unwrap(), Some((1, ONE.into())));
        assert_eq!(known.lookup("b", 3389).unwrap(), Some((2, TWO.into())));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn known_certs_are_found_by_host_and_port() {
        let dir = tempfile::tempdir().unwrap();
        let k = KnownCerts(dir.path().join("rdp_known_hosts"));
        assert_eq!(k.lookup("win", 3389).unwrap(), None);
        k.learn("win", 3389, ONE).unwrap();
        k.learn("win", 3390, TWO).unwrap();
        assert_eq!(k.lookup("win", 3390).unwrap(), Some((2, TWO.into())));
        assert_eq!(k.lookup("wi", 3389).unwrap(), None);
        std::fs::write(&k.0, [0xff, 0xfe]).unwrap(); // not UTF-8
        assert!(
            k.lookup("win", 3389).is_err(),
            "an unreadable file must not mean 'unknown'"
        );
    }

    #[test]
    fn another_spelling_of_a_server_keeps_its_pin() {
        let dir = tempfile::tempdir().unwrap();
        let k = KnownCerts(dir.path().join("rdp_known_hosts"));
        k.learn("Win01.Corp", 3389, ONE).unwrap();
        for other in ["win01.corp", "WIN01.corp."] {
            assert_eq!(
                k.lookup(other, 3389).unwrap(),
                Some((1, ONE.into())),
                "{other}"
            );
        }
        k.learn("fe80::A", 3389, ONE).unwrap();
        assert_eq!(k.lookup("FE80:0::a", 3389).unwrap(), Some((2, ONE.into())));
        k.learn("10.0.0.5", 3389, ONE).unwrap();
        for other in [
            "::ffff:10.0.0.5",
            "[::FFFF:a00:5]",
            "10.0.0.5.",
            "0x0a000005",
            "167772165",
            "10.5",
            "012.0.0.05",
        ] {
            assert!(k.lookup(other, 3389).unwrap().is_some(), "{other}");
        }
        for other in ["10.0.0.6", "10.0.0.+5", "10.0.0.256", "10.0.0.0.5"] {
            assert_eq!(k.lookup(other, 3389).unwrap(), None, "{other}");
        }
        k.learn("fe80::1%eth0", 3389, ONE).unwrap();
        assert!(k.lookup("fe80:0::1%ETH0", 3389).unwrap().is_some());
        assert_eq!(k.lookup("fe80::1%eth1", 3389).unwrap(), None);
    }

    #[test]
    fn a_second_key_for_a_server_is_neither_saved_nor_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let k = KnownCerts(dir.path().join("rdp_known_hosts"));
        k.learn("win", 3389, ONE).unwrap();
        k.learn("win", 3389, ONE).unwrap();
        assert!(k.learn("WIN", 3389, TWO).is_err());
        let lines = std::fs::read_to_string(&k.0).unwrap();
        assert_eq!(lines.lines().count(), 1, "{lines:?}");
        // Two lines from before (or written by hand) that disagree: no first one wins.
        std::fs::write(&k.0, format!("win:3389 {ONE}\nWin:3389 {TWO}\n")).unwrap();
        assert!(k.lookup("win", 3389).is_err());
    }

    #[test]
    fn frame_header_layout() {
        let f = frame(FRAME, 1, 2, 3, 4, &[9; 48]);
        assert_eq!(&f[..12], &[0, 0, 0, 0, 1, 0, 2, 0, 3, 0, 4, 0]);
        assert_eq!(f.len(), 60);
    }
}
