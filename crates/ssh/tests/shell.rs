//! Runs the client against in-process russh servers on 127.0.0.1.
//! Host keys in tests/fixtures are test-only keys, used by nothing else.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use russh::keys::known_hosts::learn_known_hosts_path;
use russh::keys::ssh_key::certificate::{Builder, CertType};
use russh::keys::{Certificate, PrivateKey, decode_secret_key};
use russh::server::{
    self, Auth, ChannelOpenHandle, Msg, Session as ServerSession, VerifiedPublicKey,
};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Preferred, cipher, kex, mac};
use ssh::{
    Cert, CertState, Error, ExecError, Forward, Hop, HopError, KeyFile, Options, Output, Session,
    Target, cert_info, known_hosts,
};
use zeroize::Zeroizing;

#[derive(Default)]
struct EchoShell {
    size: (u32, u32),
    term: String,
    /// Only shell channels echo; tunnel (direct-tcpip) channels carry raw bytes.
    shells: std::collections::HashSet<ChannelId>,
    /// What an "echo" exec channel got so far.
    echo: std::collections::HashMap<ChannelId, Vec<u8>>,
    /// Session channels not yet used, for a subsystem to take.
    channels: std::collections::HashMap<ChannelId, Channel<Msg>>,
    /// Keyboard-interactive lets anyone in after one round with no questions.
    open_interactive: bool,
    /// Logins that need more than one step, and how far this connection got.
    mfa: Option<Mfa>,
    step: u32,
    /// Tunnel opens to [`STALL`] kept unanswered (a bastion that never replies).
    stalled: Vec<ChannelOpenHandle>,
}

/// The password of every server here is "secret", the one-time code "123456".
#[derive(Clone, Copy, PartialEq)]
enum Mfa {
    PasswordThenCode,
    KeyThenCode,
    /// The second step looks like the password again, and shows what is typed.
    PasswordThenPassword,
    /// As PAM with an expired password, all of it over keyboard-interactive.
    Change,
}

fn partial() -> Auth {
    Auth::Reject {
        proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
        partial_success: true,
    }
}

fn ask(instructions: &'static str, prompts: &[&'static str]) -> Auth {
    Auth::Partial {
        name: "".into(),
        instructions: instructions.into(),
        prompts: prompts.iter().map(|p| ((*p).into(), false)).collect(),
    }
}

impl EchoShell {
    fn interactive(&mut self, mfa: Mfa, answers: Vec<String>) -> Auth {
        self.step += 1;
        let answers: Vec<&str> = answers.iter().map(String::as_str).collect();
        match (mfa, self.step, &answers[..]) {
            (Mfa::PasswordThenCode, 1, _) => ask("", &["Verification code:"]),
            // A code the server lets the user see.
            (Mfa::KeyThenCode, 1, _) => Auth::Partial {
                name: "".into(),
                instructions: "".into(),
                prompts: vec![("Verification code:".into(), true)].into(),
            },
            (Mfa::PasswordThenCode | Mfa::KeyThenCode, 2, ["123456"]) => Auth::Accept,
            (Mfa::PasswordThenPassword, 1, _) => ask("", &["Password:"]),
            (Mfa::PasswordThenPassword, 2, ["123456"]) => Auth::Accept,
            (Mfa::Change, 1, _) => ask("", &["Password:"]),
            (Mfa::Change, 2, ["secret"]) => ask("Change your password\x1b[31m\u{202e} now.", &[]),
            (Mfa::Change, 3, []) => ask("", &["Current password:"]),
            (Mfa::Change, 4, ["secret"]) => ask("", &["New password:", "Retype new password:"]),
            (Mfa::Change, 5, ["n3w-pass", "n3w-pass"]) => Auth::Accept,
            _ => Auth::reject(),
        }
    }
}

async fn server_mfa(mfa: Mfa) -> u16 {
    let mut config = server::Config::default();
    config.keys = vec![host_key("host_a")];
    serve_with(config, move || EchoShell {
        mfa: Some(mfa),
        ..Default::default()
    })
    .await
}

/// What the client said when this server opened a forwarded-tcpip channel on a port nobody
/// asked for: `Some(true)` refused. Only the forwarding test asks for `-R`.
static FOREIGN_REFUSED: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

/// A tunnel target the test bastion never answers for.
const STALL: &str = "stall.test";

/// The `-R` listeners of the test servers, to stop on `cancel-tcpip-forward`.
static REMOTE_LISTENERS: std::sync::Mutex<BTreeMap<u32, tokio::task::JoinHandle<()>>> =
    std::sync::Mutex::new(BTreeMap::new());

/// SFTP that knows only its home folder.
struct Home;

impl russh_sftp::server::Handler for Home {
    type Error = russh_sftp::protocol::StatusCode;
    fn unimplemented(&self) -> Self::Error {
        russh_sftp::protocol::StatusCode::OpUnsupported
    }
    async fn realpath(
        &mut self,
        id: u32,
        _path: russh_sftp::protocol::SftpString,
    ) -> Result<russh_sftp::protocol::Name, Self::Error> {
        Ok(russh_sftp::protocol::Name {
            id,
            files: vec![russh_sftp::protocol::File::dummy("/home/admin")],
        })
    }
}

impl server::Handler for EchoShell {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(
            if matches!(
                self.mfa,
                Some(Mfa::PasswordThenCode | Mfa::PasswordThenPassword)
            ) && password == "secret"
            {
                partial()
            } else if self.mfa.is_none() && user == "admin" && password == "secret" {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _user: &str,
        _submethods: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        if let Some(mfa) = self.mfa {
            let answers = response
                .into_iter()
                .flatten()
                .map(|a| String::from_utf8_lossy(&a).into_owned())
                .collect();
            return Ok(self.interactive(mfa, answers));
        }
        Ok(match (self.open_interactive, response) {
            (false, _) => Auth::reject(),
            (true, None) => Auth::Partial {
                name: "".into(),
                instructions: "".into(),
                prompts: Vec::new().into(),
            },
            (true, Some(_)) => Auth::Accept,
        })
    }

    /// The test-only client keys in tests/fixtures log in as "admin".
    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let allowed = [
            include_str!("fixtures/client_ed25519.pub"),
            include_str!("fixtures/client_ed25519_enc.pub"),
        ]
        .map(|k| russh::keys::PublicKey::from_openssh(k.trim()).unwrap());
        if self.mfa == Some(Mfa::KeyThenCode) {
            return Ok(partial());
        }
        Ok(
            if user == "admin"
                && allowed
                    .iter()
                    .any(|k| k.key_data() == key.public_key.key_data())
            {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    /// Certificates signed by the test CA (host_c) log in as "admin". russh itself has
    /// checked the signature and the dates.
    async fn auth_openssh_certificate(
        &mut self,
        user: &str,
        cert: &Certificate,
    ) -> Result<Auth, Self::Error> {
        let ca = host_key("host_c");
        Ok(
            if user == "admin" && cert.signature_key() == ca.public_key().key_data() {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        self.shells.insert(channel.id());
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    /// Lets this server act as a bastion.
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _origin: &str,
        _origin_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        if host == STALL {
            self.stalled.push(reply);
            return Ok(());
        }
        // Names only this server knows: the client must not resolve them itself.
        let host = match host {
            "only-on-server.test" | "2001:db8::1" => "127.0.0.1",
            other => other,
        };
        let Ok(mut tcp) = tokio::net::TcpStream::connect((host, port as u16)).await else {
            reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut tcp).await;
        });
        Ok(())
    }

    /// `-R`: listens on 127.0.0.1 and hands each connection to the client.
    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut ServerSession,
    ) -> Result<bool, Self::Error> {
        let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", *port as u16)).await else {
            return Ok(false);
        };
        let (handle, address, port) = (session.handle(), address.to_string(), *port);
        let listens_on = port as u16;
        // A hostile server: tries a port the client never asked for (it must refuse).
        let probe = handle.clone();
        tokio::spawn(async move {
            let opened = probe
                .channel_open_forwarded_tcpip("localhost", port + 1, "10.0.0.9", 4000)
                .await;
            *FOREIGN_REFUSED.lock().unwrap() = Some(opened.is_err());
        });
        let accepting = tokio::spawn(async move {
            while let Ok((mut tcp, peer)) = listener.accept().await {
                let Ok(channel) = handle
                    .channel_open_forwarded_tcpip(
                        address.clone(),
                        port,
                        peer.ip().to_string(),
                        u32::from(peer.port()),
                    )
                    .await
                else {
                    continue;
                };
                tokio::spawn(async move {
                    let _ =
                        tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut tcp).await;
                });
            }
        });
        REMOTE_LISTENERS
            .lock()
            .unwrap()
            .insert(u32::from(listens_on), accepting);
        Ok(true)
    }

    async fn cancel_tcpip_forward(
        &mut self,
        _: &str,
        port: u32,
        _: &mut ServerSession,
    ) -> Result<bool, Self::Error> {
        let listener = REMOTE_LISTENERS.lock().unwrap().remove(&port);
        let Some(listener) = listener else {
            return Ok(false);
        };
        // The port is free before the answer, as with a real server.
        listener.abort();
        let _ = listener.await;
        Ok(true)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _pw: u32,
        _ph: u32,
        _modes: &[(russh::Pty, u32)],
        _session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        self.size = (cols, rows);
        self.term = term.to_string();
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        // The shell is answered by the handler callbacks: its channel object must go, or its
        // data would wait in a queue nobody reads.
        self.channels.remove(&channel);
        session.data(
            channel,
            format!("ready {}x{} {}\r\n", self.size.0, self.size.1, self.term).into_bytes(),
        )
    }

    /// `exec`: "say" answers, "no" is refused, "much" answers too much, "echo ..." gives back
    /// its stdin, the rest never end.
    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        self.shells.remove(&channel);
        self.channels.remove(&channel);
        if data.starts_with(b"echo") {
            self.echo.insert(channel, data.to_vec());
            return session.channel_success(channel);
        }
        if data == b"term" {
            self.shells.insert(channel);
        }
        match data {
            b"no" => return session.channel_failure(channel),
            b"say" => session.data(channel, b"/srv\n".to_vec())?,
            b"much" => session.data(channel, vec![b'a'; 100])?,
            _ => return session.channel_success(channel),
        }
        session.channel_success(channel)?;
        session.eof(channel)?;
        session.close(channel)
    }

    /// A real SFTP server (just enough: version and the home folder) on its own channel.
    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        self.shells.remove(&channel);
        match (name, self.channels.remove(&channel)) {
            ("sftp", Some(c)) => {
                session.channel_success(channel)?;
                russh_sftp::server::run(c.into_stream(), Home).await;
            }
            _ => session.channel_failure(channel)?,
        }
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        if let Some(got) = self.echo.get_mut(&channel) {
            got.push(b'|');
            got.extend_from_slice(data);
        }
        if self.shells.contains(&channel) {
            if data == b"exit\r" {
                // Like a shell that ends: exit status, EOF, close.
                session.exit_status_request(channel, 0)?;
                session.eof(channel)?;
                return session.close(channel);
            }
            session.data(channel, data.to_vec())?;
        }
        Ok(())
    }

    /// The end of an "echo" command's stdin: the command and what came in, more on stderr
    /// than is kept, and exit code 3.
    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        if let Some(got) = self.echo.remove(&channel) {
            session.data(channel, got)?;
            session.extended_data(channel, 1, vec![b'e'; ssh::MAX_STDERR + 100])?;
            session.exit_status_request(channel, 3)?;
            session.eof(channel)?;
            session.close(channel)?;
        }
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        cols: u32,
        rows: u32,
        _pw: u32,
        _ph: u32,
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        session.data(channel, format!("size {cols}x{rows}\r\n").into_bytes())
    }
}

/// The test host keys are all ED25519.
fn unknown(fingerprint: String) -> Error {
    Error::UnknownHostKey {
        fingerprint,
        key_type: "ED25519".into(),
        other_key: false,
    }
}

fn host_key(name: &str) -> PrivateKey {
    let pem = std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    decode_secret_key(&pem, None).unwrap()
}

/// Starts a server with the given host key; returns its port.
async fn server(key: PrivateKey) -> u16 {
    server_with(key, Preferred::default(), false).await
}

async fn server_with(key: PrivateKey, preferred: Preferred, open_interactive: bool) -> u16 {
    server_with_keys(vec![key], preferred, open_interactive).await
}

async fn server_with_keys(
    keys: Vec<PrivateKey>,
    preferred: Preferred,
    open_interactive: bool,
) -> u16 {
    let mut config = server::Config::default();
    config.keys = keys;
    config.preferred = preferred;
    serve(config, open_interactive).await
}

async fn serve(config: server::Config, open_interactive: bool) -> u16 {
    serve_with(config, move || EchoShell {
        open_interactive,
        ..Default::default()
    })
    .await
}

async fn serve_with(
    mut config: server::Config,
    handler: impl Fn() -> EchoShell + Send + 'static,
) -> u16 {
    config.auth_rejection_time = Duration::ZERO;
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    let config = Arc::new(config);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let config = config.clone();
            let handler = handler();
            tokio::spawn(async move {
                if let Ok(running) = server::run_stream(config, stream, handler).await {
                    let _ = running.await;
                }
            });
        }
    });
    port
}

fn hop(port: u16, password: Option<&str>) -> Hop {
    Hop {
        target: Target {
            host: "127.0.0.1".into(),
            port,
            user: "admin".into(),
        },
        password: password.map(|p| Zeroizing::new(p.to_string())),
        key: None,
        legacy: false,
        trust: None,
        id: None,
        user_known_hosts: None,
        default_key: None,
        cert: Cert::Off,
        kerberos: None,
    }
}

fn trusting(mut h: Hop, fingerprint: &str) -> Hop {
    h.trust = Some(fingerprint.to_string());
    h
}

fn opts(known_hosts: &std::path::Path) -> Options {
    Options {
        keepalive: Some(Duration::from_secs(30)),
        timeout: Duration::from_secs(15),
        compression: false,
        known_hosts: known_hosts.to_path_buf(),
        use_agent: false,
        cols: 80,
        rows: 24,
        term: ssh::DEFAULT_TERM.into(),
        forwards: Vec::new(),
        ask: None,
    }
}

async fn connect(hops: Vec<Hop>, o: Options) -> Result<Session, HopError> {
    ssh::connect(&hops, &o).await
}

fn err(hop: usize, error: Error) -> Option<HopError> {
    Some(HopError { hop, error })
}

async fn read_until(out: &mut Output, needle: &str) -> String {
    let mut seen = String::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !seen.contains(needle) {
            let chunk = out.next().await.expect("shell closed early");
            seen.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {needle:?}, got {seen:?}"));
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_key_is_asked_then_trusted_and_the_shell_works() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;

    let Some(HopError {
        hop: 0,
        error:
            Error::UnknownHostKey {
                fingerprint,
                key_type,
                ..
            },
    }) = connect(vec![hop(port, Some("secret"))], opts(&kh))
        .await
        .err()
    else {
        panic!("an unknown host must not connect without the user's consent");
    };
    assert!(fingerprint.starts_with("SHA256:"));
    assert_eq!(key_type, "ED25519", "the type of the key the server showed");

    let mut s = connect(
        vec![trusting(hop(port, Some("secret")), &fingerprint)],
        opts(&kh),
    )
    .await
    .unwrap();
    let recorded = std::fs::read_to_string(&kh).unwrap();
    assert!(
        recorded
            .lines()
            .any(|l| l.starts_with(&format!("[127.0.0.1]:{port} ssh-ed25519 "))),
        "{recorded}"
    );
    read_until(&mut s.output, "ready 80x24 xterm-256color").await;
    s.input.send(b"hello").await.unwrap();
    read_until(&mut s.output, "hello").await;
    // The file panel's SFTP opens on the same connection, beside the shell.
    let step = Duration::from_secs(5);
    let stream = tokio::time::timeout(step, s.input.sftp())
        .await
        .expect("channel")
        .unwrap();
    let sftp = russh_sftp::client::RawSftpSession::new(stream);
    tokio::time::timeout(step, sftp.init())
        .await
        .expect("init")
        .unwrap();
    let home = tokio::time::timeout(step, sftp.realpath("."))
        .await
        .expect("realpath")
        .unwrap();
    assert_eq!(home.files[0].filename.as_bytes(), b"/home/admin");
    s.input.send(b"still here").await.unwrap();
    read_until(&mut s.output, "still here").await;
    s.input.resize(120, 40).await.unwrap();
    read_until(&mut s.output, "size 120x40").await;
    s.input.close().await;

    // Now known: connects without asking; terminal type and size from the options.
    let vt = Options {
        cols: 132,
        rows: 24,
        term: "vt220".into(),
        ..opts(&kh)
    };
    let mut again = connect(vec![hop(port, Some("secret"))], vt)
        .await
        .expect("known host should connect");
    read_until(&mut again.output, "ready 132x24 vt220").await;
    // Logging out ends the shell: no reconnect for that.
    again.input.send(b"exit\r").await.unwrap();
    while again.output.next().await.is_some() {}
    assert!(!again.output.dropped());
    again.input.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_host_key_is_refused_even_when_trust_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_b")).await;
    learn_known_hosts_path("127.0.0.1", port, host_key("host_a").public_key(), &kh).unwrap();
    let real = host_key("host_b")
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();

    let result = connect(vec![trusting(hop(port, Some("secret")), &real)], opts(&kh)).await;
    // russh starts a new known_hosts file with an empty line, so the entry is on line 2.
    assert_eq!(
        result.err(),
        err(
            0,
            Error::HostKeyChanged {
                fingerprint: real,
                line: 2,
                user_file: false,
            }
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_or_missing_password_is_an_auth_failure() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;
    learn_known_hosts_path("127.0.0.1", port, host_key("host_a").public_key(), &kh).unwrap();

    let wrong = connect(vec![hop(port, Some("nope"))], opts(&kh)).await;
    assert_eq!(
        wrong.err(),
        err(
            0,
            Error::AuthFailed {
                tried_password: true,
                note: None,
            }
        )
    );
    let none = connect(vec![hop(port, None)], opts(&kh)).await;
    assert_eq!(
        none.err(),
        err(
            0,
            Error::AuthFailed {
                tried_password: false,
                note: None,
            }
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bastion_chain_checks_every_hop_and_reaches_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let bastion = server(host_key("host_a")).await;
    let target = server(host_key("host_b")).await;
    let hops = |trust: &[Option<String>; 2]| {
        let mut h = vec![hop(bastion, Some("secret")), hop(target, Some("secret"))];
        h[0].trust = trust[0].clone();
        h[1].trust = trust[1].clone();
        h
    };

    let mut trust: [Option<String>; 2] = [None, None];
    for expected_hop in [0, 1] {
        match connect(hops(&trust), opts(&kh)).await.err() {
            Some(HopError {
                hop,
                error: Error::UnknownHostKey { fingerprint, .. },
            }) => {
                assert_eq!(hop, expected_hop, "keys are asked hop by hop");
                trust[hop] = Some(fingerprint);
            }
            other => panic!("expected an unknown key at hop {expected_hop}, got {other:?}"),
        }
    }
    let mut s = connect(hops(&trust), opts(&kh)).await.unwrap();
    assert_eq!(s.password_used, [true, true], "per hop, bastion first");
    read_until(&mut s.output, "ready 80x24").await;
    s.input.send(b"through the bastion").await.unwrap();
    read_until(&mut s.output, "through the bastion").await;
    s.input.close().await;

    // A wrong password on the target is reported for the target, not the bastion.
    let bad = connect(
        vec![hop(bastion, Some("secret")), hop(target, Some("nope"))],
        opts(&kh),
    )
    .await;
    assert_eq!(
        bad.err(),
        err(
            1,
            Error::AuthFailed {
                tried_password: true,
                note: None,
            }
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn old_algorithms_are_offered_only_in_legacy_mode() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let old = Preferred {
        kex: vec![kex::DH_G14_SHA1].into(),
        cipher: vec![cipher::AES_128_CBC].into(),
        mac: vec![mac::HMAC_SHA1].into(),
        ..Preferred::default()
    };
    let port = server_with(host_key("host_a"), old, false).await;
    learn_known_hosts_path("127.0.0.1", port, host_key("host_a").public_key(), &kh).unwrap();

    let modern = connect(vec![hop(port, Some("secret"))], opts(&kh)).await;
    assert!(matches!(
        modern.err(),
        Some(HopError {
            hop: 0,
            error: Error::Protocol(_)
        })
    ));

    let mut legacy = hop(port, Some("secret"));
    legacy.legacy = true;
    let mut s = connect(vec![legacy], opts(&kh)).await.unwrap();
    read_until(&mut s.output, "ready").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_key_of_another_type_is_a_change_not_a_first_use() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    // ed25519 on record; the server (or someone in between) now offers an ECDSA key.
    let port = server(host_key("host_c")).await;
    learn_known_hosts_path("127.0.0.1", port, host_key("host_a").public_key(), &kh).unwrap();
    let offered = host_key("host_c")
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();

    let result = connect(
        vec![trusting(hop(port, Some("secret")), &offered)],
        opts(&kh),
    )
    .await;
    assert_eq!(
        result.err(),
        err(
            0,
            Error::HostKeyChanged {
                fingerprint: offered,
                line: 2,
                user_file: false,
            }
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_with_several_keys_shows_the_type_on_record() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    // ED25519 comes first in the default list; only the ECDSA key is on record.
    let port = server_with_keys(
        vec![host_key("host_a"), host_key("host_c")],
        Preferred::default(),
        false,
    )
    .await;
    learn_known_hosts_path("127.0.0.1", port, host_key("host_c").public_key(), &kh).unwrap();

    let mut s = connect(vec![hop(port, Some("secret"))], opts(&kh))
        .await
        .expect("the recorded ECDSA key is offered first and accepted");
    read_until(&mut s.output, "ready").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_key_is_refused_even_with_trust() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;
    let key = host_key("host_a");
    let fingerprint = key
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    std::fs::write(
        &kh,
        format!(
            "@revoked [127.0.0.1]:{port} {}\n",
            key.public_key().to_openssh().unwrap()
        ),
    )
    .unwrap();

    let result = connect(
        vec![trusting(hop(port, Some("secret")), &fingerprint)],
        opts(&kh),
    )
    .await;
    assert!(
        matches!(
            result.err(),
            Some(HopError {
                hop: 0,
                error: Error::Protocol(_)
            })
        ),
        "a revoked key is never accepted, whatever trust is given"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn trust_given_for_the_bastion_does_not_cover_the_host_behind_it() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let bastion = server(host_key("host_a")).await;
    let target = server(host_key("host_b")).await;
    let fa = host_key("host_a")
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    let fb = host_key("host_b")
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();

    // Bastion trusted; the target's key must still be asked about, even if the bastion's
    // fingerprint is what a malicious bastion would present for it.
    let mut b = hop(bastion, Some("secret"));
    b.trust = Some(fa.clone());
    let mut t = hop(target, Some("secret"));
    t.trust = Some(fa);
    let r = connect(vec![b, t], opts(&kh)).await;
    assert_eq!(r.err(), err(1, unknown(fb)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_terminal_runs_beside_the_shell_and_closes_alone() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;
    let Some(HopError {
        error: Error::UnknownHostKey { fingerprint, .. },
        ..
    }) = connect(vec![hop(port, Some("secret"))], opts(&kh))
        .await
        .err()
    else {
        panic!("first use asks for the key")
    };
    let h = trusting(hop(port, Some("secret")), &fingerprint);
    let mut s = connect(vec![h], opts(&kh)).await.unwrap();
    let refused = s.input.terminal("no".into(), "xterm", 80, 24).await;
    assert_eq!(refused.err(), Some(ssh::ExecError::Refused));
    let (term, mut out) = s
        .input
        .terminal("term".into(), "xterm", 80, 24)
        .await
        .unwrap();
    term.send(b"typed").await.unwrap();
    read_until(&mut out, "typed").await;
    term.resize(100, 30).await.unwrap();
    read_until(&mut out, "size 100x30").await;
    term.close().await;
    s.input.send(b"still here").await.unwrap();
    read_until(&mut s.output, "still here").await;
    s.input.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn kept_bastions_open_further_tunnels() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let bastion = server(host_key("host_a")).await;
    // Plain TCP echo behind the bastion (stands in for an RDP server).
    let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_port = echo.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = echo.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    let mut h = hop(bastion, Some("secret"));
    let Err(HopError {
        error: Error::UnknownHostKey { fingerprint, .. },
        ..
    }) = ssh::tunnel(
        &[hop(bastion, Some("secret"))],
        "127.0.0.1",
        echo_port,
        &opts(&kh),
    )
    .await
    else {
        panic!("first use asks for the key")
    };
    h.trust = Some(fingerprint);
    let (first, keep) = ssh::tunnel(&[h], "127.0.0.1", echo_port, &opts(&kh))
        .await
        .unwrap();
    assert_eq!(keep.password_used, [true]);
    // The first tunnel, and a second one later over the same SSH connection (RDP reconnect).
    let second = keep.open("127.0.0.1", echo_port).await.unwrap();
    for mut s in [first, second] {
        s.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bastion_that_never_answers_a_tunnel_open_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let key = host_key("host_a");
    let fp = key.public_key().fingerprint(Default::default()).to_string();
    let bastion = server(key).await;
    let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_port = echo.local_addr().unwrap().port();
    let mut o = opts(&kh);
    o.timeout = Duration::from_millis(500);
    let b = || [trusting(hop(bastion, Some("secret")), &fp)];
    let started = std::time::Instant::now();
    let r = ssh::tunnel(&b(), STALL, 3389, &o).await;
    assert_eq!(
        r.err(),
        err(1, Error::Network("connection timed out".into())),
        "the target's hop, not the bastion's"
    );
    // A kept connection (RDP reconnect) that asks again is bounded too.
    let (_first, keep) = ssh::tunnel(&b(), "127.0.0.1", echo_port, &o).await.unwrap();
    let Err(e) = keep.open(STALL, 3389).await else {
        panic!("a stalled open must fail")
    };
    assert_eq!(e, Error::Network("connection timed out".into()));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test(flavor = "multi_thread")]
async fn keyboard_interactive_success_without_the_password_is_not_a_password_login() {
    let key = host_key("host_a");
    let fp = key.public_key().fingerprint(Default::default()).to_string();
    let port = server_with(key, Preferred::default(), true).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");

    // The password is refused, then keyboard-interactive asks nothing and lets us in: the
    // typed password was never checked, so it must not be saved.
    let s = connect(vec![trusting(hop(port, Some("nope")), &fp)], opts(&kh))
        .await
        .expect("let in by keyboard-interactive");
    assert_eq!(s.password_used, [false]);
}

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn with_key(mut h: Hop, file: &str, passphrase: Option<&str>) -> Hop {
    h.key = Some(KeyFile {
        path: fixture(file),
        passphrase: passphrase.map(|p| Zeroizing::new(p.to_string())),
    });
    h
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_file_logs_in_without_a_password() {
    let key = decode_secret_key(include_str!("fixtures/host_a"), None).unwrap();
    let fp = key.public_key().fingerprint(Default::default()).to_string();
    let port = server(key).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");

    let s = connect(
        vec![with_key(
            trusting(hop(port, None), &fp),
            "client_ed25519",
            None,
        )],
        opts(&kh),
    )
    .await
    .expect("logged in with the key file");
    assert_eq!(s.password_used, [false]);
    drop(s);

    // A password typed as well is never checked when the key logs in: it must not be saved.
    let both = with_key(
        trusting(hop(port, Some("secret")), &fp),
        "client_ed25519",
        None,
    );
    let s = connect(vec![both], opts(&kh)).await.unwrap();
    assert_eq!(
        s.password_used,
        [false],
        "the key logged in, not the password"
    );
    let s = connect(vec![trusting(hop(port, Some("secret")), &fp)], opts(&kh))
        .await
        .unwrap();
    assert_eq!(s.password_used, [true], "only the password could log in");

    // Encrypted: the passphrase is asked for before anything is sent, then checked.
    let enc = |p| with_key(trusting(hop(port, None), &fp), "client_ed25519_enc", p);
    assert_eq!(
        connect(vec![enc(None)], opts(&kh)).await.err(),
        err(0, Error::KeyPassphrase { wrong: false })
    );
    assert_eq!(
        connect(vec![enc(Some("zle"))], opts(&kh)).await.err(),
        err(0, Error::KeyPassphrase { wrong: true })
    );
    connect(vec![enc(Some("haslo-klucza"))], opts(&kh))
        .await
        .expect("the right passphrase opens the key");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_key_logs_in_only_without_a_key_file_and_password() {
    let key = decode_secret_key(include_str!("fixtures/host_a"), None).unwrap();
    let fp = key.public_key().fingerprint(Default::default()).to_string();
    let port = server(key).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let with = |mut h: Hop, name: &str| {
        h.default_key = Some(fixture(name));
        vec![trusting(h, &fp)]
    };

    let s = connect(with(hop(port, None), "client_ed25519"), opts(&kh))
        .await
        .expect("logged in with the default key");
    assert_eq!(s.password_used, [false]);
    let s = connect(with(hop(port, Some("secret")), "client_ed25519"), opts(&kh))
        .await
        .unwrap();
    assert_eq!(s.password_used, [true], "a stored password goes first");
    for unreadable in ["client_ed25519_enc", "missing"] {
        assert!(
            connect(with(hop(port, None), unreadable), opts(&kh))
                .await
                .is_err(),
            "no other key stands in"
        );
    }
}

#[test]
fn only_openssh_older_than_8_is_called_old() {
    let old = |line: &str| ssh::old_openssh(line.as_bytes());
    assert_eq!(
        old("SSH-2.0-OpenSSH_7.4p1 Debian-10\r\n").as_deref(),
        Some("7.4p1")
    );
    assert_eq!(
        old("SSH-2.0-OpenSSH_for_Windows_7.7").as_deref(),
        Some("7.7")
    );
    assert_eq!(old("SSH-2.0-OpenSSH_8.0"), None);
    assert_eq!(old("SSH-2.0-OpenSSH_10.0p2"), None);
    assert_eq!(old("SSH-2.0-dropbear_2019.78"), None);
    assert_eq!(old("SSH-2.0-OpenSSH_<b>"), None);
}

#[test]
fn unusable_key_files_are_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let load = |path: std::path::PathBuf| {
        ssh::load_key(&KeyFile {
            path,
            passphrase: None,
        })
    };
    assert!(matches!(
        load(dir.path().join("brak")),
        Err(Error::KeyFile(_))
    ));
    assert!(matches!(
        load(dir.path().to_path_buf()),
        Err(Error::KeyFile(_))
    ));
    let big = dir.path().join("big");
    std::fs::write(&big, vec![b'a'; ssh::MAX_KEY_FILE as usize + 1]).unwrap();
    assert!(matches!(load(big), Err(Error::KeyFile(_))));
    let public = load(fixture("client_ed25519.pub"));
    assert!(matches!(public, Err(Error::KeyFile(_))), "{public:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_users_known_hosts_is_trusted_only_when_allowed_and_never_against_the_apps() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let mine = dir.path().join("user_known_hosts");
    let port = server(host_key("host_b")).await;
    let fp = host_key("host_b")
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    // The user's file in OpenSSH's own form (as `ssh` writes it, with a comment).
    std::fs::write(
        &mine,
        format!(
            "# from ssh\n[127.0.0.1]:{port} {} user@pc\n",
            host_key("host_b").public_key().to_openssh().unwrap()
        ),
    )
    .unwrap();
    let with_user = |mut h: Hop| {
        h.user_known_hosts = Some(mine.clone());
        h
    };

    let off = connect(vec![hop(port, Some("secret"))], opts(&kh)).await;
    assert_eq!(
        off.err(),
        err(0, unknown(fp.clone())),
        "not allowed for this host: the user's file is not read"
    );
    let mut on = connect(vec![with_user(hop(port, Some("secret")))], opts(&kh))
        .await
        .expect("the user's file knows the key");
    read_until(&mut on.output, "ready").await;
    on.input.close().await;
    assert!(!kh.exists(), "nothing learned into the app's file");

    // The app's file says otherwise: refused, whatever the user's file says.
    learn_known_hosts_path("127.0.0.1", port, host_key("host_a").public_key(), &kh).unwrap();
    let both = connect(vec![with_user(hop(port, Some("secret")))], opts(&kh)).await;
    assert_eq!(
        both.err(),
        err(
            0,
            Error::HostKeyChanged {
                fingerprint: fp.clone(),
                line: 2,
                user_file: false,
            }
        )
    );

    // The user's file disagrees with the server: refused, the line is in the user's file.
    std::fs::remove_file(&kh).unwrap();
    std::fs::write(
        &mine,
        format!(
            "[127.0.0.1]:{port} {}\n",
            host_key("host_a").public_key().to_openssh().unwrap()
        ),
    )
    .unwrap();
    let theirs = connect(
        vec![trusting(with_user(hop(port, Some("secret"))), &fp)],
        opts(&kh),
    )
    .await;
    assert_eq!(
        theirs.err(),
        err(
            0,
            Error::HostKeyChanged {
                fingerprint: fp,
                line: 1,
                user_file: true,
            }
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_learned_for_one_tree_host_is_not_used_for_another_with_the_same_address() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;
    let fp = host_key("host_a")
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    let as_host = |id: &str| {
        let mut h = hop(port, Some("secret"));
        h.id = Some(id.into());
        h
    };
    let mut first = connect(vec![trusting(as_host("aaa"), &fp)], opts(&kh))
        .await
        .expect("trusted once");
    read_until(&mut first.output, "ready").await;
    first.input.close().await;
    let mut again = connect(vec![as_host("aaa")], opts(&kh))
        .await
        .expect("remembered");
    read_until(&mut again.output, "ready").await;
    again.input.close().await;
    let other = connect(vec![as_host("bbb")], opts(&kh)).await;
    assert_eq!(
        other.err(),
        err(0, unknown(fp)),
        "same address, another host in the tree: asked again, not accepted"
    );
    // Another entry pinned a different key for this address: the question says so.
    std::fs::write(&kh, "").unwrap();
    let theirs = host_key("host_b").public_key().clone();
    known_hosts::learn(&kh, "127.0.0.1", port, &theirs, Some("aaa")).unwrap();
    let other = connect(vec![as_host("bbb")], opts(&kh)).await;
    let Some(HopError {
        error: Error::UnknownHostKey { other_key, .. },
        ..
    }) = other.err()
    else {
        panic!("a first-use question");
    };
    assert!(other_key);
    // A revocation without the port covers this one too.
    let ours = host_key("host_a").public_key().to_openssh().unwrap();
    std::fs::write(&kh, format!("@revoked 127.0.0.1 {ours}\n")).unwrap();
    let revoked = connect(vec![as_host("bbb")], opts(&kh)).await;
    assert!(matches!(
        revoked.err().map(|e| e.error),
        Some(Error::Protocol(why)) if why.contains("@revoked")
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn damaged_lines_of_other_entries_do_not_block_the_connect() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;
    let fp = host_key("host_a")
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    let host = || {
        let mut h = hop(port, Some("secret"));
        h.id = Some("bbb".into());
        h
    };
    let failed = |why: Option<HopError>| matches!(why.map(|e| e.error), Some(Error::Protocol(_)));
    // Another tree host's, and one of port 22: the usual first-use question.
    let others =
        format!("[127.0.0.1]:{port} ssh-ed25519 AAAA! mrm-host=aaa\n127.0.0.1 ssh-ed25519 AAAA!\n");
    std::fs::write(&kh, &others).unwrap();
    let first = connect(vec![host()], opts(&kh)).await;
    assert_eq!(first.err(), err(0, unknown(fp.clone())));
    let mut s = connect(vec![trusting(host(), &fp)], opts(&kh))
        .await
        .expect("trusted");
    read_until(&mut s.output, "ready").await;
    s.input.close().await;
    // A damaged revocation on port 22, or a damaged line of this entry: refused.
    std::fs::write(&kh, "@revoked 127.0.0.1 ssh-ed25519 AAAA!\n").unwrap();
    assert!(failed(connect(vec![host()], opts(&kh)).await.err()));
    std::fs::write(&kh, format!("[127.0.0.1]:{port} ssh-ed25519 AAAA!\n")).unwrap();
    assert!(failed(connect(vec![host()], opts(&kh)).await.err()));
}

async fn echo_server() -> u16 {
    let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = echo.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = echo.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    port
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn ping(port: u16) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut buf))
        .await
        .expect("no answer through the forward")
        .unwrap();
    assert_eq!(&buf, b"ping");
}

#[tokio::test(flavor = "multi_thread")]
async fn local_and_remote_forwards_carry_bytes_and_a_failed_one_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;
    let echo = echo_server().await;
    let fp = match connect(vec![hop(port, Some("secret"))], opts(&kh)).await {
        Err(HopError {
            error: Error::UnknownHostKey { fingerprint, .. },
            ..
        }) => fingerprint,
        _ => panic!("first use asks for the key"),
    };
    let (local, remote) = (free_port(), free_port());
    // Held on every address by a local service, so the third rule (127.0.0.1) cannot listen
    // there either: no taking over its loopback port (SO_REUSEADDR would allow it on macOS).
    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let busy = taken.local_addr().unwrap().port();
    let rule = |remote, bind_port| Forward {
        remote,
        bind: None,
        bind_port,
        target: Some(("127.0.0.1".into(), echo)),
    };
    let o = Options {
        forwards: vec![rule(false, local), rule(true, remote), rule(false, busy)],
        ask: None,
        ..opts(&kh)
    };
    let mut s = connect(vec![trusting(hop(port, Some("secret")), &fp)], o)
        .await
        .unwrap();
    let notes = read_until(&mut s.output, &format!("-L 127.0.0.1:{busy}")).await;
    assert!(
        notes.contains(&format!("-L 127.0.0.1:{local} -> 127.0.0.1:{echo}]")),
        "{notes}"
    );
    assert!(
        notes.contains(&format!("-R localhost:{remote} -> 127.0.0.1:{echo}]")),
        "{notes}"
    );
    let failed = notes.split(&format!("-L 127.0.0.1:{busy}")).nth(1).unwrap();
    assert!(
        failed.starts_with(&format!(" -> 127.0.0.1:{echo} ")),
        "{notes}"
    );
    ping(local).await;
    ping(remote).await;
    // -L has no limit of its own: many held at once are all served.
    let mut held = Vec::new();
    for _ in 0..150 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut c = tokio::net::TcpStream::connect(("127.0.0.1", local))
            .await
            .unwrap();
        c.write_all(b"ping").await.unwrap();
        let mut back = [0; 4];
        let read = c.read_exact(&mut back);
        tokio::time::timeout(Duration::from_secs(5), read)
            .await
            .expect("served")
            .unwrap();
        held.push(c);
    }
    drop(held);
    let refused = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(r) = *FOREIGN_REFUSED.lock().unwrap() {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the server's own channel was never answered");
    assert!(
        refused,
        "a forwarded-tcpip channel for a port not asked for must be refused"
    );

    // Closing the session stops listening here.
    s.input.close().await;
    drop(s);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", local))
            .await
            .is_err()
    );
}

/// A connection through the forward that has answered; for `-D`, asked to go to `echo`.
async fn held(port: u16, socks: Option<u16>) -> tokio::net::TcpStream {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut c = match socks {
        Some(echo) => {
            let (c, code) = socks_connect(port, &[1, 127, 0, 0, 1], echo).await;
            assert_eq!(code, 0);
            c
        }
        None => tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap(),
    };
    c.write_all(b"ping").await.unwrap();
    let mut back = [0; 4];
    tokio::time::timeout(Duration::from_secs(5), c.read_exact(&mut back))
        .await
        .expect("no answer through the forward")
        .unwrap();
    c
}

async fn refused_here(port: u16) -> bool {
    tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err()
}

fn states(s: &Session) -> Vec<(bool, bool)> {
    let rules = s.input.tunnels().list();
    rules.iter().map(|t| (t.on, t.error.is_some())).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn forwards_are_turned_off_and_on_again_and_end_with_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let key = host_key("host_a");
    let port = server(key.clone()).await;
    learn_known_hosts_path("127.0.0.1", port, key.public_key(), &kh).unwrap();
    let echo = echo_server().await;
    let (local, remote, other, socks) = (free_port(), free_port(), free_port(), free_port());
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = taken.local_addr().unwrap().port();
    let rule = |remote, bind_port, target: bool| Forward {
        remote,
        bind: None,
        bind_port,
        target: target.then(|| ("127.0.0.1".into(), echo)),
    };
    let o = Options {
        forwards: vec![
            rule(false, local, true),
            rule(true, remote, true),
            rule(false, socks, false),
            rule(true, other, true),
            rule(false, busy, true),
        ],
        ask: None,
        ..opts(&kh)
    };
    let mut s = connect(vec![hop(port, Some("secret"))], o).await.unwrap();
    read_until(&mut s.output, &format!("-L 127.0.0.1:{busy}")).await;
    let on = (true, false);
    let off = (false, false);
    let failed = (false, true);
    assert_eq!(states(&s), [on, on, on, on, failed]);

    let kept = held(other, None).await;
    for (at, listening, through) in [(0, local, None), (1, remote, None), (2, socks, Some(echo))] {
        let mut open = held(listening, through).await;
        // Twice each way: the second time changes nothing.
        s.input.set_tunnel(at, false).await;
        s.input.set_tunnel(at, false).await;
        assert_eq!(states(&s)[at], off, "rule {at}");
        closed(&mut open).await;
        assert!(refused_here(listening).await, "rule {at} still listens");
        s.input.set_tunnel(at, true).await;
        s.input.set_tunnel(at, true).await;
        assert_eq!(states(&s)[at], on, "rule {at}");
        drop(held(listening, through).await);
    }
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut kept = kept;
        kept.write_all(b"ping").await.unwrap();
        let mut back = [0; 4];
        kept.read_exact(&mut back)
            .await
            .expect("another -R rule's connection ended");
    }

    // A port in use is the rule's error only; it works once the port is free.
    s.input.set_tunnel(4, true).await;
    assert_eq!(states(&s)[4], failed);
    s.input.send(b"still here\n").await.unwrap();
    read_until(&mut s.output, "still here").await;
    drop(taken);
    s.input.set_tunnel(4, true).await;
    assert_eq!(states(&s)[4], on);
    drop(held(busy, None).await);
    s.input.set_tunnel(99, true).await;

    let tunnels = s.input.tunnels();
    let late = s.input.set_tunnel(0, false);
    let again = s.input.set_tunnel(0, true);
    s.input.close().await;
    drop(s);
    late.await;
    again.await;
    assert!(tunnels.list().iter().all(|t| !t.on));
    tokio::time::sleep(Duration::from_millis(100)).await;
    for port in [local, socks, busy] {
        assert!(refused_here(port).await, "{port} still listens");
    }
}

/// Sends `bytes` to the proxy and returns all it answers until it closes the connection.
async fn socks_answer(port: u16, bytes: &[u8]) -> Vec<u8> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(bytes).await.unwrap();
    s.shutdown().await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut answer))
        .await
        .expect("the proxy did not close")
        .unwrap();
    answer
}

/// Greets the proxy and asks for CONNECT to `address` (type byte and address); returns the
/// connection and the reply code.
async fn socks_connect(port: u16, address: &[u8], to: u16) -> (tokio::net::TcpStream, u8) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(&[5, 2, 2, 0]).await.unwrap();
    let mut chosen = [0u8; 2];
    s.read_exact(&mut chosen).await.unwrap();
    assert_eq!(chosen, [5, 0]);
    let request = [&[5, 1, 0], address, &to.to_be_bytes()].concat();
    s.write_all(&request).await.unwrap();
    let mut reply = [0u8; 10];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut reply))
        .await
        .expect("no reply")
        .unwrap();
    (s, reply[1])
}

/// The proxy drops the connection (a clean end or a reset).
async fn closed(s: &mut tokio::net::TcpStream) {
    use tokio::io::AsyncReadExt;
    let read = tokio::time::timeout(Duration::from_secs(15), s.read(&mut [0u8; 8]))
        .await
        .expect("still open");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn socks_forward_connects_refuses_the_rest_and_ends_with_the_session() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let key = host_key("host_a");
    let port = server(key.clone()).await;
    learn_known_hosts_path("127.0.0.1", port, key.public_key(), &kh).unwrap();
    let echo = echo_server().await;
    let (socks, open) = (free_port(), free_port());
    let rule = |bind: Option<&str>, bind_port| Forward {
        remote: false,
        bind: bind.map(Into::into),
        bind_port,
        target: None,
    };
    let o = Options {
        forwards: vec![rule(None, socks), rule(Some("0.0.0.0"), open)],
        ask: None,
        ..opts(&kh)
    };
    let mut session = connect(vec![hop(port, Some("secret"))], o).await.unwrap();
    let notes = read_until(&mut session.output, &format!("-D 0.0.0.0:{open} ")).await;
    assert!(notes.contains(&format!("-D 127.0.0.1:{socks}]")), "{notes}");
    assert!(std::net::TcpStream::connect(("127.0.0.1", open)).is_err());

    // By name (resolved by the server), by IPv4 and by IPv6.
    let name = [&[3, 19], b"only-on-server.test".as_slice()].concat();
    let ipv4 = [1, 127, 0, 0, 1];
    let mut ipv6 = vec![4];
    ipv6.extend(
        "2001:db8::1"
            .parse::<std::net::Ipv6Addr>()
            .unwrap()
            .octets(),
    );
    let mut tunnels = Vec::new();
    for address in [name.as_slice(), &ipv4, &ipv6] {
        let (mut s, code) = socks_connect(socks, address, echo).await;
        assert_eq!(code, 0, "{address:?}");
        s.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        tunnels.push(s);
    }
    let (_, code) = socks_connect(socks, &ipv4, free_port()).await;
    assert_eq!(code, 1, "nothing listens there");

    let refused = |code: u8| vec![5, 0, 5, code, 0, 1, 0, 0, 0, 0, 0, 0];
    let ask = |request: &[u8]| [&[5, 1, 0], request].concat();
    // BIND, UDP ASSOCIATE, an unknown address type, an empty name, a control character, port 0.
    for (request, code) in [
        (&[5, 2, 0, 1, 127, 0, 0, 1, 0, 80][..], 7),
        (&[5, 3, 0, 1, 127, 0, 0, 1, 0, 80], 7),
        (&[5, 1, 0, 9], 8),
        (&[5, 1, 0, 3, 0, 0, 80], 1),
        (&[5, 1, 0, 3, 2, b'a', 0, 0, 80], 1),
        (&[5, 1, 0, 1, 127, 0, 0, 1, 0, 0], 1),
    ] {
        assert_eq!(
            socks_answer(socks, &ask(request)).await,
            refused(code),
            "{request:?}"
        );
    }
    assert_eq!(socks_answer(socks, &[5, 1, 2]).await, [5, 0xff]);
    assert_eq!(socks_answer(socks, &[5, 0]).await, [5, 0xff]);
    // Not SOCKS5, and input cut short at every stage.
    assert_eq!(socks_answer(socks, &[4, 1]).await, []);
    assert_eq!(socks_answer(socks, &[]).await, []);
    assert_eq!(socks_answer(socks, &[5]).await, []);
    assert_eq!(socks_answer(socks, &[5, 2, 0]).await, []);
    assert_eq!(socks_answer(socks, &ask(&[5, 1])).await, [5, 0]);
    assert_eq!(
        socks_answer(socks, &ask(&[5, 1, 0, 3, 200, b'a'])).await,
        [5, 0]
    );

    // A client that says nothing is dropped.
    let mut silent = tokio::net::TcpStream::connect(("127.0.0.1", socks))
        .await
        .unwrap();
    closed(&mut silent).await;

    // A half-done greeting, left open until the session closes.
    let mut half = tokio::net::TcpStream::connect(("127.0.0.1", socks))
        .await
        .unwrap();
    half.write_all(&[5]).await.unwrap();

    // Over the limit: closed at once. Linux only: macOS allows 256 descriptors by default.
    if cfg!(target_os = "linux") {
        let mut waiting = Vec::new();
        for _ in 0..ssh::MAX_SOCKS - tunnels.len() - 1 {
            waiting.push(
                tokio::net::TcpStream::connect(("127.0.0.1", socks))
                    .await
                    .unwrap(),
            );
        }
        let mut extra = tokio::net::TcpStream::connect(("127.0.0.1", socks))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), closed(&mut extra))
            .await
            .expect("over the limit, yet kept");
    }

    // Closing the session ends open tunnels, half-done greetings and the listener.
    session.input.close().await;
    drop(session);
    // Well within the greeting's own time limit.
    tokio::time::timeout(Duration::from_secs(3), async {
        closed(&mut half).await;
        for mut s in tunnels {
            closed(&mut s).await;
        }
    })
    .await
    .expect("still open after the session closed");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", socks))
            .await
            .is_err()
    );
}

/// Linux only: macOS allows 256 descriptors by default.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn remote_forward_refuses_over_the_limit_until_one_ends() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;
    let echo = echo_server().await;
    let fp = match connect(vec![hop(port, Some("secret"))], opts(&kh)).await {
        Err(HopError {
            error: Error::UnknownHostKey { fingerprint, .. },
            ..
        }) => fingerprint,
        _ => panic!("first use asks for the key"),
    };
    let remote = free_port();
    let o = Options {
        forwards: vec![Forward {
            remote: true,
            bind: None,
            bind_port: remote,
            target: Some(("127.0.0.1".into(), echo)),
        }],
        ask: None,
        ..opts(&kh)
    };
    let mut s = connect(vec![trusting(hop(port, Some("secret")), &fp)], o)
        .await
        .unwrap();
    read_until(&mut s.output, "-R localhost").await;

    // A connection that answers, or `None`: closed.
    let open = || async move {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", remote))
            .await
            .unwrap();
        let mut buf = [0u8; 4];
        let talk = async {
            s.write_all(b"ping").await?;
            s.read_exact(&mut buf).await
        };
        let answered = tokio::time::timeout(Duration::from_secs(5), talk)
            .await
            .expect("neither answered nor closed");
        answered.is_ok().then_some(s)
    };
    let mut held = Vec::new();
    for _ in 0..ssh::MAX_REMOTE {
        held.push(open().await.expect("within the limit"));
    }
    assert!(open().await.is_none(), "over the limit, yet served");
    held.pop();
    tokio::time::timeout(Duration::from_secs(5), async {
        while open().await.is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the place was not given back");
}

/// Linux only: whether the socket at this end is still held is read from `/proc`.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn remote_forward_connections_end_with_the_session() {
    use tokio::io::AsyncReadExt;
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = server(host_key("host_a")).await;
    // What `-R` leads to: it says nothing and never closes.
    let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = target.local_addr().unwrap().port();
    let fp = match connect(vec![hop(port, Some("secret"))], opts(&kh)).await {
        Err(HopError {
            error: Error::UnknownHostKey { fingerprint, .. },
            ..
        }) => fingerprint,
        _ => panic!("first use asks for the key"),
    };
    let remote = free_port();
    let o = Options {
        forwards: vec![Forward {
            remote: true,
            bind: None,
            bind_port: remote,
            target: Some(("127.0.0.1".into(), to)),
        }],
        ask: None,
        ..opts(&kh)
    };
    let mut s = connect(vec![trusting(hop(port, Some("secret")), &fp)], o)
        .await
        .unwrap();
    read_until(&mut s.output, "-R localhost").await;
    let _far = tokio::net::TcpStream::connect(("127.0.0.1", remote))
        .await
        .unwrap();
    let (mut near, from) = tokio::time::timeout(Duration::from_secs(5), target.accept())
        .await
        .expect("not forwarded")
        .unwrap();
    // The forward's own socket has an inode until it is closed, not only shut down.
    let row = format!("0100007F:{:04X} 0100007F:{to:04X} ", from.port());
    let held = || {
        std::fs::read_to_string("/proc/net/tcp")
            .unwrap()
            .lines()
            .any(|l| l.contains(&row) && l.split_whitespace().nth(9) != Some("0"))
    };
    assert!(held());
    s.input.close().await;
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        assert_eq!(near.read(&mut [0; 1]).await.unwrap_or(0), 0);
        while held() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    ended.await.expect("the forward kept its socket");
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_answers_within_its_limits_and_the_shell_stays() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let key = host_key("host_a");
    let port = server(key.clone()).await;
    learn_known_hosts_path("127.0.0.1", port, key.public_key(), &kh).unwrap();
    let mut session = connect(vec![hop(port, Some("secret"))], opts(&kh))
        .await
        .unwrap();
    let limit = Duration::from_millis(500);
    let run = |c: &str| session.input.exec(c.into(), None, 64, limit);
    assert_eq!(run("say").await.unwrap().out, b"/srv\n");
    assert_eq!(run("no").await, Err(ExecError::Refused));
    let refused = session
        .input
        .exec("no".into(), Some(b"x".to_vec()), 64, limit);
    assert_eq!(refused.await, Err(ExecError::Refused), "with stdin too");
    assert_eq!(run("much").await, Err(ExecError::TooLarge));
    assert_eq!(run("hang").await, Err(ExecError::Timeout));
    // Stdin, the argument in the command, stderr (cut) and the exit code.
    let stdin = Some(b"{\nx\n}".to_vec());
    let ran = session
        .input
        .exec("echo -- row1".into(), stdin, 64, limit)
        .await
        .unwrap();
    assert_eq!(ran.out, b"echo -- row1|{\nx\n}");
    assert_eq!(ran.err, vec![b'e'; ssh::MAX_STDERR]);
    assert_eq!(ran.status, Some(3));
    session.input.send(b"still here").await.unwrap();
    read_until(&mut session.output, "still here").await;
}

/// 2001-09-09 and 2033-05-18: comfortably before and after any test run.
const PAST: u64 = 1_000_000_000;
const FUTURE: u64 = 2_000_000_000;

/// A certificate for `subject` signed by the CA `ca`; `change` adjusts it before signing.
fn certificate(
    subject: &str,
    ca: &str,
    kind: CertType,
    principals: &[&str],
    valid: (u64, u64),
    change: impl FnOnce(&mut Builder),
) -> Certificate {
    let subject = decode_secret_key(
        &std::fs::read_to_string(fixture(subject)).unwrap(),
        Some("haslo-klucza"),
    )
    .unwrap();
    let mut b = Builder::new([7; 32], subject.public_key(), valid.0, valid.1).unwrap();
    b.cert_type(kind).unwrap();
    for p in principals {
        b.valid_principal(*p).unwrap();
    }
    if principals.is_empty() {
        b.all_principals_valid().unwrap();
    }
    change(&mut b);
    b.sign(&host_key(ca)).unwrap()
}

fn user_certificate(subject: &str, valid: (u64, u64)) -> Certificate {
    certificate(subject, "host_c", CertType::User, &["admin"], valid, |_| {})
}

fn write_cert(path: &std::path::Path, cert: &Certificate) {
    std::fs::write(path, format!("{}\n", cert.to_openssh().unwrap())).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_certificate_is_offered_before_the_key_and_a_bad_one_is_not() {
    let port = server(host_key("host_a")).await;
    let fp = host_key("host_a")
        .public_key()
        .fingerprint(Default::default())
        .to_string();
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let key = dir.path().join("id");
    let beside = dir.path().join("id-cert.pub");
    std::fs::copy(fixture("client_ed25519"), &key).unwrap();
    let with = |cert: Cert| {
        let mut h = trusting(hop(port, None), &fp);
        h.key = Some(KeyFile {
            path: key.clone(),
            passphrase: None,
        });
        h.cert = cert;
        h
    };
    let until = |cert: Cert| {
        let h = with(cert);
        let o = opts(&kh);
        async move { connect(vec![h], o).await.map(|s| s.cert_valid_until) }
    };

    assert_eq!(until(Cert::Detect).await, Ok(None), "no certificate there");
    write_cert(&beside, &user_certificate("client_ed25519", (PAST, FUTURE)));
    assert_eq!(until(Cert::Detect).await, Ok(Some(FUTURE)));
    assert_eq!(until(Cert::File(beside.clone())).await, Ok(Some(FUTURE)));
    assert_eq!(until(Cert::Off).await, Ok(None), "not approved: plain key");
    let info = cert_info(Some(&key), &Cert::Detect).unwrap();
    assert_eq!(
        (info.state, info.valid_until),
        (CertState::Ok, Some(FUTURE))
    );

    // The same beside the default key.
    let mut h = trusting(hop(port, None), &fp);
    h.default_key = Some(key.clone());
    h.cert = Cert::Detect;
    let s = connect(vec![h], opts(&kh)).await.unwrap();
    assert_eq!(s.cert_valid_until, Some(FUTURE));

    // Expired: not sent, the key alone still logs in.
    write_cert(
        &beside,
        &user_certificate("client_ed25519", (PAST, PAST + 1)),
    );
    assert_eq!(until(Cert::Detect).await, Ok(None));
    assert_eq!(until(Cert::File(beside.clone())).await, Ok(None));
    let info = cert_info(Some(&key), &Cert::Detect).unwrap();
    assert_eq!(info.state, CertState::Expired);

    // Somebody else's key: a named file is an error, a found one is skipped.
    write_cert(&beside, &user_certificate("client_rsa", (PAST, FUTURE)));
    assert_eq!(until(Cert::Detect).await, Ok(None));
    assert!(matches!(
        until(Cert::File(beside.clone())).await,
        Err(HopError {
            hop: 0,
            error: Error::KeyFile(_)
        })
    ));
    let info = cert_info(Some(&key), &Cert::Detect).unwrap();
    assert_eq!(info.state, CertState::Mismatch);
    let missing = Cert::File(dir.path().join("missing"));
    assert!(until(missing.clone()).await.is_err());
    let info = cert_info(Some(&key), &missing).unwrap();
    assert_eq!(info.state, CertState::Unreadable);
    assert_eq!(cert_info(Some(&key), &Cert::Off), None);

    // An encrypted key still shows whose certificate it is.
    let enc = fixture("client_ed25519_enc");
    let info = cert_info(Some(&enc), &Cert::File(beside.clone())).unwrap();
    assert_eq!(info.state, CertState::Mismatch);

    // The reason an expired certificate was not sent reaches the failed login.
    std::fs::copy(fixture("client_rsa"), &key).unwrap();
    write_cert(&beside, &user_certificate("client_rsa", (PAST, PAST + 1)));
    match until(Cert::Detect).await {
        Err(HopError {
            error: Error::AuthFailed { note: Some(n), .. },
            ..
        }) => assert!(n.contains("2001-09-09"), "{n}"),
        other => panic!("expected a failed login with a note, got {other:?}"),
    }

    // RSA: signed as rsa-sha2; the plain key is not accepted here, so the certificate did it.
    write_cert(&beside, &user_certificate("client_rsa", (PAST, FUTURE)));
    assert_eq!(until(Cert::Detect).await, Ok(Some(FUTURE)));
}

fn host_certificate(
    principals: &[&str],
    valid: (u64, u64),
    change: impl FnOnce(&mut Builder),
) -> Certificate {
    certificate(
        "host_b",
        "host_c",
        CertType::Host,
        principals,
        valid,
        change,
    )
}

async fn cert_server(cert: Certificate) -> u16 {
    let mut config = server::Config::default();
    config.keys = vec![host_key("host_b")];
    config.certificates = vec![cert];
    serve(config, false).await
}

fn public(name: &str) -> String {
    host_key(name).public_key().to_openssh().unwrap()
}

/// Why the server's certificate was refused, even with its key's fingerprint trusted; the
/// app's known_hosts must stay as it was.
async fn refused(cert: Certificate, lines: &str) -> String {
    let port = cert_server(cert).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    std::fs::write(&kh, lines).unwrap();
    let fp = host_key("host_b")
        .public_key()
        .fingerprint(Default::default())
        .to_string();
    let result = connect(vec![trusting(hop(port, Some("secret")), &fp)], opts(&kh)).await;
    assert_eq!(std::fs::read_to_string(&kh).unwrap(), lines);
    match result {
        Err(HopError {
            error: Error::Protocol(why),
            ..
        }) => why,
        other => panic!("expected a refusal, got {:?}", other.err()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_certificate_of_a_trusted_ca_needs_no_first_use_question() {
    let port = cert_server(host_certificate(&["127.0.0.1"], (PAST, FUTURE), |_| {})).await;
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let user = dir.path().join("user_known_hosts");
    let fp = host_key("host_b")
        .public_key()
        .fingerprint(Default::default())
        .to_string();
    let go = |user_file: bool| {
        let mut h = hop(port, Some("secret"));
        h.user_known_hosts = user_file.then(|| user.clone());
        connect(vec![h], opts(&kh))
    };

    // No CA trusted: the plain key, as for any server.
    assert_eq!(go(false).await.err(), err(0, unknown(fp.clone())));
    // The CA only in the user's file: counts only when the host allows that file.
    std::fs::write(
        &user,
        format!("@cert-authority 127.0.0.1 {}\n", public("host_c")),
    )
    .unwrap();
    assert_eq!(go(false).await.err(), err(0, unknown(fp.clone())));
    go(true).await.expect("trusted through the user's file");
    assert!(!kh.exists(), "a certificate is not pinned");

    known_hosts::add_authority(&kh, "127.0.0.?", &public("host_c")).unwrap();
    go(false).await.expect("trusted through the app's file");

    // A CA is trusted, but the server has no certificate: the plain key path.
    let plain = server(host_key("host_b")).await;
    let r = connect(vec![hop(plain, Some("secret"))], opts(&kh)).await;
    assert_eq!(r.err(), err(0, unknown(fp)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_host_certificate_is_refused_and_never_asked_about() {
    let ca = format!("@cert-authority 127.0.0.1 {}\n", public("host_c"));
    let good = || host_certificate(&["127.0.0.1"], (PAST, FUTURE), |_| {});
    let other = format!("@cert-authority 127.0.0.1 {}\n", public("host_a"));
    assert!(refused(good(), &other).await.contains("CA"));
    // The tests run with the default (Polish or English) texts; match either.
    let says = |why: String, pl: &str, en: &str| {
        assert!(why.contains(pl) || why.contains(en), "{why}");
    };
    let why = refused(
        host_certificate(&["other.example"], (PAST, FUTURE), |_| {}),
        &ca,
    );
    says(why.await, "innej nazwy", "another name");
    let why = refused(host_certificate(&[], (PAST, FUTURE), |_| {}), &ca);
    says(why.await, "innej nazwy", "another name");
    let why = refused(
        host_certificate(&["127.0.0.1"], (PAST, PAST + 1), |_| {}),
        &ca,
    );
    says(why.await, "wygasł", "expired");
    let critical = host_certificate(&["127.0.0.1"], (PAST, FUTURE), |b| {
        b.critical_option("force-command", "x").unwrap();
    });
    says(
        refused(critical, &ca).await,
        "krytyczne",
        "critical options",
    );
    for revoked in ["host_b", "host_c"] {
        let lines = format!("{ca}@revoked 127.0.0.1 {}\n", public(revoked));
        let why = refused(good(), &lines).await;
        // The line names the server without its (random) port.
        assert!(why.contains("@revoked"), "{why}");
    }
    let sha1 = Certificate::from_openssh(include_str!("fixtures/host_b_sha1-cert.pub").trim());
    let lines = format!(
        "@cert-authority 127.0.0.1 {}",
        include_str!("fixtures/ca_rsa.pub")
    );
    assert!(refused(sha1.unwrap(), &lines).await.contains("SHA-1"));
    // A damaged CA line refuses the connect instead of falling back to a first-use prompt.
    let why = refused(good(), "@cert-authority 127.0.0.1 ssh-ed25519 damaged\n").await;
    assert!(why.starts_with("known_hosts:"), "{why}");
}

/// Without a ticket or a server that knows Kerberos: the next method, and the password only
/// where the hop allows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_kerberos_sign_in_falls_back_only_when_allowed() {
    let port = server(host_key("host_a")).await;
    let fp = host_key("host_a")
        .public_key()
        .fingerprint(Default::default())
        .to_string();
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let with = |password: &str, fallback| {
        let mut h = trusting(hop(port, Some(password)), &fp);
        h.kerberos = Some(ssh::Kerberos {
            realm: None,
            name: Some("server.nowhere.invalid".into()),
            delegate: false,
            fallback,
        });
        h
    };

    let s = connect(vec![with("secret", true)], opts(&kh))
        .await
        .expect("the password logs in");
    assert_eq!(s.password_used, [true]);
    let Some(HopError {
        error: Error::AuthFailed { note: Some(n), .. },
        ..
    }) = connect(vec![with("wrong", true)], opts(&kh)).await.err()
    else {
        panic!("a failed login with the reason");
    };
    assert!(n.contains("Kerberos"), "{n}");
    // The right password, never sent.
    let refused = connect(vec![with("secret", false)], opts(&kh)).await.err();
    assert!(
        matches!(&refused, Some(HopError { error: Error::Kerberos(n), .. }) if n.contains("Kerberos")),
        "{refused:?}"
    );
    // Nor is a key the server takes.
    let mut h = with("secret", false);
    h.key = Some(KeyFile {
        path: fixture("client_ed25519"),
        passphrase: None,
    });
    let refused = connect(vec![h], opts(&kh)).await.err();
    assert!(
        matches!(
            &refused,
            Some(HopError {
                error: Error::Kerberos(_),
                ..
            })
        ),
        "{refused:?}"
    );

    // A named certificate with no key to go with is told about, not silently left out.
    let file = dir.path().join("other-cert.pub");
    write_cert(&file, &user_certificate("client_rsa", (PAST, FUTURE)));
    let mut h = trusting(hop(port, Some("wrong")), &fp);
    h.cert = Cert::File(file);
    let Some(HopError {
        error: Error::AuthFailed { note: Some(n), .. },
        ..
    }) = connect(vec![h], opts(&kh)).await.err()
    else {
        panic!("a failed login with the reason");
    };
    assert!(n.contains("certif") || n.contains("certyf"), "{n}");
}

// Keyboard-interactive questions: one-time codes, partial success, a forced password change.

type Seen = Arc<std::sync::Mutex<Vec<ssh::Question>>>;

/// Answers each round with the next of `rounds` (`None`: gives up), after `wait`.
fn answering(seen: &Seen, rounds: &[Option<&[&str]>], wait: Duration) -> ssh::Ask {
    let seen = seen.clone();
    let rounds: std::collections::VecDeque<Option<Vec<String>>> = rounds
        .iter()
        .map(|r| r.map(|r| r.iter().map(|a| a.to_string()).collect()))
        .collect();
    let rounds = std::sync::Mutex::new(rounds);
    Arc::new(move |q| {
        seen.lock().unwrap().push(q);
        let answer = rounds.lock().unwrap().pop_front().flatten();
        Box::pin(async move {
            tokio::time::sleep(wait).await;
            answer.map(|a| a.into_iter().map(Zeroizing::new).collect())
        })
    })
}

/// Trusts the server's key, then connects with `ask`.
async fn connect_asking(mut h: Hop, ask: ssh::Ask, timeout: Duration) -> Result<Session, HopError> {
    let dir = tempfile::tempdir().unwrap();
    h.trust = Some(
        host_key("host_a")
            .public_key()
            .fingerprint(Default::default())
            .to_string(),
    );
    let mut o = opts(&dir.path().join("known_hosts"));
    o.ask = Some(ask);
    o.timeout = timeout;
    ssh::connect(&[h], &o).await
}

const LONG: Duration = Duration::from_secs(15);

#[tokio::test(flavor = "multi_thread")]
async fn a_code_after_the_password_is_asked_and_the_password_is_not_sent_to_it() {
    let port = server_mfa(Mfa::PasswordThenCode).await;
    let seen = Seen::default();
    let ask = answering(&seen, &[Some(&["123456"])], Duration::ZERO);
    let s = connect_asking(hop(port, Some("secret")), ask, LONG)
        .await
        .unwrap();
    assert_eq!(s.password_used, [true]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].prompts[0].text, "Verification code:");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_after_a_key_is_asked_and_the_wait_is_not_a_timeout() {
    let port = server_mfa(Mfa::KeyThenCode).await;
    let seen = Seen::default();
    let ask = answering(&seen, &[Some(&["123456"])], Duration::from_millis(2500));
    let h = with_key(hop(port, None), "client_ed25519", None);
    let s = connect_asking(h, ask, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(s.password_used, [false]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].prompts[0].echo);
}

#[tokio::test(flavor = "multi_thread")]
async fn giving_up_on_a_question_cancels_and_a_wrong_code_fails() {
    let port = server_mfa(Mfa::PasswordThenCode).await;
    let ask = answering(&Seen::default(), &[None], Duration::ZERO);
    let r = connect_asking(hop(port, Some("secret")), ask, LONG).await;
    assert_eq!(r.err().map(|e| e.error), Some(Error::Cancelled));
    // A wrong code is not a wrong password: no password window for it.
    let ask = answering(&Seen::default(), &[Some(&["0"])], Duration::ZERO);
    let r = connect_asking(hop(port, Some("secret")), ask, LONG).await;
    assert_eq!(r.err().map(|e| e.error), Some(Error::Refused));
    let port = server_mfa(Mfa::KeyThenCode).await;
    let ask = answering(&Seen::default(), &[Some(&["0"])], Duration::ZERO);
    let h = with_key(hop(port, None), "client_ed25519", None);
    let r = connect_asking(h, ask, LONG).await;
    assert_eq!(r.err().map(|e| e.error), Some(Error::Refused));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_accepted_password_is_not_sent_again_to_the_second_step() {
    let port = server_mfa(Mfa::PasswordThenPassword).await;
    let seen = Seen::default();
    let ask = answering(&seen, &[Some(&["123456"])], Duration::ZERO);
    connect_asking(hop(port, Some("secret")), ask, LONG)
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].prompts[0].text, "Password:");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forced_password_change_is_asked_and_the_old_password_is_not_kept() {
    let port = server_mfa(Mfa::Change).await;
    let seen = Seen::default();
    let rounds: &[Option<&[&str]>] = &[Some(&["secret"]), Some(&["n3w-pass", "n3w-pass"])];
    let ask = answering(&seen, rounds, Duration::ZERO);
    let s = connect_asking(hop(port, Some("secret")), ask, LONG)
        .await
        .unwrap();
    assert_eq!(s.password_used, [false]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].prompts[0].text, "Current password:");
    // Control and direction characters are gone; the message of the empty round is kept.
    assert_eq!(seen[0].instructions, "Change your password[31m now.");
    assert_eq!(seen[1].prompts.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_stored_password_its_prompt_is_left_to_the_login_window() {
    let port = server_mfa(Mfa::Change).await;
    let seen = Seen::default();
    let r = connect_asking(hop(port, None), answering(&seen, &[], Duration::ZERO), LONG).await;
    assert!(matches!(
        r.err().map(|e| e.error),
        Some(Error::AuthFailed {
            tried_password: false,
            ..
        })
    ));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_jump_hosts_question_names_its_hop() {
    let bastion = server_mfa(Mfa::PasswordThenCode).await;
    let target = server(host_key("host_b")).await;
    let dir = tempfile::tempdir().unwrap();
    let print = |k: &str| {
        host_key(k)
            .public_key()
            .fingerprint(Default::default())
            .to_string()
    };
    let hops = [
        trusting(hop(bastion, Some("secret")), &print("host_a")),
        trusting(hop(target, Some("secret")), &print("host_b")),
    ];
    let seen = Seen::default();
    let mut o = opts(&dir.path().join("known_hosts"));
    o.ask = Some(answering(&seen, &[Some(&["123456"])], Duration::ZERO));
    let s = ssh::connect(&hops, &o).await.unwrap();
    assert_eq!(s.password_used, [true, true]);
    assert_eq!(seen.lock().unwrap()[0].hop, 0);
}
