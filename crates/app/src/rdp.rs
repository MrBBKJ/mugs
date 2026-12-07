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
/// Largest desktop side the webview will size a canvas for (as in the RDP process).
const MAX_SIDE: u16 = 8192;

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
        Err(format!(
            "Brak programu {} (zbuduj: cargo build --manifest-path crates/rdp/Cargo.toml).",
            path.display()
        ))
    }
}

/// Pinned RDP server keys, one `host:port SHA256:...` per line.
pub struct KnownCerts(pub PathBuf);

impl KnownCerts {
    /// The recorded fingerprint and its 1-based line, if any. A file that exists but cannot
    /// be read is an error, never "unknown host" (that would turn into a first-use prompt).
    pub fn lookup(&self, host: &str, port: u16) -> std::io::Result<Option<(usize, String)>> {
        let key = format!("{host}:{port}");
        let text = match std::fs::read_to_string(&self.0) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(text.lines().enumerate().find_map(|(i, line)| {
            let (k, fp) = line.split_once(' ')?;
            (k == key).then(|| (i + 1, fp.trim().to_string()))
        }))
    }

    /// Adds `host:port fingerprint`. The host comes from a synced file and the fingerprint
    /// from the RDP process (which parses server data): both are checked, so neither can add
    /// a line about another server.
    pub fn learn(&self, host: &str, port: u16, fingerprint: &str) -> std::io::Result<()> {
        if model::check_address(host) != Ok(host) || !fingerprint_shape(fingerprint) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "nieprawidłowy adres albo odcisk",
            ));
        }
        let _pin = ssh::known_hosts::PIN_FILES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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

/// Starts the process and connects. The password travels only over the child's stdin.
pub async fn open(c: Connect) -> Result<Outcome, String> {
    let mut child = Command::new(exe()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // TLS key logging (SSLKEYLOGFILE) must never apply to RDP sessions.
        .env_remove("SSLKEYLOGFILE")
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Nie udało się uruchomić procesu RDP: {e}"))?;
    // Windows: ends with this program even after a crash, and has the same memory ceiling
    // the process sets itself on Linux (rdp::MAX_DATA, 1.5 GiB).
    #[cfg(windows)]
    if let Some(h) = child.raw_handle() {
        mstsc::contain(h as isize, Some(1536 * 1024 * 1024));
    }
    let mut stdin = child.stdin.take().ok_or("brak stdin procesu RDP")?;
    let mut stdout = child.stdout.take().ok_or("brak stdout procesu RDP")?;
    let request = Request::Connect(c);
    let sent = rdp_proto::write(&mut stdin, &request).await;
    if let Request::Connect(mut c) = request {
        c.password.zeroize();
    }
    sent.map_err(|e| format!("Proces RDP nie przyjął polecenia: {e}"))?;

    loop {
        let event = tokio::time::timeout(
            Duration::from_secs(60),
            rdp_proto::read::<_, Event>(&mut stdout),
        )
        .await
        .map_err(|_| "Przekroczono czas łączenia RDP.".to_string())?
        .map_err(|e| format!("Błąd procesu RDP: {e}"))?;
        return Ok(match event {
            Some(Event::Connected { width, height, .. })
                if width > MAX_SIDE || height > MAX_SIDE =>
            {
                Outcome::Failed("Proces RDP podał zbyt duży rozmiar pulpitu.".into())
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
            Some(Event::Error { message }) => Outcome::Failed(message),
            Some(Event::Closed { reason }) => Outcome::Failed(reason),
            None => Outcome::Failed("Proces RDP zakończył się.".into()),
            Some(_) => continue,
        });
    }
}

/// A local port that carries the RDP process's connections through an SSH bastion.
/// Held for the whole session (so no other program can take it over, and a reconnect after a
/// resize works). Each connection must first send `token`; only then is a tunnel opened.
/// Dropping this closes the port and every tunnel.
pub struct Forward {
    pub port: u16,
    pub token: [u8; 16],
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Connections still waiting for their token; more are closed at once (a local program
/// flooding the port gets nowhere, and costs at most this many tasks and sockets).
const MAX_WAITING: usize = 32;

/// Starts forwarding; `open` makes a new stream to the RDP server (lazily: only awaited
/// after the token checked out).
pub async fn forward<S, F, Fut>(open: F) -> std::io::Result<Forward>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = std::io::Result<S>> + Send + 'static,
{
    use tokio::io::AsyncReadExt as _;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let token = *uuid::Uuid::new_v4().as_bytes();
    let task = tokio::spawn(async move {
        // Aborting this task drops the set, which aborts every running tunnel.
        let mut tunnels = tokio::task::JoinSet::new();
        let waiting = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        loop {
            // A failed accept (e.g. too many open files from a flood of strangers) must not
            // end the loop: the listener, and so the port, stays ours for the whole session.
            let Ok((mut local, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            while tunnels.try_join_next().is_some() {}
            use std::sync::atomic::Ordering::SeqCst;
            if waiting.fetch_add(1, SeqCst) >= MAX_WAITING {
                waiting.fetch_sub(1, SeqCst);
                drop(local);
                continue;
            }
            let remote = open();
            let waiting = waiting.clone();
            tunnels.spawn(async move {
                let mut got = [0u8; 16];
                let read =
                    tokio::time::timeout(Duration::from_secs(5), local.read_exact(&mut got)).await;
                waiting.fetch_sub(1, SeqCst);
                // Constant time: no early exit on the first wrong byte.
                let same = got.iter().zip(&token).fold(0, |d, (a, b)| d | (a ^ b)) == 0;
                if !matches!(read, Ok(Ok(_))) || !same {
                    return;
                }
                if let Ok(mut remote) = remote.await {
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                }
            });
        }
    });
    Ok(Forward { port, token, task })
}

/// How long mstsc may need the stored password (it reads it when connecting, which can
/// wait for the user to accept a certificate dialog). Removed earlier if mstsc exits.
const MSTSC_CREDENTIAL_TTL: Duration = Duration::from_secs(60);

/// Starts Windows' own RDP client in its own window. The returned sender ends it (also when
/// dropped); the receiver fires when it has exited. The stored credential and `.rdp` file are
/// removed after [`MSTSC_CREDENTIAL_TTL`] or on exit, whichever comes first.
pub fn start_mstsc(
    launch: &mstsc::Launch<'_>,
) -> Result<
    (
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<String>,
    ),
    String,
> {
    let prepared = mstsc::prepare(launch)?;
    let cleanup = prepared.cleanup;
    let mut child = Command::from(prepared.command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Nie udało się uruchomić mstsc: {e}"))?;
    // mstsc's window closes with this program (also after a crash), not left behind.
    #[cfg(windows)]
    if let Some(h) = child.raw_handle() {
        mstsc::contain(h as isize, None);
    }
    let (kill_tx, mut kill_rx) = tokio::sync::oneshot::channel::<()>();
    let (exited_tx, exited_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let ttl = tokio::time::sleep(MSTSC_CREDENTIAL_TTL);
        tokio::pin!(ttl);
        let mut cleaned = false;
        loop {
            tokio::select! {
                () = &mut ttl, if !cleaned => {
                    cleanup.now();
                    cleaned = true;
                }
                _ = child.wait() => break,
                _ = &mut kill_rx => {
                    let _ = child.kill().await;
                    break;
                }
            }
        }
        cleanup.now();
        let _ = exited_tx.send("Połączenie zakończone.".to_string());
    });
    Ok((kill_tx, exited_rx))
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
/// clipboard only while `focused()`.
pub async fn next(
    stdout: &mut ChildStdout,
    focused: &crate::sessions::Focused,
    files: &crate::rdp_files::RdpFiles,
    ended: &mut Option<String>,
) -> Option<Vec<u8>> {
    loop {
        match rdp_proto::read::<_, Event>(stdout).await.ok()?? {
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
            Event::FileChunk { index, data } => files.piece((index, data)),
            Event::FileRead {
                stream_id,
                index,
                position,
                size,
            } => files.read_for_server(stream_id, index, position, size),
            // An error comes first, then `Closed` with the general reason; both are shown.
            Event::Error { message } => *ended = Some(shown_reason(&message)),
            Event::Closed { reason } => {
                let reason = shown_reason(&reason);
                *ended = Some(match ended.take() {
                    Some(error) => format!("{reason} ({error})"),
                    None => reason,
                });
                return None;
            }
            _ => {}
        }
    }
}

/// A reason from the process as the tab shows it: may quote the server (error texts), so
/// without control or hidden characters and short.
fn shown_reason(text: &str) -> String {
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

    #[tokio::test]
    async fn forward_serves_only_connections_with_the_token() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let opened = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (tx, mut far_ends) = tokio::sync::mpsc::unbounded_channel();
        let count = opened.clone();
        // Like the real opener: all work inside the future, which runs only after the token.
        let fwd = forward(move || {
            let (count, tx) = (count.clone(), tx.clone());
            async move {
                let (far, near) = tokio::io::duplex(64);
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = tx.send(far);
                Ok(near)
            }
        })
        .await
        .unwrap();
        let connect = || tokio::net::TcpStream::connect(("127.0.0.1", fwd.port));

        // A stranger without the token gets nothing and no tunnel is opened.
        let mut stranger = connect().await.unwrap();
        stranger.write_all(&[0; 16]).await.unwrap();
        let mut buf = [0u8; 4];
        assert_eq!(stranger.read(&mut buf).await.unwrap(), 0, "closed on it");
        assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 0);

        // Twice with the token (first connection, then a reconnect): both piped.
        for _ in 0..2 {
            let mut a = connect().await.unwrap();
            a.write_all(&fwd.token).await.unwrap();
            a.write_all(b"ping").await.unwrap();
            let mut far = far_ends.recv().await.unwrap();
            far.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"ping");
            far.write_all(b"pong").await.unwrap();
            a.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"pong");
        }

        // A flood of silent strangers: beyond the limit they are closed at once.
        let mut silent = Vec::new();
        for _ in 0..MAX_WAITING {
            silent.push(connect().await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut extra = connect().await.unwrap();
        let closed = tokio::time::timeout(Duration::from_secs(1), extra.read(&mut buf)).await;
        assert!(
            matches!(closed, Ok(Ok(0)) | Ok(Err(_))),
            "over the limit: closed at once"
        );
        drop(silent);
        assert_eq!(
            opened.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "no tunnel for them"
        );

        let port = fwd.port;
        drop(fwd);
        tokio::task::yield_now().await;
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_err(),
            "port closed with the session"
        );
    }

    #[test]
    fn frame_header_layout() {
        let f = frame(FRAME, 1, 2, 3, 4, &[9; 48]);
        assert_eq!(&f[..12], &[0, 0, 0, 0, 1, 0, 2, 0, 3, 0, 4, 0]);
        assert_eq!(f.len(), 60);
    }
}
