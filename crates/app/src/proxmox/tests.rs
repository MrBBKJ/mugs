use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};

use model::{Document, Node};
use rustls::pki_types::PrivateKeyDer;
use rustls::pki_types::pem::PemObject as _;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ServerConfig, ServerConnection};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::{Message, WebSocket};

use super::*;

const TOKEN: &str = "root@pam!mugs=sekret-pve";

/// A self-signed certificate of the tests, its key and a key that is not its own.
const CERT: &[u8] = include_bytes!("test-cert.pem");
const KEY: &[u8] = include_bytes!("test-key.pem");
const OTHER_KEY: &[u8] = include_bytes!("test-other-key.pem");

/// Serves whatever key it was given with the certificate, matching or not.
#[derive(Debug)]
struct Always(Arc<CertifiedKey>);

impl ResolvesServerCert for Always {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

#[derive(Default)]
struct Fake {
    connections: AtomicUsize,
    /// Every request that got through TLS, headers and all.
    requests: Mutex<Vec<String>>,
}

impl Fake {
    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn posts(&self) -> Vec<String> {
        let first = |r: &String| r.lines().next().unwrap_or_default().to_string();
        let all = self.requests();
        all.iter()
            .map(first)
            .filter(|l| l.starts_with("POST"))
            .collect()
    }
}

type Tls = StreamOwned<ServerConnection, std::net::TcpStream>;

fn start(key: &[u8], answer: impl Fn(&str, usize) -> Vec<u8> + Send + 'static) -> (u16, Arc<Fake>) {
    start_with(key, answer, |_| {})
}

/// `socket`: the server's side of a WebSocket, after its handshake.
fn start_with(
    key: &[u8],
    answer: impl Fn(&str, usize) -> Vec<u8> + Send + 'static,
    socket: impl Fn(WebSocket<Tls>) + Send + 'static,
) -> (u16, Arc<Fake>) {
    #[expect(deprecated, reason = "as in the client")]
    let provider = Arc::new(crypto::ring::default_provider());
    let cert = CertificateDer::from_pem_slice(CERT).unwrap();
    let key = PrivateKeyDer::from_pem_slice(key).unwrap();
    let key = provider.key_provider.load_private_key(key).unwrap();
    let config = Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Always(Arc::new(CertifiedKey::new(
                vec![cert],
                key,
            ))))),
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let fake = Arc::new(Fake::default());
    let seen = Arc::clone(&fake);
    std::thread::spawn(move || {
        for tcp in listener.incoming() {
            let Ok(tcp) = tcp else { break };
            seen.connections.fetch_add(1, Ordering::SeqCst);
            tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let conn = ServerConnection::new(Arc::clone(&config)).unwrap();
            let mut tls = StreamOwned::new(conn, tcp);
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") && tls.read(&mut byte).is_ok_and(|n| n == 1) {
                request.push(byte[0]);
            }
            if request.is_empty() {
                continue;
            }
            let request = String::from_utf8(request).unwrap();
            let n = {
                let mut all = seen.requests.lock().unwrap();
                all.push(request.clone());
                all.len()
            };
            let key = request.lines().find_map(|l| {
                let (name, value) = l.split_once(':')?;
                name.eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| value.trim().to_string())
            });
            if let Some(key) = key {
                let accept = derive_accept_key(key.as_bytes());
                let _ = write!(
                    tls,
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                     Connection: upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                );
                let _ = tls.flush();
                socket(WebSocket::from_raw_socket(tls, Role::Server, None));
                continue;
            }
            let _ = tls.write_all(&answer(&request, n));
            tls.conn.send_close_notify();
            let _ = tls.flush();
        }
    });
    (port, fake)
}

fn http(status: &str, extra: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn list(name: &str) -> Vec<u8> {
    let body = serde_json::json!({ "data": [
        { "type": "qemu", "vmid": 101, "name": name, "node": "pve1", "status": "running" },
        { "type": "lxc", "vmid": 100, "name": "ct", "node": "pve1", "status": "stopped" },
        { "type": "qemu", "vmid": 102, "name": "path", "node": "a/../b" },
        { "type": "qemu", "vmid": 103, "name": "tpl", "node": "pve1", "template": 1 },
        { "type": "storage", "node": "pve1" },
    ]});
    http("200 OK", "", &body.to_string())
}

fn answer(request: &str, _: usize) -> Vec<u8> {
    if request.starts_with("POST") {
        http("200 OK", "", r#"{"data":"UPID"}"#)
    } else {
        list("web")
    }
}

struct Here {
    _dir: tempfile::TempDir,
    approved: Approved,
    certs: KnownCerts,
}

fn here() -> Here {
    let dir = tempfile::tempdir().unwrap();
    Here {
        approved: Approved::new(dir.path().join("approvals")),
        certs: KnownCerts(dir.path().join("proxmox_known_hosts")),
        _dir: dir,
    }
}

fn entry(port: u16) -> Target {
    Target {
        id: Uuid::from_u128(7),
        name: "pve".into(),
        url: format!("https://127.0.0.1:{port}"),
        token: Some(Secret::new(TOKEN.into())),
        file: "file".into(),
    }
}

fn run(here: &Here, port: u16, answers: &Answers) -> Res<Vec<Vm>> {
    connect(
        &here.approved,
        &here.certs,
        &entry(port),
        answers,
        Duration::from_secs(3),
    )?
    .vms()
}

fn shown(e: &ProxmoxError) -> String {
    let json = serde_json::to_string(e).unwrap();
    assert!(!json.contains("sekret-pve"), "{json}");
    json
}

/// Both questions answered, as the user would.
fn trusted(here: &Here, port: u16) -> Answers {
    let mut answers = Answers::default();
    let Err(ProxmoxError::Approve { digest, .. }) = run(here, port, &answers) else {
        panic!("the address is asked about first");
    };
    answers.approve = Some(digest);
    let Err(ProxmoxError::UnknownCert { fingerprint, .. }) = run(here, port, &answers) else {
        panic!("then the certificate");
    };
    answers.trust = Some(fingerprint);
    answers
}

#[test]
fn a_dripping_handshake_ends_at_the_timeout() {
    use std::io::Write as _;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        // A handshake record of 16 KiB, one byte at a time.
        let _ = s.write_all(&[22, 3, 3, 0x40, 0]);
        while s.write_all(&[0]).is_ok() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
    let timeout = std::time::Duration::from_millis(500);
    let server = Server::new("127.0.0.1", port, None, timeout).unwrap();
    let started = std::time::Instant::now();
    assert!(server.send(false, "/version", None).is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn address_then_certificate_then_token() {
    let (port, fake) = start(KEY, answer);
    let here = here();
    let e = run(&here, port, &Answers::default()).unwrap_err();
    assert!(shown(&e).contains("\"approve\""));
    let wrong = Answers {
        approve: Some("0".into()),
        trust: None,
    };
    assert!(matches!(
        run(&here, port, &wrong),
        Err(ProxmoxError::Approve { .. })
    ));
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);

    let answers = trusted(&here, port);
    assert!(fake.requests().is_empty(), "no HTTP before the certificate");
    let vms = run(&here, port, &answers).unwrap();
    let seen: Vec<_> = vms.iter().map(|v| (v.vm, v.kind, v.status)).collect();
    assert_eq!(seen, [(100, "lxc", "stopped"), (101, "qemu", "running")]);
    assert!(fake.requests()[0].contains(&format!("PVEAPIToken={TOKEN}")));
    assert!(here.certs.lookup("127.0.0.1", port).unwrap().is_some());
    // Both answers are remembered.
    run(&here, port, &Answers::default()).unwrap();
}

#[test]
fn another_certificate_gets_nothing() {
    let (port, fake) = start(KEY, answer);
    let here = here();
    let answers = trusted(&here, port);
    std::fs::write(
        &here.certs.0,
        format!("127.0.0.1:{port} SHA256:{}\n", "A".repeat(43)),
    )
    .unwrap();
    // Also with the new one in `trust`: a pin is only removed in Settings.
    let e = run(&here, port, &answers).unwrap_err();
    assert!(shown(&e).contains("\"changedCert\""));
    assert!(fake.requests().is_empty());
}

#[test]
fn the_certificate_without_its_key_gets_nothing() {
    let (port, fake) = start(OTHER_KEY, answer);
    let here = here();
    let answers = trusted(&here, port);
    let e = run(&here, port, &answers).unwrap_err();
    assert!(shown(&e).contains("\"failed\""));
    assert!(fake.requests().is_empty());
}

#[test]
fn redirects_large_stalled_and_refused_answers_fail() {
    let (other, elsewhere) = start(KEY, answer);
    type Answer = Box<dyn Fn() -> Vec<u8> + Send>;
    let cases: [Answer; 4] = [
        Box::new(move || {
            let to = format!("Location: https://127.0.0.1:{other}/\r\n");
            http("302 Found", &to, "")
        }),
        // A good list but for its length.
        Box::new(|| {
            let padded = format!(r#"{{"data":[]}}{}"#, " ".repeat(MAX_BODY as usize));
            http("200 OK", "", &padded)
        }),
        Box::new(|| {
            std::thread::sleep(Duration::from_secs(4));
            list("web")
        }),
        Box::new(|| http("401 token sekret-pve", "", "sekret-pve")),
    ];
    for answer in cases {
        let (port, _) = start(KEY, move |_, _| answer());
        let here = here();
        let answers = trusted(&here, port);
        shown(&run(&here, port, &answers).unwrap_err());
    }
    assert_eq!(elsewhere.connections.load(Ordering::SeqCst), 0);
}

#[test]
fn power_needs_a_yes_to_the_machine_the_server_names() {
    let (port, fake) = start(KEY, answer);
    let here = here();
    let answers = trusted(&here, port);
    let turn = |yes: bool| {
        power(
            &here.approved,
            &here.certs,
            || Ok(entry(port)),
            101,
            Action::Shutdown,
            &answers,
            |vm| {
                assert_eq!((vm.name.as_str(), vm.vm), ("web", 101));
                yes
            },
        )
    };
    assert!(!turn(false).unwrap());
    assert!(fake.posts().is_empty());
    assert!(turn(true).unwrap());
    assert_eq!(
        fake.posts(),
        ["POST /api2/json/nodes/pve1/qemu/101/status/shutdown HTTP/1.1"]
    );
    let post = fake.requests().pop().unwrap().to_ascii_lowercase();
    assert!(post.contains("content-length: 0\r\n") && !post.contains("transfer-encoding"));
}

#[test]
fn a_machine_renamed_during_the_question_is_left_alone() {
    let (port, fake) = start(KEY, |_, n| list(if n == 1 { "web" } else { "other" }));
    let here = here();
    let answers = trusted(&here, port);
    let done = power(
        &here.approved,
        &here.certs,
        || Ok(entry(port)),
        101,
        Action::Stop,
        &answers,
        |_| true,
    );
    shown(&done.unwrap_err());
    assert!(fake.posts().is_empty());
}

#[test]
fn an_address_changed_during_the_question_is_left_alone() {
    let (port, fake) = start(KEY, answer);
    let (other, elsewhere) = start(KEY, answer);
    let here = here();
    let answers = trusted(&here, port);
    let asked = std::cell::Cell::new(false);
    let done = power(
        &here.approved,
        &here.certs,
        || Ok(entry(if asked.get() { other } else { port })),
        101,
        Action::Stop,
        &answers,
        |_| {
            asked.set(true);
            true
        },
    );
    shown(&done.unwrap_err());
    assert!(fake.posts().is_empty());
    assert_eq!(elsewhere.connections.load(Ordering::SeqCst), 0);
}

#[test]
fn addresses_and_tokens() {
    let ok = |u: &str| parse_url(u).map(|(h, p)| address(&h, p));
    assert_eq!(ok("https://pve:8006/").as_deref(), Some("pve:8006"));
    assert_eq!(ok("https://pve").as_deref(), Some("pve:443"));
    assert_eq!(
        ok("https://[fe80::1]:8006").as_deref(),
        Some("[fe80::1]:8006")
    );
    for bad in [
        "http://pve",
        "https://",
        "https://pve/api",
        "https://a@pve",
        "https://pve:0",
        "https://pve:+1",
        "https://pve:80:80",
        "https://pve?x",
        "https://[pve]",
        "https://p ve",
    ] {
        assert_eq!(parse_url(bad), None, "{bad}");
    }
    assert!(token_shape(TOKEN));
    for bad in [
        "root=1",
        "root@pam=1",
        "root@pam!m=",
        "root@pam!m=a\r\nX: 1",
    ] {
        assert!(!token_shape(bad), "{bad:?}");
    }
}

#[test]
fn the_approval_holds_for_the_address_set_here_only() {
    let here = here();
    let mut doc = Document::new();
    let mut host = Node::host("pve", "10.0.0.1");
    host.settings.proxmox_url = Some("https://pve:8006".into());
    let id = host.id;
    doc.add(None, host).unwrap();
    let need = |url: &str| approvals::proxmox_need(id, url, "file");
    let has = |url: &str| here.approved.has(&need(url)).unwrap();

    // Read from a file, imported or synced: nothing is approved.
    here.approved.sweep(&doc, "file", false).unwrap();
    assert!(!has("https://pve:8006"));

    // Set on this computer.
    here.approved
        .record(&Document::new(), &doc, "file", false, true)
        .unwrap();
    assert!(has("https://pve:8006"));
    // An SSH connect to the same host does not judge it.
    let mut conn = crate::store::connection_in(&doc, id, "file").unwrap();
    conn.rdp_folders = Vec::new();
    let needs = approvals::host_needs(&conn, false);
    here.approved.prune(&conn, &needs).unwrap();
    here.approved.sweep(&doc, "file", false).unwrap();
    assert!(has("https://pve:8006"));

    // Another device changes the address.
    doc.node_mut(id).unwrap().settings.proxmox_url = Some("https://evil:8006".into());
    here.approved.sweep(&doc, "file", false).unwrap();
    assert!(!has("https://evil:8006") && !has("https://pve:8006"));
}

#[test]
fn a_save_checks_the_values_and_approves_the_address() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().to_path_buf());
    crate::store::create_for_test(&store, "Master haslo 1!");
    let approved = Approved::new(dir.path().join("approvals"));
    let host = Node::host("pve", "10.0.0.1");
    let id = host.id;
    store.change(|d| d.add(None, host)).unwrap();
    let set = |url: &str, token: &str, link: (Option<Uuid>, Option<u32>)| {
        let token = PasswordChange::Set(Secret::new(token.into()));
        let version = store.version();
        save(
            &store,
            &approved,
            id,
            version,
            Some(url.into()),
            token,
            link,
        )
    };
    assert!(set("http://pve", TOKEN, (None, None)).is_err());
    assert!(set("https://pve:8006", "x", (None, None)).is_err());
    assert!(set("https://pve:8006", TOKEN, (Some(id), None)).is_err());
    assert!(set("https://pve:8006", TOKEN, (None, Some(99))).is_err());
    set(" https://pve:8006/ ", TOKEN, (None, Some(100))).unwrap();
    let entry = target(&store, id).unwrap();
    assert_eq!(entry.url, "https://pve:8006");
    let need = approvals::proxmox_need(id, &entry.url, &entry.file);
    assert!(approved.has(&need).unwrap());
}

/// A fake with a running machine of each kind; `interfaces` answers for their addresses.
fn machines(interfaces: impl Fn() -> Vec<u8> + Send + 'static) -> (u16, Arc<Fake>) {
    start(KEY, move |request, _| {
        if request.contains("/cluster/resources") {
            let body = serde_json::json!({ "data": [
                { "type": "qemu", "vmid": 101, "node": "pve1", "status": "running" },
                { "type": "lxc", "vmid": 100, "node": "pve2", "status": "running" },
                { "type": "qemu", "vmid": 104, "node": "pve1", "status": "stopped" },
            ]});
            http("200 OK", "", &body.to_string())
        } else {
            interfaces()
        }
    })
}

fn addresses(here: &Here, port: u16, vm: u32, answers: &Answers) -> Res<Addresses> {
    let wait = Duration::from_secs(3);
    connect(&here.approved, &here.certs, &entry(port), answers, wait)?.addresses(vm)
}

/// The path of the last request.
fn asked(fake: &Fake) -> String {
    let last = fake.requests().pop().unwrap();
    last.split(' ').nth(1).unwrap().to_string()
}

#[test]
fn addresses_of_qemu_and_lxc() {
    let body = serde_json::json!({ "data": { "result": [
        { "name": "lo", "ip-addresses": [{ "ip-address": "127.0.0.1" }, { "ip-address": "::1" }] },
        { "name": "down" },
        { "name": "eth0", "ip-addresses": [
            { "ip-address": "2001:db8::5" }, { "ip-address": "fe80::1" },
            { "ip-address": "fe80::1%eth0" }, { "ip-address": "::ffff:127.0.0.1" },
            { "ip-address": "169.254.1.2" }, { "ip-address": "224.0.0.1" },
            { "ip-address": "ff02::1" }, { "ip-address": "0.0.0.0" },
            { "ip-address": "::" }, { "ip-address": "255.255.255.255" },
            { "ip-address": "evil.example" }, { "ip-address": 5 },
            { "ip-address": "10.0.0.5" }, { "ip-address": "::ffff:10.0.0.5" },
        ] },
    ] } })
    .to_string();
    let (port, fake) = machines(move || http("200 OK", "", &body));
    let here = here();
    assert!(matches!(
        addresses(&here, port, 101, &Answers::default()),
        Err(ProxmoxError::Approve { .. })
    ));
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
    let answers = trusted(&here, port);
    let got = addresses(&here, port, 101, &answers).unwrap();
    assert_eq!(got.addresses, ["10.0.0.5", "2001:db8::5"]);
    assert_eq!(got.reason, None);
    assert_eq!(
        asked(&fake),
        "/api2/json/nodes/pve1/qemu/101/agent/network-get-interfaces"
    );

    // LXC of PVE 8, with what PVE 9 adds.
    let body = serde_json::json!({ "data": [
        { "name": "lo", "inet": "127.0.0.1/8", "inet6": "::1/128" },
        { "name": "eth0", "inet": "192.168.1.2/24", "inet6": "fe80::2/64" },
        { "name": "eth1", "inet": "10.1.0.2/24", "ip-addresses": [
            { "ip-address": "10.1.0.2", "prefix": 24 }, { "ip-address": "10.1.0.3" },
        ] },
    ] })
    .to_string();
    let (port, fake) = machines(move || http("200 OK", "", &body));
    let answers = trusted(&here, port);
    let got = addresses(&here, port, 100, &answers).unwrap();
    assert_eq!(got.addresses, ["192.168.1.2", "10.1.0.2", "10.1.0.3"]);
    assert_eq!(asked(&fake), "/api2/json/nodes/pve2/lxc/100/interfaces");

    let many: Vec<_> = (1..=100)
        .map(|n| serde_json::json!({ "inet": format!("10.0.0.{n}/24") }))
        .collect();
    let many = serde_json::json!({ "data": many }).to_string();
    let got = parse_addresses(many.as_bytes(), false).unwrap();
    assert_eq!(got.addresses.len(), MAX_ADDRESSES);
    assert!(parse_addresses(b"<html>", false).is_err());
}

#[test]
fn no_addresses_has_a_reason_and_other_failures_are_errors() {
    let case = |status: &'static str, body: &'static str, vm: u32| {
        let (port, fake) = machines(move || http(status, "", body));
        let here = here();
        let answers = trusted(&here, port);
        let got = addresses(&here, port, vm, &answers);
        (got.map(|a| a.reason), fake.requests().len())
    };
    for vm in [100, 101] {
        let (got, _) = case("403 Forbidden", "", vm);
        assert_eq!(got.unwrap(), Some("noPermission"));
    }
    let (got, _) = case("500 QEMU guest agent is not running", "", 101);
    assert_eq!(got.unwrap(), Some("noAgent"));
    let (got, _) = case("200 OK", r#"{"data":{"result":{"error":{}}}}"#, 101);
    assert_eq!(got.unwrap(), Some("noAgent"));
    let (got, requests) = case("200 OK", "", 104);
    assert_eq!((got.unwrap(), requests), (Some("notRunning"), 1));
    for (status, vm) in [("500 Error", 100), ("401 No", 101), ("595 No route", 101)] {
        shown(&case(status, "", vm).0.unwrap_err());
    }
    let large: &'static str = format!(
        r#"{{"data":[]}}{}"#,
        " ".repeat(MAX_INTERFACES_BODY as usize)
    )
    .leak();
    shown(&case("200 OK", large, 100).0.unwrap_err());
}

// ---- console ----

use super::console::{Console, open};

const TICKET: &str = "PVEVNC:6578:a+b/c==";

/// The machines, their proxies and, behind the WebSocket, `socket`.
fn consoles(socket: impl Fn(WebSocket<Tls>) + Send + 'static) -> (u16, Arc<Fake>) {
    let answer = |request: &str, _: usize| {
        let body = if request.contains("/cluster/resources") {
            serde_json::json!({ "data": [
                { "type": "qemu", "vmid": 101, "node": "pve1", "status": "running" },
                { "type": "lxc", "vmid": 100, "node": "pve2", "status": "running" },
            ]})
        } else if request.contains("/vncproxy") {
            serde_json::json!({ "data": { "ticket": TICKET, "port": "5900", "password": "sekret12" } })
        } else {
            serde_json::json!({ "data": { "ticket": TICKET, "port": 5901, "user": "x" } })
        };
        http("200 OK", "", &body.to_string())
    };
    start_with(KEY, answer, socket)
}

fn api(here: &Here, port: u16) -> Api {
    let answers = trusted(here, port);
    let wait = Duration::from_secs(3);
    connect(&here.approved, &here.certs, &entry(port), &answers, wait).unwrap()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn said(socket: &mut WebSocket<Tls>) -> Option<Vec<u8>> {
    match socket.read() {
        Ok(Message::Binary(b)) => Some(b.into()),
        _ => None,
    }
}

fn say(socket: &mut WebSocket<Tls>, bytes: &[u8]) {
    socket.send(Message::binary(bytes.to_vec())).unwrap();
}

/// The request lines, with the token checked on each and the ticket nowhere unencoded.
fn lines(fake: &Fake) -> Vec<String> {
    let requests = fake.requests();
    for r in &requests {
        assert!(
            r.to_ascii_lowercase()
                .contains("authorization: pveapitoken="),
            "{r}"
        );
        assert!(!r.contains(TICKET));
    }
    requests
        .iter()
        .map(|r| r.lines().next().unwrap().replace(" HTTP/1.1", ""))
        .filter(|l| !l.contains("cluster"))
        .collect()
}

#[test]
fn a_container_console_is_a_terminal_that_a_lock_ends() {
    let (heard, frames) = std::sync::mpsc::channel();
    let (port, fake) = consoles(move |mut ws| {
        assert_eq!(
            said(&mut ws).unwrap(),
            format!("root@pam!mugs:{TICKET}\n").into_bytes()
        );
        say(&mut ws, b"OKlogin: ");
        while let Some(frame) = said(&mut ws) {
            heard.send(Some(frame)).unwrap();
        }
        heard.send(None).unwrap();
    });
    let here = here();
    let api = api(&here, port);
    let runtime = runtime();
    let console = runtime.block_on(open(api, 100, (132, 43))).unwrap();
    let Console::Terminal(input, mut output) = console else {
        panic!("a terminal");
    };
    let next = || frames.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(next().unwrap(), b"1:132:43:");
    runtime.block_on(async {
        assert_eq!(output.next().await.unwrap(), b"login: ");
        assert!(input.data("ż\n".into()).await);
        assert!(input.resize(80, 24).await);
        assert!(input.ping().await);
    });
    assert_eq!(next().unwrap(), "0:3:ż\n".as_bytes());
    assert_eq!(next().unwrap(), b"1:80:24:");
    assert_eq!(next().unwrap(), b"2");

    let sessions = Sessions::new(here._dir.path().join("known_hosts"));
    let store = Store::new(here._dir.path().to_path_buf());
    crate::store::create_for_test(&store, "Master haslo 1!");
    let defaults = store.terminal_defaults().unwrap();
    runtime.block_on(async {
        crate::sessions::start_console(
            &sessions,
            sessions.epoch(),
            Console::Terminal(input, output),
            defaults,
            tauri::ipc::Channel::new(|_| Ok(())),
            tauri::ipc::Channel::new(|_| Ok(())),
        )
        .await
        .unwrap();
    });
    sessions.locked();
    assert_eq!(next(), None, "the lock closes the connection");
    assert_eq!(
        lines(&fake),
        [
            "POST /api2/json/nodes/pve2/lxc/100/termproxy".to_string(),
            format!(
                "GET /api2/json/nodes/pve2/lxc/100/vncwebsocket?port=5901&vncticket={}",
                "PVEVNC%3A6578%3Aa%2Bb%2Fc%3D%3D"
            ),
        ]
    );
}

#[test]
fn a_machine_console_is_vnc_over_the_websocket() {
    let (heard, end) = std::sync::mpsc::channel();
    let (port, fake) = consoles(move |mut ws| {
        say(&mut ws, b"RFB 003.008\n");
        said(&mut ws).unwrap();
        say(&mut ws, &[1, 2]); // VNC authentication only
        assert_eq!(said(&mut ws).unwrap(), [2]);
        say(&mut ws, &[7; 16]);
        assert_eq!(said(&mut ws).unwrap().len(), 16);
        say(&mut ws, &[0; 4]);
        said(&mut ws).unwrap(); // ClientInit
        let mut init = vec![2, 128, 1, 224]; // 640 x 480
        init.extend([32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        init.extend([0, 0, 0, 0]);
        say(&mut ws, &init);
        while said(&mut ws).is_some() {}
        heard.send(()).unwrap();
    });
    let here = here();
    let api = api(&here, port);
    let runtime = runtime();
    let Console::Vnc(vnc) = runtime.block_on(open(api, 101, (80, 24))).unwrap() else {
        panic!("VNC");
    };
    assert_eq!((vnc.size, vnc.password_used), ((640, 480), true));
    {
        let _inside = runtime.enter();
        drop(vnc);
    }
    end.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        lines(&fake)[0].starts_with("POST /api2/json/nodes/pve1/qemu/101/vncproxy?websocket=1")
    );
}

#[test]
fn the_websocket_has_the_same_pin_and_no_token_for_another_certificate() {
    let (port, fake) = consoles(|_| panic!("no WebSocket"));
    let here = here();
    let mut api = api(&here, port);
    let other = format!("SHA256:{}", "A".repeat(43));
    api.server = Server::new("127.0.0.1", port, Some(other), Duration::from_secs(3)).unwrap();
    let got = runtime().block_on(api.socket("/api2/json/x", TICKET, 5900));
    assert!(shown(&got.map(drop).unwrap_err()).contains("\"changedCert\""));
    assert!(fake.requests().is_empty());
}

#[test]
fn a_bad_ticket_is_refused() {
    for body in [
        r#"{"data":{"ticket":"a b","port":5900}}"#,
        r#"{"data":{"ticket":"a\nb","port":5900}}"#,
        r#"{"data":{"ticket":"t","port":0}}"#,
        r#"{"data":{"ticket":"t","port":70000}}"#,
        r#"{"data":null}"#,
    ] {
        assert!(
            super::console::parse_ticket(body.as_bytes()).is_err(),
            "{body}"
        );
    }
}
