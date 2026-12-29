//! Drives the real `mugs-rdp` binary over rdp-proto against an IronRDP server with TLS + NLA:
//! `mugs-rdp-testserver` from crates/rdp-testserver, its own workspace (it runs on
//! ironrdp-server, which can lag behind the IronRDP crates the client uses), built here on
//! first use and run as a process per test. The TLS key in tests/fixtures is test-only.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rdp_proto::{Connect, Event, Input, Quality, Request};
use tokio::io::AsyncBufReadExt;
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;

#[path = "support/image.rs"]
mod image;

/// Input as the server saw it (the `Debug` text of its event types).
type Seen = String;

use image::{SERVER_FILE, SERVER_SOUND};

/// What the test server puts on its clipboard when ready.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Offer {
    Files,
    Image,
}

/// The test image (tests/support/image.rs, which the server sends and expects as well).
fn test_image() -> rdp_proto::image::Rgba {
    let (width, height, pixels) = image::rgba();
    rdp_proto::image::Rgba {
        width,
        height,
        pixels,
    }
}

/// The test server's binary, built once per test run with its own lock file and target dir
/// (never the one this test runs from: cargo holds that one while the tests run).
fn server_binary() -> &'static std::path::Path {
    static BIN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../rdp-testserver");
        let target = dir.join("target");
        let status = std::process::Command::new(env!("CARGO"))
            .args(["build", "--locked", "--quiet", "--manifest-path"])
            .arg(dir.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("cargo runs");
        assert!(status.success(), "building crates/rdp-testserver failed");
        target.join("debug").join(format!(
            "mugs-rdp-testserver{}",
            std::env::consts::EXE_SUFFIX
        ))
    })
}

/// A running test server; it ends with this value.
struct Server {
    port: u16,
    accepted: Arc<AtomicUsize>,
    _child: tokio::process::Child,
}

impl Server {
    /// Connections it accepted so far.
    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

/// Starts a TLS+NLA server (user `admin` / `secret`); returns it and the input it sees.
async fn server() -> (Server, mpsc::UnboundedReceiver<Seen>) {
    let (server, rx, _) = server_with(None).await;
    (server, rx)
}

/// The same with a clipboard, whose doings come out of the third value.
async fn server_with(
    clip: Option<Offer>,
) -> (
    Server,
    mpsc::UnboundedReceiver<Seen>,
    std::sync::mpsc::Receiver<String>,
) {
    start(clip.map(|c| match c {
        Offer::Files => "files",
        Offer::Image => "image",
    }))
    .await
}

/// The same, started in one of its modes. Its `display` lines come with the clipboard's.
async fn start(
    mode: Option<&str>,
) -> (
    Server,
    mpsc::UnboundedReceiver<Seen>,
    std::sync::mpsc::Receiver<String>,
) {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let mut command = Command::new(server_binary());
    command.arg(fixtures);
    command.args(mode);
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the test server starts");
    let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let first = tokio::time::timeout(Duration::from_secs(30), lines.next_line())
        .await
        .expect("the test server says its port")
        .unwrap()
        .expect("the test server ended");
    let port = first
        .strip_prefix("port ")
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("not a port line: {first}"));

    let accepted = Arc::new(AtomicUsize::new(0));
    let (input_tx, input) = mpsc::unbounded_channel();
    let (clip_tx, clip) = std::sync::mpsc::channel();
    let counter = accepted.clone();
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            if line == "accepted" {
                counter.fetch_add(1, Ordering::SeqCst);
            } else if let Some(i) = line.strip_prefix("input ") {
                let _ = input_tx.send(i.to_string());
            } else if let Some(c) = line.strip_prefix("clip ") {
                let _ = clip_tx.send(c.to_string());
            } else if line.starts_with("display ") || line.starts_with("drive ") {
                let _ = clip_tx.send(line.clone());
            }
        }
    });
    let server = Server {
        port,
        accepted,
        _child: child,
    };
    (server, input, clip)
}

struct Proc {
    stdin: ChildStdin,
    stdout: ChildStdout,
    child: tokio::process::Child,
}

fn spawn() -> Proc {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mugs-rdp"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    Proc {
        stdin: child.stdin.take().unwrap(),
        stdout: child.stdout.take().unwrap(),
        child,
    }
}

impl Proc {
    async fn send(&mut self, r: Request) {
        rdp_proto::write(&mut self.stdin, &r).await.unwrap();
    }
    /// The next event, saying yes to a reconnect as the app does when all is well.
    async fn next(&mut self) -> Event {
        loop {
            match self.raw().await {
                Event::MayReconnect => self.send(Request::Reconnect(true)).await,
                event => return event,
            }
        }
    }
    async fn raw(&mut self) -> Event {
        let event = tokio::time::timeout(
            Duration::from_secs(15),
            rdp_proto::read::<_, Event>(&mut self.stdout),
        )
        .await
        .expect("timed out waiting for an event")
        .unwrap();
        match event {
            Some(e) => e,
            None => panic!("process ended: {:?}", self.child.wait().await),
        }
    }
}

fn connect(port: u16, password: &str, known: Option<String>, trust: Option<String>) -> Request {
    Request::Connect(Connect {
        host: "127.0.0.1".into(),
        port,
        server_name: "127.0.0.1".into(),
        username: "admin".into(),
        password: password.into(),
        domain: None,
        width: 800,
        height: 600,
        scale: 100,
        known_cert: known,
        trust_cert: trust,
        clipboard: true,
        keepalive: 30,
        connect_timeout: 20,
        colors: 32,
        quality: Default::default(),
        sound: false,
        // Offered in every test: the test server has no such channel and must not mind.
        smart_cards: true,
        security_keys: true,
        without_nla: false,
        drives: Vec::new(),
        write_limit: 0,
        printers: Vec::new(),
        kerberos: None,
    })
}

/// A server without NLA (TLS only): refused unless the host allows it, the certificate still
/// comes first, and the server gets the password only in the Client Info PDU.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_nla_only_when_allowed_and_after_the_certificate() {
    let (srv, ..) = start(Some("tls")).await;
    let port = srv.port;
    let allowed = |password, known, trust| {
        let Request::Connect(mut c) = connect(port, password, known, trust) else {
            unreachable!()
        };
        c.without_nla = true;
        Request::Connect(c)
    };

    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::Error { message } = p.next().await else {
        panic!("not refused");
    };
    assert!(message.contains("NLA"), "{message}");

    let mut p = spawn();
    p.send(allowed("secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("no certificate question");
    };

    let mut p = spawn();
    p.send(allowed("secret", Some("SHA256:other".into()), None))
        .await;
    let e = p.next().await;
    assert!(matches!(e, Event::CertificateChanged { .. }), "{e:?}");

    let mut p = spawn();
    p.send(allowed("wrong", None, Some(fingerprint.clone())))
        .await;
    let e = p.next().await;
    assert!(matches!(e, Event::Error { .. }), "{e:?}");

    let mut p = spawn();
    p.send(allowed("secret", None, Some(fingerprint))).await;
    let e = p.next().await;
    assert!(matches!(e, Event::Connected { .. }), "{e:?}");
    let e = p.next().await;
    assert!(!matches!(e, Event::Error { .. }), "{e:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn certificate_is_pinned_then_screen_and_input_flow() {
    let (srv, mut seen) = server().await;
    let port = srv.port;

    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    assert!(fingerprint.starts_with("SHA256:"));
    assert!(matches!(p.next().await, Event::Closed { .. }));

    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint.clone())))
        .await;
    let Event::Connected {
        width,
        height,
        fingerprint: fp,
    } = p.next().await
    else {
        panic!("expected Connected")
    };
    assert_eq!((width, height, fp), (800, 600, fingerprint.clone()));

    // Wait for the server's rectangle; colours may be slightly off (lossy codec).
    // The server's rectangle (colours may be slightly off: lossy codec) and its pointer.
    let (mut frame_seen, mut pointer_seen) = (false, false);
    while !(frame_seen && pointer_seen) {
        match p.next().await {
            Event::Frame {
                width,
                height,
                rgba,
                ..
            } => {
                assert_eq!(rgba.len(), usize::from(width) * usize::from(height) * 4);
                let close =
                    |a: &[u8], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 24);
                frame_seen |= rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|px| close(px, [0xC0, 0x80, 0x40, 0xFF]));
            }
            Event::Pointer(rdp_proto::Pointer::Bitmap {
                width,
                height,
                hot_x,
                hot_y,
                rgba,
            }) => {
                assert_eq!((width, height, hot_x, hot_y), (16, 16, 3, 4));
                assert_eq!(
                    &rgba[..4],
                    &[0xE0, 0x20, 0x20, 0xFF],
                    "RGBA, not premultiplied"
                );
                pointer_seen = true;
            }
            _ => {}
        }
    }

    p.send(Request::Input(vec![
        Input::MouseMove { x: 100, y: 50 },
        Input::Key {
            scancode: 0x1E,
            down: true,
        },
        Input::Key {
            scancode: 0xE048,
            down: true,
        },
        Input::ReleaseAll,
    ]))
    .await;
    let mut got = Vec::new();
    while got.len() < 5 {
        got.push(
            tokio::time::timeout(Duration::from_secs(10), seen.recv())
                .await
                .unwrap()
                .unwrap(),
        );
    }
    for expected in [
        "Move { x: 100, y: 50 }",
        "Pressed { code: 30, extended: false, extended1: false }",
        "Pressed { code: 72, extended: true, extended1: false }",
        "Released { code: 30, extended: false, extended1: false }",
    ] {
        assert!(
            got.iter().any(|g| g == expected),
            "missing {expected} in {got:?}"
        );
    }

    p.send(Request::Close).await;
    loop {
        if let Event::Closed { .. } = p.next().await {
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_and_changed_certificate_are_refused() {
    let (srv, _seen) = server().await;
    let port = srv.port;

    // Learn the real fingerprint first.
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!()
    };

    let mut p = spawn();
    p.send(connect(port, "wrong", Some(fingerprint), None))
        .await;
    let Event::Error { message } = p.next().await else {
        panic!("a bad password must fail")
    };
    eprintln!("bad password message: {message}");
    // The app turns this into "ask for the password" (see crates/app sessions.rs).
    assert!(rdp_proto::is_auth_failure(&message), "{message}");

    let mut p = spawn();
    p.send(connect(
        port,
        "secret",
        Some("SHA256:someone-else".into()),
        Some("SHA256:ignored".into()),
    ))
    .await;
    let Event::CertificateChanged { fingerprint } = p.next().await else {
        panic!("a changed key must be refused")
    };
    assert_ne!(fingerprint, "SHA256:someone-else");
}

/// The test server knows NTLM only: with a fallback the Kerberos sign-in ends with it, without
/// one there is no connection.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_with_kerberos_signs_in_with_ntlm_only_if_it_may() {
    let (srv, _seen) = server().await;
    let mut p = spawn();
    p.send(connect(srv.port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    // A port nothing listens on: there is no KDC.
    let kdc = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    for fallback in [true, false] {
        let mut request = connect(srv.port, "secret", None, Some(fingerprint.clone()));
        if let Request::Connect(c) = &mut request {
            c.kerberos = Some(Box::new(rdp_proto::Kerberos {
                // The test account has no domain, and a realm would be its domain for NTLM too.
                realm: None,
                kdc: Some(kdc.to_string()),
                name: Some("server.test.local".into()),
                fallback,
            }));
        }
        let mut p = spawn();
        p.send(request).await;
        match p.next().await {
            Event::Connected { .. } if fallback => {}
            Event::Error { message } if !fallback => eprintln!("Kerberos only: {message}"),
            event => panic!("fallback {fallback}: {event:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_come_in_the_language_the_app_passes() {
    // A port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mugs-rdp"))
        .env("MUGS_LANG", "en")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut p = Proc {
        stdin: child.stdin.take().unwrap(),
        stdout: child.stdout.take().unwrap(),
        child,
    };
    p.send(connect(port, "secret", None, None)).await;
    let Event::Error { message } = p.next().await else {
        panic!("a closed port must fail")
    };
    assert!(message.starts_with("cannot connect: "), "{message}");
    let Event::Closed { reason } = p.next().await else {
        panic!("the process must say why it ends")
    };
    assert_eq!(reason, "Could not connect.");
}

/// The process limits its own data memory (Linux): a session stays far below the ceiling.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn the_process_runs_under_a_memory_ceiling() {
    let (srv, _seen) = server().await;
    let port = srv.port;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint)))
        .await;
    assert!(matches!(p.next().await, Event::Connected { .. }));
    // Until the first picture has arrived.
    while !matches!(p.next().await, Event::Frame { .. }) {}
    let pid = p.child.id().unwrap();
    let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
    let data = limits
        .lines()
        .find(|l| l.starts_with("Max data size"))
        .unwrap();
    assert!(data.contains("1610612736"), "{data}");
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let kib = |key: &str| -> u64 {
        status
            .lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap()
            .parse()
            .unwrap()
    };
    let (vm_data, rss) = (kib("VmData:"), kib("VmHWM:"));
    eprintln!("RDP process at 800x600: VmData {vm_data} KiB, peak RSS {rss} KiB");
    assert!(vm_data < 512 * 1024, "far below the ceiling: {vm_data} KiB");
}

/// Files both ways through the clipboard: the server's list arrives by itself, its contents
/// only when asked; the client's file is read only when the server asks for it.
#[tokio::test(flavor = "multi_thread")]
async fn files_move_through_the_clipboard_only_when_asked() {
    let (srv, _seen, clip) = server_with(Some(Offer::Files)).await;
    let port = srv.port;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint)))
        .await;
    assert!(matches!(p.next().await, Event::Connected { .. }));

    let files = loop {
        let e = p.next().await;
        if let Event::RemoteFiles(f) = e {
            break f;
        }
    };
    assert_eq!(
        files,
        vec![
            rdp_proto::ClipFile {
                name: "katalog".into(),
                is_dir: true,
                ..Default::default()
            },
            rdp_proto::ClipFile {
                name: "pusty.txt".into(),
                folder: vec!["katalog".into(), "2026".into()],
                ..Default::default()
            },
            rdp_proto::ClipFile {
                name: "raport.txt".into(),
                size: SERVER_FILE.len() as u64,
                folder: vec!["katalog".into()],
                ..Default::default()
            }
        ]
    );

    // An empty file ends at once, without asking the server (which would answer with bytes).
    for (wanted, contents) in [(1, &b""[..]), (2, SERVER_FILE)] {
        p.send(Request::FileChunkWanted {
            index: wanted,
            position: 0,
        })
        .await;
        let chunk = loop {
            let e = p.next().await;
            if let Event::FileChunk { index, data } = e {
                break (index, data);
            }
        };
        assert_eq!(chunk, (wanted, Some(contents.to_vec())));
    }
    p.send(Request::FileChunkWanted {
        index: 5,
        position: 0,
    })
    .await;
    let refused = loop {
        if let Event::FileChunk { index, data } = p.next().await {
            break (index, data);
        }
    };
    assert_eq!(refused, (5, None), "no such file on the server's list");

    // The client offers a folder with a file; the server pastes it and asks for the contents.
    p.send(Request::ClipboardFiles {
        offer: 3,
        files: vec![
            rdp_proto::ClipFile {
                name: "moje".into(),
                is_dir: true,
                ..Default::default()
            },
            rdp_proto::ClipFile {
                name: "z-klienta.txt".into(),
                size: 11,
                folder: vec!["moje".into()],
                ..Default::default()
            },
        ],
    })
    .await;
    let (stream_id, index, position) = loop {
        let e = p.next().await;
        if let Event::FileRead {
            stream_id,
            offer,
            index,
            position,
            size,
        } = e
        {
            assert_eq!(offer, 3);
            assert!(size <= rdp_proto::FILE_CHUNK);
            break (stream_id, index, position);
        }
    };
    assert_eq!((index, position), (1, 0));
    p.send(Request::FileData {
        stream_id,
        data: Some(b"hello world".to_vec()),
    })
    .await;
    let mut got = Vec::new();
    while let Ok(m) = clip.recv_timeout(Duration::from_secs(10)) {
        got.push(m);
        if got.iter().any(|m| m.starts_with("got")) {
            break;
        }
    }
    assert!(
        got.contains(&"list moje,moje\\z-klienta.txt".to_string()),
        "{got:?}"
    );
    assert!(got.contains(&"got hello world".to_string()), "{got:?}");

    // Ending the offer (focus gone): the server's clipboard is emptied once; a second
    // end has nothing to end and leaves the server's clipboard alone.
    p.send(Request::ClipboardFiles {
        offer: 0,
        files: Vec::new(),
    })
    .await;
    p.send(Request::ClipboardFiles {
        offer: 0,
        files: Vec::new(),
    })
    .await;
    let mut copies = Vec::new();
    while let Ok(m) = clip.recv_timeout(Duration::from_secs(2)) {
        copies.push(m);
    }
    assert_eq!(copies, vec!["copy 0".to_string()]);
}

/// Images both ways: the server's bitmap (24-bit, padded rows) arrives as a PNG of exactly its
/// pixels; a local PNG reaches the server as a 32-bit bitmap of the same pixels; something that
/// is not an image ends the offer instead of being sent cut or broken.
#[tokio::test(flavor = "multi_thread")]
async fn images_move_through_the_clipboard_both_ways() {
    let (srv, _seen, clip) = server_with(Some(Offer::Image)).await;
    let port = srv.port;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint)))
        .await;
    assert!(matches!(p.next().await, Event::Connected { .. }));

    let png = loop {
        if let Event::ClipboardImage(png) = p.next().await {
            break png;
        }
    };
    assert_eq!(
        rdp_proto::image::from_png(&png),
        Some(test_image()),
        "the server's pixels, top row first"
    );

    p.send(Request::ClipboardImage(
        rdp_proto::image::to_png(&test_image()).unwrap(),
    ))
    .await;
    let mut got = Vec::new();
    while let Ok(m) = clip.recv_timeout(Duration::from_secs(10)) {
        got.push(m);
        if got.iter().any(|m| m.starts_with("dib")) {
            break;
        }
    }
    assert!(got.contains(&"dib ok".to_string()), "{got:?}");

    // Not a PNG: nothing is offered (an empty list), never a broken bitmap.
    p.send(Request::ClipboardImage(b"not a png".to_vec())).await;
    let mut after = Vec::new();
    while let Ok(m) = clip.recv_timeout(Duration::from_secs(3)) {
        after.push(m);
    }
    assert_eq!(after, vec!["copy 0".to_string()]);
}

/// Connects to the test server, accepting its certificate.
async fn signed_in(port: u16) -> Proc {
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    p.send(connect(port, "secret", None, Some(fingerprint)))
        .await;
    assert!(matches!(p.next().await, Event::Connected { .. }));
    p
}

/// The same, then waits for the first frame.
async fn connected(port: u16) -> Proc {
    let mut p = signed_in(port).await;
    while !matches!(p.next().await, Event::Pointer(_)) {}
    // Display control opens a moment after logon.
    tokio::time::sleep(Duration::from_millis(500)).await;
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_goes_away_is_said_to_be_dropped() {
    let (srv, _seen) = server().await;
    let mut p = connected(srv.port).await;
    // Kills the server: the process finds its connection gone.
    drop(srv);
    loop {
        match p.next().await {
            Event::Dropped => break,
            Event::Closed { reason } => panic!("not said to be dropped: {reason}"),
            _ => {}
        }
    }
    assert!(matches!(p.next().await, Event::Closed { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_print_job_for_a_queue_that_is_not_there_is_reported() {
    let (srv, _seen, _said) = start(Some("printer")).await;
    let port = srv.port;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    let Request::Connect(mut c) = connect(port, "secret", None, Some(fingerprint)) else {
        unreachable!()
    };
    c.smart_cards = false;
    // No such queue: the real `lp` (or none at all) fails, and nothing is printed.
    c.printers = vec!["mugs-test-no-such-queue".into()];
    p.send(Request::Connect(c)).await;
    assert!(matches!(p.next().await, Event::Connected { .. }));
    loop {
        if let Event::PrintFailed(queue) = p.next().await {
            assert_eq!(queue, "mugs-test-no-such-queue");
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_folder_is_read_and_written_and_nothing_outside_it() {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path().join("share");
    std::fs::create_dir(&share).unwrap();
    std::fs::write(share.join("hello.txt"), "hello").unwrap();
    let (srv, _seen, said) = start(Some("drives")).await;
    let port = srv.port;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    let Request::Connect(mut c) = connect(port, "secret", None, Some(fingerprint)) else {
        unreachable!()
    };
    c.smart_cards = false;
    c.drives = vec![rdp_proto::SharedFolder {
        name: "share".into(),
        path: share.canonicalize().unwrap().to_str().unwrap().into(),
        write: true,
    }];
    c.write_limit = 1 << 20;
    p.send(Request::Connect(c)).await;
    assert!(matches!(p.next().await, Event::Connected { .. }));
    // The session loop sends the answers: read its events meanwhile.
    tokio::spawn(async move {
        loop {
            p.next().await;
        }
    });
    let lines = tokio::task::spawn_blocking(move || {
        let mut lines = Vec::new();
        while lines.len() < 3 {
            match said.recv_timeout(Duration::from_secs(10)) {
                Ok(line) if line.starts_with("drive ") => lines.push(line),
                Ok(_) => {}
                Err(e) => panic!("after {lines:?}: {e}"),
            }
        }
        lines
    })
    .await
    .unwrap();
    assert_eq!(
        lines,
        [
            "drive read hello",
            "drive wrote 11",
            "drive outside c0000033"
        ]
    );
    let written = std::fs::read_to_string(share.join("new.txt")).unwrap();
    assert_eq!(written, "from server");
    assert!(!dir.path().join("x").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_from_the_server_arrives_as_pcm_when_asked() {
    let (srv, _seen) = server().await;
    let port = srv.port;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    let Request::Connect(mut c) = connect(port, "secret", None, Some(fingerprint)) else {
        unreachable!()
    };
    c.sound = true;
    p.send(Request::Connect(c)).await;
    assert!(matches!(p.next().await, Event::Connected { .. }));
    loop {
        if let Event::Audio {
            rate,
            channels,
            pcm,
        } = p.next().await
        {
            assert_eq!((rate, channels, pcm.as_slice()), (44_100, 2, SERVER_SOUND));
            break;
        }
    }
    // A resize while it plays: Windows would go silent after a live one, so it connects again at
    // the new size (by now this server could do it live), and the sound goes on.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(srv.accepted(), 2);
    p.send(Request::Resize {
        width: 1000,
        height: 700,
        scale: 100,
    })
    .await;
    let mut resized = false;
    loop {
        match p.next().await {
            Event::Resized { width, height } => {
                assert_eq!((width, height), (1000, 700));
                resized = true;
            }
            Event::Audio { .. } if resized => break,
            _ => {}
        }
    }
    assert_eq!(srv.accepted(), 3);
}

/// After a resize the session goes on at the new size: a `Resized` (never a second
/// `Connected`, which the app does not expect), then frames and input as before.
async fn resized_and_alive(p: &mut Proc, seen: &mut mpsc::UnboundedReceiver<Seen>, w: u16, h: u16) {
    loop {
        match p.next().await {
            Event::Resized { width, height } => {
                assert_eq!((width, height), (w, h));
                break;
            }
            Event::Frame { .. } | Event::Pointer(_) => {}
            other => panic!("unexpected after resize: {other:?}"),
        }
    }
    while !matches!(p.next().await, Event::Frame { .. }) {}
    while seen.try_recv().is_ok() {}
    // A new position each time: the client sends only changes.
    p.send(Request::Input(vec![Input::MouseMove {
        x: w / 2,
        y: h / 2,
    }]))
    .await;
    let got = tokio::time::timeout(Duration::from_secs(10), seen.recv())
        .await
        .expect("no input after the resize")
        .unwrap();
    assert_eq!(got, format!("Move {{ x: {}, y: {} }}", w / 2, h / 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_follows_the_window_size() {
    let (srv, mut seen) = server().await;
    let port = srv.port;
    let mut p = connected(port).await;
    // Live, on the same connection (the server reactivates).
    for (w, h) in [(1024, 768), (1280, 720), (802, 601)] {
        p.send(Request::Resize {
            width: w,
            height: h,
            scale: 100,
        })
        .await;
        // An odd width is made even (display control requires it).
        let w = w & !1;
        resized_and_alive(&mut p, &mut seen, w, h).await;
    }
    assert_eq!(srv.accepted(), 2, "the certificate probe and one session");
    p.send(Request::Close).await;
    loop {
        if let Event::Closed { .. } = p.next().await {
            break;
        }
    }
}

/// Two monitors, the second left of the primary and lower: live where the server has display
/// control, else at a new connection; kept over a reconnect, gone with the next resize.
#[tokio::test(flavor = "multi_thread")]
async fn monitors_are_asked_for_and_kept() {
    let monitors = || {
        let at = |left, top, primary| rdp_proto::Monitor {
            left,
            top,
            width: 800,
            height: 600,
            scale: 100,
            primary,
        };
        Request::Monitors(vec![at(0, 0, true), at(-800, 120, false)])
    };
    let asked = "800x600@0,0 800x600@-800,120";
    let next = |display: &std::sync::mpsc::Receiver<String>| loop {
        let line = display.recv_timeout(Duration::from_secs(10)).unwrap();
        if line.starts_with("display layout ") || line.starts_with("display connect ") {
            return line;
        }
    };
    for mode in [None, Some("fixed")] {
        let (srv, mut seen, display) = start(mode).await;
        let mut p = connected(srv.port).await;
        // Display control is up once the picture came.
        tokio::time::sleep(Duration::from_millis(500)).await;
        p.send(monitors()).await;
        if mode.is_some() {
            while !matches!(p.raw().await, Event::MayReconnect) {}
            p.send(Request::Reconnect(true)).await;
            assert_eq!(next(&display), format!("display connect {asked}"));
        } else {
            assert_eq!(next(&display), format!("display layout {asked}"));
        }
        resized_and_alive(&mut p, &mut seen, 1600, 720).await;
        // The picture of the second half comes too.
        while !matches!(p.next().await, Event::Frame { x, .. } if x >= 800) {}
        // One was for the certificate question.
        assert_eq!(srv.accepted(), if mode.is_some() { 3 } else { 2 });
        if mode.is_none() {
            // Another speed mode connects again: with the same monitors.
            p.send(Request::Quality(Quality {
                performance_flags: 0x180,
                ..Quality::default()
            }))
            .await;
            while !matches!(p.raw().await, Event::MayReconnect) {}
            p.send(Request::Reconnect(true)).await;
            assert_eq!(next(&display), format!("display connect {asked}"));
            resized_and_alive(&mut p, &mut seen, 1600, 720).await;
            p.send(Request::Resize {
                width: 1024,
                height: 768,
                scale: 100,
            })
            .await;
            resized_and_alive(&mut p, &mut seen, 1024, 768).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resize_before_display_control_reconnects_at_the_new_size() {
    let (srv, mut seen) = server().await;
    let port = srv.port;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    // A resize queued with the connection usually comes before display control is up (then
    // the process reconnects); sometimes the channel wins and it is live. Try until it
    // reconnects.
    for _ in 0..10 {
        let before = srv.accepted();
        let mut p = spawn();
        p.send(connect(port, "secret", None, Some(fingerprint.clone())))
            .await;
        p.send(Request::Resize {
            width: 1000,
            height: 700,
            scale: 100,
        })
        .await;
        assert!(matches!(p.next().await, Event::Connected { .. }));
        resized_and_alive(&mut p, &mut seen, 1000, 700).await;
        if srv.accepted() - before == 2 {
            return;
        }
    }
    panic!("the resize never took the reconnect path");
}

/// Another speed mode: a new connection (with the password the process has), after the app's
/// yes; frames held back to a few a second still all arrive.
#[tokio::test(flavor = "multi_thread")]
async fn another_speed_mode_connects_again_and_still_draws() {
    let (srv, mut seen) = server().await;
    let mut p = connected(srv.port).await;
    let before = srv.accepted();
    p.send(Request::Quality(Quality {
        performance_flags: 0x2f,
        frame_ms: 125,
        low_sound: true,
    }))
    .await;
    resized_and_alive(&mut p, &mut seen, 800, 600).await;
    assert_eq!(srv.accepted(), before + 1);
}

/// The app says no (the file locked, the host or its certificate changed): no new connection,
/// so no password goes out again.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_reconnect_ends_the_session_without_connecting() {
    let (srv, _seen) = server().await;
    let port = srv.port;
    let mut p = spawn();
    p.send(connect(port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    for _ in 0..10 {
        let before = srv.accepted();
        let mut p = spawn();
        p.send(connect(port, "secret", None, Some(fingerprint.clone())))
            .await;
        // Before display control is up: the resize needs a new connection.
        p.send(Request::Resize {
            width: 1000,
            height: 700,
            scale: 100,
        })
        .await;
        loop {
            match p.raw().await {
                Event::MayReconnect => {
                    p.send(Request::Reconnect(false)).await;
                    while !matches!(p.raw().await, Event::Closed { .. }) {}
                    assert_eq!(srv.accepted() - before, 1);
                    return;
                }
                // The channel won: the resize was live. Try again.
                Event::Resized { .. } => break,
                _ => {}
            }
        }
    }
    panic!("the resize never needed a new connection");
}

/// Against a real server, by hand (never in CI):
/// `MRM_RDP_LIVE=host:port MRM_RDP_USER=… MRM_RDP_PASSWORD=… cargo test … -- --ignored live`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real RDP server"]
async fn live_server_follows_the_window_size() {
    let var = |n| std::env::var(n).unwrap_or_else(|_| panic!("set {n}"));
    let live = var("MRM_RDP_LIVE");
    let (host, port) = live.rsplit_once(':').expect("host:port");
    let request = |trust: Option<String>| {
        let Request::Connect(mut c) = connect(port.parse().unwrap(), "", None, trust) else {
            unreachable!()
        };
        c.host = host.into();
        c.server_name = host.into();
        c.username = var("MRM_RDP_USER");
        c.password = var("MRM_RDP_PASSWORD");
        c.width = 1024;
        c.height = 768;
        Request::Connect(c)
    };
    let mut p = spawn();
    p.send(request(None)).await;
    let fingerprint = match p.next().await {
        Event::UnknownCertificate { fingerprint } => fingerprint,
        other => panic!("{other:?}"),
    };
    let mut p = spawn();
    p.send(request(Some(fingerprint))).await;
    let Event::Connected { width, height, .. } = p.next().await else {
        panic!("expected Connected")
    };
    eprintln!("connected {width}x{height}");
    // Let the logon finish and the screen arrive.
    let until = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < until {
        if let Ok(e) = tokio::time::timeout(
            Duration::from_millis(200),
            rdp_proto::read::<_, Event>(&mut p.stdout),
        )
        .await
        {
            match e.unwrap() {
                Some(Event::Frame { .. } | Event::Pointer(_)) => {}
                other => panic!("before resizing: {other:?}"),
            }
        }
    }
    for (w, h) in [(1280, 720), (900, 700), (1366, 768), (1024, 768)] {
        eprintln!("resize to {w}x{h}");
        p.send(Request::Resize {
            width: w,
            height: h,
            scale: 100,
        })
        .await;
        let (mut size, mut frames) = (None, 0);
        let until = tokio::time::Instant::now() + Duration::from_secs(6);
        while tokio::time::Instant::now() < until {
            if let Ok(e) = tokio::time::timeout(
                Duration::from_millis(200),
                rdp_proto::read::<_, Event>(&mut p.stdout),
            )
            .await
            {
                match e.unwrap() {
                    Some(Event::Frame {
                        x,
                        y,
                        width,
                        height,
                        ..
                    }) => {
                        if let Some((sw, sh)) = size {
                            assert!(x + width <= sw && y + height <= sh, "outside {sw}x{sh}");
                            frames += 1;
                        }
                    }
                    Some(Event::Pointer(_)) => {}
                    Some(Event::Resized { width, height }) => {
                        eprintln!("  resized {width}x{height}");
                        size = Some((width, height));
                    }
                    other => panic!("after resizing to {w}x{h}: {other:?}"),
                }
            }
        }
        assert_eq!(size, Some((w, h)), "no resize to {w}x{h}");
        assert!(frames > 0, "nothing drawn at {w}x{h}");
    }
    p.send(Request::Close).await;
}

/// Many small touching updates reach the app as far fewer pictures, and nothing is lost.
#[tokio::test(flavor = "multi_thread")]
async fn small_updates_are_joined() {
    let (srv, _seen, _lines) = start(Some("tiles")).await;
    // Read at once: a test that waits would let the updates pile up.
    let mut p = signed_in(srv.port).await;
    let mut covered = vec![false; 320 * 320];
    let (mut frames, mut bytes, mut first) = (0, 0, None);
    while covered.iter().any(|c| !c) {
        if let Event::Frame {
            x,
            y,
            width,
            height,
            rgba,
        } = p.next().await
        {
            if x >= 320 || y >= 320 {
                continue;
            }
            first.get_or_insert_with(std::time::Instant::now);
            frames += 1;
            bytes += rgba.len();
            for row in y..(y + height).min(320) {
                for col in x..(x + width).min(320) {
                    covered[usize::from(row) * 320 + usize::from(col)] = true;
                }
            }
        }
    }
    // Each tile alone would be 100. Only what has already arrived is joined, and on the Windows and
    // macOS runners the client keeps up with the server, so there the count says nothing.
    assert!(!cfg!(target_os = "linux") || frames < 60, "{frames} frames");
    println!(
        "tiles: {frames} frames, {bytes} bytes, {:?} from the first",
        first.unwrap().elapsed()
    );
}

/// A tab nobody sees: the server is asked to stop, no picture reaches the app even from one that
/// sends it anyway, and the whole desktop comes when it is shown again.
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_session_gets_no_picture_and_all_of_it_when_shown() {
    let (srv, _seen, lines) = start(None).await;
    let mut p = signed_in(srv.port).await;
    // The first picture and the pointer, in either order.
    let (mut frame, mut pointer) = (false, false);
    while !(frame && pointer) {
        match p.next().await {
            Event::Frame { .. } => frame = true,
            Event::Pointer(_) => pointer = true,
            _ => {}
        }
    }
    let said = |line: &str| {
        assert_eq!(lines.recv_timeout(Duration::from_secs(10)).unwrap(), line);
    };

    p.send(Request::Visible(false)).await;
    said("display suppressed");
    // The test server sends a bitmap all the same.
    while let Ok(event) = tokio::time::timeout(
        Duration::from_secs(1),
        rdp_proto::read::<_, Event>(&mut p.stdout),
    )
    .await
    {
        assert!(
            !matches!(event.unwrap(), Some(Event::Frame { .. }) | None),
            "a picture for a hidden session"
        );
    }
    // Saying the same again changes nothing.
    p.send(Request::Visible(false)).await;

    p.send(Request::Visible(true)).await;
    said("display resumed");
    loop {
        if let Event::Frame {
            x: 0,
            y: 0,
            width: 800,
            height,
            rgba,
        } = p.next().await
        {
            assert_eq!(rgba.len(), 800 * 4 * usize::from(height));
            // The bitmap sent while hidden is in it.
            let at = (21 * 800 + 11) * 4;
            assert!(rgba[at].abs_diff(0xC0) <= 24, "{:?}", &rgba[at..at + 4]);
            break;
        }
    }
}

/// Hidden, only the picture stops: the clipboard and the sound go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_session_still_has_clipboard_and_sound() {
    let (srv, _seen, clip) = server_with(Some(Offer::Image)).await;
    let mut p = connected(srv.port).await;
    p.send(Request::Visible(false)).await;
    p.send(Request::ClipboardText("z ukrytej karty".into()))
        .await;
    // Lines of the server's own copy and of the display come on the same channel.
    let mut lines = Vec::new();
    while !lines.iter().any(|l| l == "copy 1") {
        lines.push(
            clip.recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("no copy from the client: {lines:?}")),
        );
    }

    let (srv, _seen) = server().await;
    let mut p = spawn();
    p.send(connect(srv.port, "secret", None, None)).await;
    let Event::UnknownCertificate { fingerprint } = p.next().await else {
        panic!("unknown cert must be asked")
    };
    let mut p = spawn();
    let Request::Connect(mut c) = connect(srv.port, "secret", None, Some(fingerprint)) else {
        unreachable!()
    };
    c.sound = true;
    p.send(Request::Connect(c)).await;
    // Taken up as the session starts, before the sound channel opens.
    p.send(Request::Visible(false)).await;
    while !matches!(p.next().await, Event::Audio { .. }) {}
}

/// A TCP relay to the server that, while `room` is 0, takes nothing more from the client; what
/// the server sends still passes. A small receive buffer, so the client's write soon waits.
fn relay(server: u16) -> (u16, Arc<AtomicUsize>) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(16 * 1024).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(4).unwrap();
    let port = listener.local_addr().unwrap().port();
    let room = Arc::new(AtomicUsize::new(usize::MAX));
    let shared = room.clone();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((client, _)) = listener.accept().await {
            let upstream = tokio::net::TcpStream::connect(("127.0.0.1", server))
                .await
                .unwrap();
            let (mut from_client, mut to_client) = client.into_split();
            let (mut from_server, mut to_server) = upstream.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut from_server, &mut to_client).await });
            let room = shared.clone();
            tokio::spawn(async move {
                let mut buf = [0; 4096];
                loop {
                    let most = room.load(Ordering::SeqCst).min(buf.len());
                    if most == 0 {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        continue;
                    }
                    let Ok(n @ 1..) = from_client.read(&mut buf[..most]).await else {
                        break;
                    };
                    if to_server.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    if room.load(Ordering::SeqCst) != usize::MAX {
                        room.fetch_sub(n, Ordering::SeqCst);
                    }
                }
            });
        }
    });
    (port, room)
}

/// A server that does not read during a large paste: the session goes on answering, and the
/// keys and buttons let go meanwhile reach the server once it reads again.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_paste_the_server_does_not_read_blocks_nothing() {
    let (srv, mut seen, _clip) = server_with(Some(Offer::Image)).await;
    let (port, room) = relay(srv.port);
    let mut p = signed_in(port).await;
    while !matches!(p.next().await, Event::ClipboardImage(_)) {}

    // Room for the offer of the picture, not for the picture itself (12 MB as a bitmap).
    room.store(64 * 1024, Ordering::SeqCst);
    let (width, height) = (2048, 1536);
    let picture = rdp_proto::image::Rgba {
        width,
        height,
        pixels: vec![0x80; (width * height * 4) as usize],
    };
    p.send(Request::ClipboardImage(
        rdp_proto::image::to_png(&picture).unwrap(),
    ))
    .await;
    tokio::time::timeout(Duration::from_secs(20), async {
        while room.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the paste began");
    tokio::time::sleep(Duration::from_millis(500)).await;

    for down in [true, false] {
        p.send(Request::Input(vec![
            Input::Key {
                scancode: 0x1E,
                down,
            },
            Input::MouseButton { button: 0, down },
        ]))
        .await;
    }
    // Answered by the session loop itself (no such file): it is not stuck in a write.
    p.send(Request::FileChunkWanted {
        index: 99,
        position: 0,
    })
    .await;
    while !matches!(
        p.next().await,
        Event::FileChunk {
            index: 99,
            data: None
        }
    ) {}

    room.store(usize::MAX, Ordering::SeqCst);
    let mut got = Vec::new();
    while !got
        .iter()
        .any(|g: &String| g.ends_with("button: Left, pressed: false }"))
    {
        got.push(
            tokio::time::timeout(Duration::from_secs(30), seen.recv())
                .await
                .unwrap_or_else(|_| panic!("releases lost: {got:?}"))
                .unwrap(),
        );
    }
    assert!(
        got.contains(&"Released { code: 30, extended: false, extended1: false }".to_string()),
        "{got:?}"
    );
}
