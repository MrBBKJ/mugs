use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

/// What a server sends up to the first picture: RFB 3.8, the given security type.
fn greeting(security: u8, width: u16, height: u16) -> Vec<u8> {
    let mut out = b"RFB 003.008\n".to_vec();
    out.extend([1, security]);
    if security == 2 {
        out.extend([7; 16]);
    }
    out.extend(0_u32.to_be_bytes());
    out.extend(width.to_be_bytes());
    out.extend(height.to_be_bytes());
    out.extend(Vec::<u8>::from(PixelFormat::rgba()));
    out.extend(2_u32.to_be_bytes());
    out.extend(b"vm");
    out
}

fn rect(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> Vec<u8> {
    let mut out: Vec<u8> = [x, y, w, h]
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect();
    out.extend(encoding.to_be_bytes());
    out
}

fn update(rects: u16) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend(rects.to_be_bytes());
    out
}

/// A server that says `bytes` and hangs up (`stay`: after the client has gone).
fn server(bytes: Vec<u8>, stay: bool) -> DuplexStream {
    let (client, server) = duplex(64 * 1024);
    tokio::spawn(async move {
        let (mut read, mut write) = tokio::io::split(server);
        let drain = tokio::spawn(async move {
            let mut buf = [0; 1024];
            while matches!(read.read(&mut buf).await, Ok(1..)) {}
        });
        let _ = write.write_all(&bytes).await;
        if !stay {
            // Hangs up, but takes what the client says until then.
            let _ = write.shutdown().await;
        }
        let _ = drain.await;
    });
    client
}

async fn open(bytes: Vec<u8>, password: Option<&str>) -> Result<Connected, Error> {
    let password = password.map(|p| Zeroizing::new(p.to_string()));
    let connecting = connect(server(bytes, false), None, password, ());
    tokio::time::timeout(Duration::from_secs(5), connecting)
        .await
        .expect("no hang")
}

/// Every message until the session ends; the reason it gave.
async fn rest(mut c: Connected) -> (Vec<Vec<u8>>, Option<String>) {
    let mut frames = Vec::new();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), c.output.recv()).await;
        match message.expect("the session ends") {
            Some(Msg::Frame(f)) => frames.push(f),
            Some(Msg::Clipboard(_)) => {}
            Some(Msg::Ended(reason)) => return (frames, reason),
            None => return (frames, None),
        }
    }
}

#[tokio::test]
async fn a_picture_arrives_opaque_and_data_cut_anywhere_ends_quietly() {
    let mut bytes = greeting(1, 4, 2);
    bytes.extend(update(2));
    bytes.extend(rect(1, 0, 2, 1, 0));
    bytes.extend([1, 2, 3, 0, 4, 5, 6, 0]);
    // Copy those two pixels to the row below.
    bytes.extend(rect(0, 1, 2, 1, 1));
    bytes.extend([0, 1, 0, 0]);
    let c = open(bytes.clone(), None).await.ok().expect("connects");
    assert_eq!((c.size, c.password_used), ((4, 2), false));
    let (frames, _) = rest(c).await;
    assert_eq!(frames[0], rdp::frame(rdp::RESIZED, 0, 0, 4, 2, &[]));
    for end in 0..bytes.len() {
        if let Ok(c) = open(bytes[..end].to_vec(), None).await {
            rest(c).await;
        }
    }
}

#[tokio::test]
async fn hostile_sizes_end_the_session() {
    for (w, h) in [(0, 0), (8193, 1), (8192, 8192), (u16::MAX, u16::MAX)] {
        assert!(open(greeting(1, w, h), None).await.is_err(), "{w}x{h}");
    }
    let mut huge_name = greeting(1, 4, 4);
    huge_name.truncate(huge_name.len() - 6);
    huge_name.extend(u32::MAX.to_be_bytes());
    assert!(open(huge_name, None).await.is_err());
    let tails: [Vec<u8>; 5] = [
        // A rectangle past the screen.
        [update(1), rect(3, 3, 2, 2, 0)].concat(),
        // A new size over the limit.
        [update(1), rect(0, 0, 8192, 8192, -223)].concat(),
        // A compressed block larger than allowed.
        [
            update(1),
            rect(0, 0, 4, 4, 16),
            u32::MAX.to_be_bytes().to_vec(),
        ]
        .concat(),
        // An encoding that was not asked for.
        [update(1), rect(0, 0, 4, 4, 7)].concat(),
        // An unknown message.
        vec![200],
    ];
    for tail in tails {
        let c = open([greeting(1, 4, 4), tail].concat(), None).await;
        let (_, reason) = rest(c.ok().expect("connects")).await;
        assert!(reason.is_some());
    }
}

#[tokio::test]
async fn a_missing_and_a_wrong_password_are_told_apart() {
    let ask = greeting(2, 4, 4);
    assert!(matches!(
        open(ask.clone(), None).await,
        Err(Error::Auth { tried: false })
    ));
    // Version, the offered types and the challenge.
    let mut refused = ask[..14 + 16].to_vec();
    refused.extend(1_u32.to_be_bytes());
    refused.extend(4_u32.to_be_bytes());
    refused.extend(b"nope");
    let answer = open(refused, Some("secret")).await;
    assert!(matches!(answer, Err(Error::Auth { tried: true })));
    let c = open(greeting(2, 4, 4), Some("secret"))
        .await
        .ok()
        .expect("connects");
    assert!(c.password_used);
}

#[tokio::test]
async fn a_page_that_takes_nothing_makes_nothing_pile_up() {
    let mut bytes = greeting(1, 64, 64);
    for _ in 0..2000 {
        bytes.extend(update(1));
        bytes.extend(rect(0, 0, 64, 64, 0));
        bytes.resize(bytes.len() + 64 * 64 * 4, 9);
    }
    let c = connect(server(bytes, true), None, None, ())
        .await
        .ok()
        .expect("connects");
    // All of it is taken in while nobody reads; what waits for the page is one picture.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut output = c.output;
    let mut frames = 0;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(500), output.recv()).await {
        frames += 1;
    }
    assert!(frames < 20, "{frames}");
}

#[test]
fn keys_are_released_as_pressed_and_alt_gr_leaves_no_control() {
    let mut keys = Keys::default();
    let mut sent = |code: &str, key: &str, down| {
        let mut out = Vec::new();
        let input = Input::Key {
            code: code.into(),
            key: key.into(),
            down,
        };
        keys.apply(input, (10, 10), &mut out);
        out.into_iter()
            .map(|e| match e {
                X11Event::KeyEvent(k) => (k.keycode, k.down),
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(sent("ShiftLeft", "Shift", true), [(0xffe1, true)]);
    assert_eq!(sent("KeyA", "A", true), [(0x41, true)]);
    assert_eq!(sent("ShiftLeft", "Shift", false), [(0xffe1, false)]);
    assert_eq!(sent("KeyA", "a", false), [(0x41, false)]);
    assert_eq!(sent("ControlLeft", "Control", true), [(0xffe3, true)]);
    assert_eq!(sent("AltRight", "AltGraph", true), [(0xffe3, false)]);
    assert_eq!(sent("KeyA", "ą", true), [(0x0100_0105, true)]);
    assert_eq!(sent("F5", "F5", true), [(0xffc2, true)]);
    assert_eq!(sent("Quote", "Dead", true), []);
    assert_eq!(keysym("KeyE", "é"), Some(0xe9));
    assert_eq!(keysym("ControlRight", "Control"), Some(0xffe4));
    assert_eq!(keysym("KeyF", "F25"), None);
}

#[test]
fn the_wheel_adds_up_and_the_pointer_stays_on_the_screen() {
    let mut keys = Keys::default();
    let mut out = Vec::new();
    keys.apply(Input::MouseMove { x: 500, y: 3 }, (10, 10), &mut out);
    let wheel = Input::Wheel {
        units: -60,
        horizontal: false,
    };
    keys.apply(wheel.clone(), (10, 10), &mut out);
    keys.apply(wheel, (10, 10), &mut out);
    let masks: Vec<_> = out
        .iter()
        .map(|e| match e {
            X11Event::PointerEvent(p) => (p.position_x, p.position_y, p.bottons),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(masks, [(9, 3, 0), (9, 3, 16), (9, 3, 0)]);
}

fn cut(extended: bool, bytes: &[u8]) -> Vec<u8> {
    let length = bytes.len() as i32;
    let mut out = vec![3, 0, 0, 0];
    out.extend(if extended { -length } else { length }.to_be_bytes());
    out.extend(bytes);
    out
}

fn packed(data: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
    std::io::Write::write_all(&mut out, data).unwrap();
    std::io::Write::flush(&mut out).unwrap();
    out.get_ref().clone()
}

/// A `provide` message of the server, without the RFB header.
fn provide(claimed: u32, text: &[u8]) -> Vec<u8> {
    let mut out = 0x1000_0001_u32.to_be_bytes().to_vec();
    out.extend(packed(&[&claimed.to_be_bytes()[..], text].concat()));
    out
}

fn sent(events: &[X11Event]) -> Vec<(bool, Vec<u8>)> {
    events
        .iter()
        .map(|e| match e {
            X11Event::CutText(extended, bytes) => (*extended, bytes.clone()),
            _ => unreachable!(),
        })
        .collect()
}

#[test]
fn the_clipboard_is_utf8_with_the_extension_and_latin1_without() {
    let mut out = Vec::new();
    let mut clipboard = Clipboard::default();
    clipboard.offer("zażółć é\r\n", &mut out);
    assert_eq!(sent(&out), [(false, b"za?\xf3?? \xe9\n".to_vec())]);
    assert_eq!(
        clipboard.receive(false, b"\xe9", &mut out),
        Some("é".into())
    );
    // Caps, then the server asks for what was announced.
    out.clear();
    clipboard.receive(true, &0x1f00_0001_u32.to_be_bytes(), &mut out);
    clipboard.offer("zażółć é", &mut out);
    clipboard.receive(true, &0x0200_0001_u32.to_be_bytes(), &mut out);
    let messages = sent(&out);
    assert_eq!(messages.len(), 3);
    assert_eq!(
        clipboard.receive(true, &messages[2].1, &mut Vec::new()),
        Some("zażółć é".into())
    );
    // Forgotten (a lock): a request gets nothing.
    clipboard.offer("", &mut out);
    out.clear();
    clipboard.receive(true, &0x0200_0001_u32.to_be_bytes(), &mut out);
    assert!(out.is_empty());
    // A size of 700 MB is not believed.
    let bomb = provide(700_000_000, &[0; 64]);
    assert_eq!(clipboard.receive(true, &bomb, &mut out), None);
}

/// Panics of the library's own tasks do not fail a test by themselves.
fn watch_panics() -> Arc<std::sync::atomic::AtomicUsize> {
    let seen: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
    let count = Arc::clone(&seen);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info.location().is_some_and(|l| l.file().contains("vnc")) {
            count.fetch_add(1, Ordering::Relaxed);
        }
        before(info);
    }));
    seen
}

#[tokio::test]
async fn zrle_cursor_and_clipboard_data_cut_or_changed_never_panics() {
    let panics = watch_panics();
    // A raw tile, a solid one, a packed palette, plain and palette runs.
    let tiles: [&[u8]; 5] = [
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
        &[1, 9, 9, 9],
        &[2, 1, 1, 1, 2, 2, 2, 0x50],
        &[128, 7, 7, 7, 3],
        &[130, 1, 1, 1, 2, 2, 2, 0x80, 2, 1],
    ];
    let sizes = [(2, 2), (2, 2), (4, 1), (4, 1), (4, 1)];
    let mut bytes = greeting(1, 128, 128);
    bytes.extend(update(6));
    // One stream for all rectangles, as TigerVNC sends it.
    let mut stream = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let mut from = 0;
    for (i, (tile, (w, h))) in tiles.iter().zip(sizes).enumerate() {
        std::io::Write::write_all(&mut stream, tile).unwrap();
        std::io::Write::flush(&mut stream).unwrap();
        let part = &stream.get_ref()[from..];
        bytes.extend(rect(i as u16 * 4, 0, w, h, 16));
        bytes.extend((part.len() as u32).to_be_bytes());
        bytes.extend(part);
        from = stream.get_ref().len();
    }
    bytes.extend(rect(1, 1, 8, 2, -239));
    bytes.extend([5; 8 * 2 * 4]);
    bytes.extend([0xff, 0x81]);
    bytes.extend(cut(true, &0x1f00_0001_u32.to_be_bytes()));
    bytes.extend(cut(true, &provide(3, b"ok\0")));
    bytes.extend(cut(false, b"plain"));
    let whole = open(bytes.clone(), None).await.ok().expect("connects");
    let (frames, reason) = rest(whole).await;
    assert!(
        frames.iter().any(|f| f[0] == rdp::POINTER),
        "all decoded: {reason:?}"
    );
    for at in 0..bytes.len() {
        let mut cut_short = bytes.clone();
        cut_short.truncate(at);
        let mut changed = bytes.clone();
        changed[at] ^= 0xff;
        let mut one_bit = bytes.clone();
        one_bit[at] ^= 1;
        for data in [cut_short, changed, one_bit] {
            if let Ok(c) = open(data, None).await {
                rest(c).await;
            }
        }
    }
    assert_eq!(panics.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_server_with_only_apples_login_is_asked_for() {
    let apple = b"RFB 003.008\n\x01\x1e".to_vec();
    assert!(matches!(
        open(apple.clone(), None).await,
        Err(Error::NeedUser)
    ));
    let with_user = connect(server(apple, false), Some("ola"), None, ()).await;
    assert!(matches!(with_user, Err(Error::Auth { tried: false })));
}

#[test]
fn a_macs_shift_stays_held_with_command_in_both_orders() {
    for order in [["MetaLeft", "ShiftLeft"], ["ShiftLeft", "MetaLeft"]] {
        let mut keys = Keys {
            mac: true,
            ..Keys::default()
        };
        let mut out = Vec::new();
        let down = |code: &str, key: &str| Input::Key {
            code: code.into(),
            key: key.into(),
            down: true,
        };
        for code in order {
            let key = if code == "ShiftLeft" { "Shift" } else { "Meta" };
            keys.apply(down(code, key), (1, 1), &mut out);
        }
        keys.apply(down("KeyS", "s"), (1, 1), &mut out);
        let sent: Vec<_> = out
            .into_iter()
            .map(|e| match e {
                X11Event::KeyEvent(k) => (k.keycode, k.down),
                _ => unreachable!(),
            })
            .collect();
        // Shift is never let go before the letter.
        assert_eq!(sent[2..], [(0x73, true), (0x73, false)]);
        assert!(sent[..2].iter().all(|&(_, down)| down));
    }
}

#[test]
fn a_macs_keys_are_as_no_vnc_maps_them() {
    let mut keys = Keys {
        mac: true,
        ..Keys::default()
    };
    let mut sent = |code: &str, key: &str, down| {
        let mut out = Vec::new();
        let input = Input::Key {
            code: code.into(),
            key: key.into(),
            down,
        };
        keys.apply(input, (1, 1), &mut out);
        out.into_iter()
            .map(|e| match e {
                X11Event::KeyEvent(k) => (k.keycode, k.down),
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
    };
    // Option, and its repeat.
    assert_eq!(sent("AltLeft", "Alt", true), [(0xff7e, true)]);
    assert_eq!(sent("AltLeft", "Alt", true), [(0xff7e, true)]);
    // Command is Alt; a key with it is pressed and released at once.
    assert_eq!(sent("MetaLeft", "Meta", true), [(0xffe9, true)]);
    assert_eq!(sent("KeyC", "c", true), [(0x63, true), (0x63, false)]);
    assert_eq!(sent("MetaLeft", "Meta", false), [(0xffe9, false)]);
    assert_eq!(sent("KeyC", "c", false), []);
    for down in [true, false] {
        let caps = sent("CapsLock", "CapsLock", down);
        assert_eq!(caps, [(0xffe5, true), (0xffe5, false)]);
    }
}

#[tokio::test]
async fn a_hidden_tab_gets_no_old_clipboard_later() {
    let (client, mut server) = duplex(64 * 1024);
    server.write_all(&greeting(1, 4, 4)).await.unwrap();
    let mut c = connect(client, None, None, ())
        .await
        .ok()
        .expect("connects");
    c.commands.send(Cmd::Visible(false)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.write_all(&cut(false, b"old")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    c.commands.send(Cmd::Visible(true)).await.unwrap();
    while let Ok(Some(message)) =
        tokio::time::timeout(Duration::from_millis(200), c.output.recv()).await
    {
        assert!(!matches!(message, Msg::Clipboard(_)));
    }
}

/// Against a real server: `MUGS_TEST_VNC=127.0.0.1:5900` (`MUGS_TEST_VNC_PASSWORD`), through
/// `MUGS_TEST_VNC_JUMP=user@host:port` (`MUGS_TEST_VNC_JUMP_PASSWORD` or `_KEY`) if set. Types and
/// clicks, offers a clipboard, then prints what comes back for `MUGS_TEST_VNC_SECONDS`.
/// Server: crates/app/tests-data/vnc/Containerfile.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a VNC server"]
async fn a_real_server() {
    let var = |name: &str| std::env::var(name).ok();
    let server = var("MUGS_TEST_VNC").expect("MUGS_TEST_VNC=host:port");
    let (address, port) = server.rsplit_once(':').expect("host:port");
    let port: u16 = port.parse().expect("port");
    let password = var("MUGS_TEST_VNC_PASSWORD").map(Zeroizing::new);
    let result = if let Some(jump) = var("MUGS_TEST_VNC_JUMP") {
        let (user, at) = jump.split_once('@').expect("user@host:port");
        let (host, port_) = at.rsplit_once(':').expect("host:port");
        let dir = tempfile::tempdir().unwrap();
        let bastion = |trust| ssh::Hop {
            target: ssh::Target {
                host: host.into(),
                port: port_.parse().unwrap(),
                user: user.into(),
            },
            password: var("MUGS_TEST_VNC_JUMP_PASSWORD").map(Zeroizing::new),
            key: var("MUGS_TEST_VNC_JUMP_KEY").map(|path| ssh::KeyFile {
                path: path.into(),
                passphrase: None,
            }),
            default_key: None,
            legacy: false,
            trust,
            id: None,
            user_known_hosts: None,
            cert: ssh::Cert::Off,
            kerberos: None,
        };
        let opts = ssh::Options {
            known_hosts: dir.path().join("known_hosts"),
            use_agent: false,
            cols: 80,
            rows: 24,
            term: "xterm".into(),
            keepalive: None,
            timeout: Duration::from_secs(10),
            compression: false,
            forwards: Vec::new(),
            ask: None,
        };
        let first = ssh::tunnel(&[bastion(None)], address, port, &opts).await;
        let fingerprint = match first.err().expect("an unknown key").error {
            ssh::Error::UnknownHostKey { fingerprint, .. } => fingerprint,
            e => panic!("{e}"),
        };
        let (stream, keep) = ssh::tunnel(&[bastion(Some(fingerprint))], address, port, &opts)
            .await
            .map_err(|e| e.error.to_string())
            .expect("tunnel");
        connect(stream, None, password, keep).await
    } else {
        let stream = tcp::connect(address, port).await.expect("reachable");
        connect(stream, None, password, ()).await
    };
    let mut c = match result {
        Ok(c) => c,
        Err(Error::Auth { tried }) => return println!("refused: password tried: {tried}"),
        Err(Error::NeedUser) => return println!("needs a user name"),
        Err(Error::Failed(m)) => panic!("{m}"),
    };
    println!("connected {:?}, password used: {}", c.size, c.password_used);
    let seconds = var("MUGS_TEST_VNC_SECONDS").and_then(|s| s.parse().ok());
    let commands = c.commands.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let key = |code: &str, key: &str, down| Input::Key {
            code: code.into(),
            key: key.into(),
            down,
        };
        let mut input = vec![
            Input::MouseMove { x: 123, y: 45 },
            Input::MouseButton {
                button: 2,
                down: true,
            },
            Input::MouseButton {
                button: 2,
                down: false,
            },
            Input::Wheel {
                units: 240,
                horizontal: false,
            },
        ];
        for (code, typed) in [
            ("KeyA", "a"),
            ("KeyS", "ś"),
            ("KeyZ", "Ż"),
            ("Enter", "Enter"),
        ] {
            input.extend([key(code, typed, true), key(code, typed, false)]);
        }
        let _ = commands.send(Cmd::Input(input)).await;
        let _ = commands.send(Cmd::Clipboard("Mugs: zażółć".into())).await;
    });
    let until = Instant::now() + Duration::from_secs(seconds.unwrap_or(8));
    let (mut frames, mut bytes) = (0, 0);
    while let Ok(Some(message)) = tokio::time::timeout_at(until, c.output.recv()).await {
        match message {
            Msg::Frame(f) if f[0] == rdp::FRAME => (frames, bytes) = (frames + 1, bytes + f.len()),
            Msg::Frame(f) => {
                let word = |at: usize| u16::from_le_bytes([f[at], f[at + 1]]);
                println!("message kind {} {}x{}", f[0], word(8), word(10));
            }
            Msg::Clipboard(text) => println!("clipboard from the server: {text:?}"),
            Msg::Ended(reason) => println!("ended: {reason:?}"),
        }
    }
    println!("{frames} frames, {bytes} bytes");
}

#[test]
fn a_tick_keeps_the_pace_and_gathers_a_picture() {
    let now = tokio::time::Instant::now() + super::IDLE;
    // Just ticked: the next one a full step later; long ago: only a moment.
    assert_eq!(super::due_after(now, now), now + super::BUSY);
    assert_eq!(
        super::due_after(now - super::IDLE, now),
        now + super::GATHER
    );
}

/// One ZRLE rectangle: `plain` as the next part of the session's zlib stream.
fn zrle(stream: &mut flate2::Compress, w: u16, h: u16, plain: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(plain.len() * 2 + 1024);
    let flush = flate2::FlushCompress::Sync;
    stream.compress_vec(plain, &mut data, flush).unwrap();
    let mut out = [update(1), rect(0, 0, w, h, 16)].concat();
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    out
}

fn zlib() -> flate2::Compress {
    flate2::Compress::new(flate2::Compression::best(), true)
}

/// The top left pixel of the last picture the page got.
fn corner(frames: &[Vec<u8>]) -> Option<[u8; 4]> {
    let header = rdp::frame(rdp::FRAME, 0, 0, 0, 0, &[]).len();
    let picture = frames.iter().rev().find(|f| f[0] == rdp::FRAME)?;
    picture.get(header..header + 4)?.try_into().ok()
}

#[tokio::test]
async fn zrle_tiles_of_every_kind_are_drawn() {
    // 3x2 pixels, red and blue.
    let (r, b) = ([255, 0, 0], [0, 0, 255]);
    let tiles: [(Vec<u8>, [u8; 3]); 6] = [
        ([&[0][..], &r.repeat(6)].concat(), r),
        ([&[1][..], &b].concat(), b),
        ([&[2][..], &r, &b, &[0b1000_0000, 0]].concat(), b),
        ([&[3][..], &r, &b, &r, &[0b0100_0000, 0]].concat(), b),
        ([&[128][..], &b, &[5]].concat(), b),
        ([&[130][..], &r, &b, &[0x81, 5]].concat(), b),
    ];
    let mut stream = zlib();
    for (tile, color) in tiles {
        // The stream goes on from one session's rectangle to the next.
        let mut bytes = greeting(1, 3, 2);
        stream.reset();
        bytes.extend(zrle(&mut stream, 3, 2, &tile));
        bytes.extend(zrle(&mut stream, 3, 2, &tile));
        let (frames, reason) = rest(open(bytes, None).await.ok().expect("connects")).await;
        assert_eq!(reason, None, "{tile:?}");
        let expected = [color[0], color[1], color[2], 255];
        assert_eq!(corner(&frames), Some(expected), "{tile:?}");
    }
}

#[tokio::test]
async fn a_zrle_bomb_and_wrong_tiles_end_the_session() {
    let mut bomb = vec![1, 1, 2, 3];
    bomb.resize(8 << 20, 0);
    let wrong: [&[u8]; 6] = [
        &bomb,
        // Unknown kinds, an index past the palette, a run past the tile, too little.
        &[17],
        &[129],
        &[3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 0b1100_0000, 0],
        &[128, 1, 1, 1, 255, 255],
        &[0, 1, 2],
    ];
    for plain in wrong {
        let bytes = [greeting(1, 3, 2), zrle(&mut zlib(), 3, 2, plain)].concat();
        let (_, reason) = rest(open(bytes, None).await.ok().expect("connects")).await;
        assert!(reason.is_some(), "{} bytes", plain.len());
    }
    // Cut inside the compressed data.
    let whole = [greeting(1, 3, 2), zrle(&mut zlib(), 3, 2, &[1, 1, 2, 3])].concat();
    let c = open(whole[..whole.len() - 3].to_vec(), None).await;
    let (frames, _) = rest(c.ok().expect("connects")).await;
    assert!(frames.iter().all(|f| f[0] != rdp::FRAME));
}

#[tokio::test]
async fn a_huge_clipboard_of_the_server_is_skipped() {
    let mut bytes = greeting(1, 1, 1);
    bytes.extend(cut(false, &vec![b'a'; 1024 * 1024 + 1]));
    bytes.extend([update(1), rect(0, 0, 1, 1, 0), vec![9, 8, 7, 0]].concat());
    bytes.push(200);
    let mut c = open(bytes, None).await.ok().expect("connects");
    let mut frames = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), c.output.recv()).await {
            Ok(Some(Msg::Frame(f))) => frames.push(f),
            Ok(Some(Msg::Clipboard(_))) => panic!("kept"),
            Ok(Some(Msg::Ended(_)) | None) => break,
            Err(_) => panic!("no end"),
        }
    }
    assert_eq!(corner(&frames), Some([9, 8, 7, 255]));
}

#[tokio::test]
async fn a_mac_is_answered_with_3_8() {
    for (types, password) in [(30_u8, None), (2, Some("secret"))] {
        let (client, mut server) = duplex(1024);
        let said = tokio::spawn(async move {
            server.write_all(b"RFB 003.889\n").await.unwrap();
            let mut version = [0; 12];
            server.read_exact(&mut version).await.unwrap();
            server.write_all(&[1, types]).await.unwrap();
            if types == 2 {
                server.read_u8().await.unwrap();
                server.write_all(&[7; 16]).await.unwrap();
                server.read_exact(&mut [0; 16]).await.unwrap();
                // Refused, and hung up without a reason.
                server.write_u32(1).await.unwrap();
            }
            version
        });
        let password = password.map(|p| Zeroizing::new(p.to_string()));
        let answer = connect(client, None, password, ()).await;
        match types {
            30 => assert!(matches!(answer, Err(Error::NeedUser))),
            _ => assert!(matches!(answer, Err(Error::Auth { tried: true }))),
        }
        assert_eq!(&said.await.unwrap(), b"RFB 003.008\n");
    }
}

/// Writes fail once `broken` is set; reading goes on.
struct Broken(DuplexStream, Arc<AtomicBool>);

impl tokio::io::AsyncRead for Broken {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Broken {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.1.load(Ordering::Acquire) {
            return std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
        }
        std::pin::Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn a_failed_send_loses_neither_the_last_picture_nor_the_reason() {
    let (client, mut server) = duplex(64 * 1024);
    let broken = Arc::new(AtomicBool::new(false));
    server.write_all(&greeting(1, 1, 1)).await.unwrap();
    let stream = Broken(client, Arc::clone(&broken));
    let c = connect(stream, None, None, ())
        .await
        .ok()
        .expect("connects");
    tokio::time::sleep(Duration::from_millis(100)).await;
    broken.store(true, Ordering::Release);
    // The first send fails in the library, the next ones find its queue closed.
    for x in 0..3 {
        let moved = Cmd::Input(vec![Input::MouseMove { x, y: 0 }]);
        c.commands.send(moved).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let last = [update(1), rect(0, 0, 1, 1, 0), vec![9, 8, 7, 0], vec![200]].concat();
    server.write_all(&last).await.unwrap();
    let (frames, reason) = rest(c).await;
    assert_eq!(corner(&frames), Some([9, 8, 7, 255]));
    assert!(reason.is_some());
}

#[tokio::test]
async fn a_too_long_mac_password_is_refused_not_cut() {
    // Type 30, then generator 5, one byte long: modulus 23, the server's key 4.
    let apple = [&b"RFB 003.889\n\x01\x1e"[..], &[0, 5, 0, 1, 23, 4]].concat();
    for (length, refused) in [(63, false), (64, true)] {
        let password = Some(Zeroizing::new("p".repeat(length)));
        let answer = connect(server(apple.clone(), false), Some("ola"), password, ()).await;
        let said = matches!(answer, Err(Error::Failed(why)) if why.contains("63"));
        assert_eq!(said, refused, "{length}");
    }
}

/// What the page shows after `frames`: each one drawn where it says.
fn canvas(frames: &[Vec<u8>], width: usize, height: usize) -> Vec<u8> {
    let header = rdp::frame(rdp::FRAME, 0, 0, 0, 0, &[]).len();
    let mut out = vec![0; width * height * 4];
    for f in frames.iter().filter(|f| f[0] == rdp::FRAME) {
        let word = |at: usize| usize::from(u16::from_le_bytes([f[at], f[at + 1]]));
        let (x, y, w) = (word(4), word(6), word(8));
        for (i, row) in f[header..].chunks_exact(w * 4).enumerate() {
            let at = ((y + i) * width + x) * 4;
            out[at..at + w * 4].copy_from_slice(row);
        }
    }
    out
}

/// Many tiles, more data than one read and than the unpacked buffer, in one zlib stream.
#[tokio::test]
async fn zrle_rectangles_of_many_tiles_are_drawn_whole() {
    // Raw tiles of noise, so that it stays long when packed.
    let (width, height) = (640_usize, 256_usize);
    let mut seed = 1_u32;
    let mut expected = vec![0; width * height * 4];
    let mut plain = Vec::new();
    for top in (0..height).step_by(64) {
        for left in (0..width).step_by(64) {
            plain.push(0);
            for y in top..top + 64 {
                for x in left..left + 64 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let [r, g, b, _] = seed.to_be_bytes();
                    plain.extend([r, g, b]);
                    expected[(y * width + x) * 4..][..4].copy_from_slice(&[r, g, b, 255]);
                }
            }
        }
    }
    let mut stream = zlib();
    let mut bytes = greeting(1, 640, 256);
    bytes.extend(zrle(&mut stream, 640, 256, &plain));
    assert!(bytes.len() > 256 * 1024);
    // Then 65x66 of one color over its corner: four tiles, the last of them 1x2.
    bytes.extend(zrle(&mut stream, 65, 66, &[1, 9, 8, 7].repeat(4)));
    for y in 0..66 {
        for x in 0..65 {
            expected[(y * width + x) * 4..][..4].copy_from_slice(&[9, 8, 7, 255]);
        }
    }
    let (frames, reason) = rest(open(bytes, None).await.ok().expect("connects")).await;
    assert_eq!(reason, None);
    assert!(canvas(&frames, width, height) == expected);
}

#[tokio::test]
async fn a_server_that_takes_nothing_and_says_nothing_is_let_go() {
    let (client, mut server) = duplex(64 * 1024);
    let broken = Arc::new(AtomicBool::new(false));
    server.write_all(&greeting(1, 1, 1)).await.unwrap();
    let stream = Broken(client, Arc::clone(&broken));
    let c = connect(stream, None, None, ())
        .await
        .ok()
        .expect("connects");
    tokio::time::sleep(Duration::from_millis(100)).await;
    broken.store(true, Ordering::Release);
    for x in 0..2 {
        let moved = Cmd::Input(vec![Input::MouseMove { x, y: 0 }]);
        c.commands.send(moved).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    rest(c).await;
    drop(server);
}
