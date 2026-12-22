//! CredSSP with Kerberos, for a host where the user turned it on. The KDC is asked by this
//! module's own client: TCP only, with a size and a time limit (the one in sspi takes as much
//! as the KDC announces and has neither).

use std::time::Duration;

use ironrdp_connector::credssp::{CredsspAuth, CredsspSequence, KerberosConfig};
use ironrdp_connector::sspi::credssp::{ClientState, TsRequest};
use ironrdp_connector::sspi::generator::{GeneratorState, NetworkRequest};
use ironrdp_connector::sspi::network_client::NetworkProtocol;
use ironrdp_connector::sspi::{Error as SspiError, ErrorKind};
use ironrdp_connector::{
    ClientConnector, ConnectorError, ConnectorErrorKind, ConnectorResult, Credentials, ServerName,
};
use ironrdp_core::WriteBuf;
use ironrdp_tokio::{FramedRead, FramedWrite};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Largest answer taken from a KDC (a ticket with a big Windows PAC is some tens of KB).
const MAX_REPLY: usize = 1024 * 1024;

/// Longest wait for one KDC: the NTLM attempt after it needs time too.
const KDC_WAIT: Duration = Duration::from_secs(10);

/// Why there is no signed-in server.
#[derive(Debug)]
pub enum Refusal {
    /// The KDC cannot be reached or does not know the server, and the host allows NTLM.
    NtlmInstead,
    Failed(String),
}

// Not worded like a failed login ([`rdp_proto::is_auth_failure`]): the app would drop the
// password and ask again forever.
const NO_KDC: [&str; 2] = [
    "nie można połączyć z KDC (Kerberos)",
    "cannot reach the KDC (Kerberos)",
];
const UNKNOWN_SERVER: [&str; 2] = [
    "KDC nie zna tego serwera (Kerberos); sprawdź nazwę serwera w Kerberos",
    "the KDC does not know this server (Kerberos); check the server's Kerberos name",
];
const CLOCK: [&str; 2] = [
    "zegar tego komputera różni się od zegara KDC (Kerberos)",
    "this computer's clock differs from the KDC's (Kerberos)",
];
const WRONG_DOMAIN: [&str; 2] = [
    "KDC nie obsługuje tej domeny (Kerberos)",
    "the KDC does not serve this domain (Kerberos)",
];
const NOT_TCP: [&str; 2] = [
    "KDC przez UDP lub HTTP nie jest obsługiwany (Kerberos)",
    "a KDC over UDP or HTTP is not supported (Kerberos)",
];

fn words(pair: [&'static str; 2]) -> String {
    pair[usize::from(lang::is_en())].into()
}

/// The KDC client and what happened to it.
struct Kdc {
    wait: Duration,
    /// Something was sent, or at least tried.
    asked: bool,
    /// The last request got no answer.
    down: bool,
    /// A KDC that is not reached over TCP was left out.
    not_tcp: bool,
}

impl Kdc {
    fn new(wait: Duration) -> Self {
        Self {
            wait,
            asked: false,
            down: false,
            not_tcp: false,
        }
    }

    async fn send(&mut self, request: &NetworkRequest) -> Result<Vec<u8>, SspiError> {
        let unreachable =
            |e: &dyn std::fmt::Display| SspiError::new(ErrorKind::NoAuthenticatingAuthority, e);
        if request.protocol != NetworkProtocol::Tcp {
            self.not_tcp = true;
            return Err(unreachable(&"not TCP"));
        }
        self.asked = true;
        self.down = true;
        let host = request.url.host_str().unwrap_or_default();
        let address = (
            host.trim_start_matches('[').trim_end_matches(']'),
            request.url.port().unwrap_or(88),
        );
        let reply = tokio::time::timeout(self.wait, ask(address, &request.data))
            .await
            .map_err(|_| unreachable(&"timed out"))?
            .map_err(|e| unreachable(&e))?;
        self.down = false;
        Ok(reply)
    }
}

/// One message over TCP (RFC 4120 7.2.2). `data` and the reply carry their 4-byte length.
async fn ask(address: (&str, u16), data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut stream = tokio::net::TcpStream::connect(address).await?;
    stream.write_all(data).await?;
    let mut length = [0; 4];
    stream.read_exact(&mut length).await?;
    let size = u32::from_be_bytes(length) as usize;
    if size > MAX_REPLY {
        return Err(std::io::Error::other("the reply is too large"));
    }
    let mut reply = vec![0; 4 + size];
    reply[..4].copy_from_slice(&length);
    stream.read_exact(&mut reply[4..]).await?;
    Ok(reply)
}

/// The user name and domain Kerberos signs in with; `realm` is the host's Kerberos domain.
fn identity<'a>(
    user: &'a str,
    domain: Option<&'a str>,
    realm: Option<&'a str>,
) -> (&'a str, Option<&'a str>) {
    let Some(realm) = realm else {
        return (user, domain);
    };
    if domain.is_some_and(|d| !d.is_empty()) {
        return (user, Some(realm));
    }
    match user.rsplit_once('@') {
        // `user@REALM`: a KDC that is not Windows does not know it as one name.
        Some((name, suffix)) if suffix.eq_ignore_ascii_case(realm) => (name, Some(realm)),
        // A principal name of another domain stays whole.
        Some(_) => (user, None),
        None => (user, Some(realm)),
    }
}

/// `host[:port]` as a URL; a bare IPv6 address gets its brackets.
fn kdc_url(kdc: &str) -> String {
    if !kdc.starts_with('[') && kdc.matches(':').count() > 1 {
        format!("tcp://[{kdc}]")
    } else {
        format!("tcp://{kdc}")
    }
}

/// The CredSSP exchange of `connector`, which then only has the rest of RDP left.
pub async fn sign_in<S: FramedRead + FramedWrite>(
    framed: &mut ironrdp_tokio::Framed<S>,
    connector: &mut ClientConnector,
    options: &rdp_proto::Kerberos,
    c: &rdp_proto::Connect,
    server_public_key: Vec<u8>,
) -> Result<(), Refusal> {
    let failed = |e: ConnectorError| Refusal::Failed(e.to_string());
    let (user, domain) = identity(&c.username, c.domain.as_deref(), options.realm.as_deref());
    // One sign-in has one domain: with another one set for the host, NTLM must not get the
    // Kerberos one.
    let other_domain = options.fallback
        && c.domain
            .as_deref()
            .is_some_and(|d| !d.is_empty() && domain.is_none_or(|k| !k.eq_ignore_ascii_case(d)));
    connector.config.domain = domain.map(str::to_string);
    if let Credentials::UsernamePassword { username, .. } = &mut connector.config.credentials {
        *username = user.to_string();
    }
    let config =
        KerberosConfig::new_with_kdc_url(options.kdc.as_deref().map(kdc_url), "mugs".into())
            .map_err(failed)?;
    let auth = if options.fallback {
        CredsspAuth::Negotiate(Some(config))
    } else {
        CredsspAuth::Kerberos(Some(config))
    };
    let server = options.name.as_ref().unwrap_or(&c.server_name);
    let (mut sequence, first) = CredsspSequence::init_for_connector(
        connector,
        ServerName::new(server.clone()),
        server_public_key,
        auth,
    )
    .map_err(failed)?;
    let wait = Duration::from_secs(c.connect_timeout.clamp(5, 300).into()).min(KDC_WAIT);
    let mut kdc = Kdc::new(wait);
    let done = exchange(framed, &mut sequence, first, &mut kdc, other_domain)
        .await
        .map_err(|e| refusal(&e, &kdc, options.fallback))?;
    if !done {
        return Err(Refusal::NtlmInstead);
    }
    connector.complete_credssp(sequence).map_err(failed)
}

/// As `ironrdp_tokio::perform_credssp_with_context`, but a KDC that fails is told to sspi,
/// which then tries the next one. `no_ntlm`: stops with `false` before an NTLM message goes
/// (sspi takes NTLM by itself, or the server picks it).
async fn exchange<S: FramedRead + FramedWrite>(
    framed: &mut ironrdp_tokio::Framed<S>,
    sequence: &mut CredsspSequence,
    mut request: TsRequest,
    kdc: &mut Kdc,
    no_ntlm: bool,
) -> ConnectorResult<bool> {
    let mut buf = WriteBuf::new();
    loop {
        let state: ClientState = {
            let mut generator = sequence.process_ts_request(request);
            let mut state = generator.start();
            loop {
                match state {
                    GeneratorState::Suspended(to_kdc) => {
                        let reply = kdc.send(&to_kdc).await;
                        state = generator.resume(reply);
                    }
                    GeneratorState::Completed(done) => break done,
                }
            }
        }
        .map_err(|e| ConnectorError::new("CredSSP", ConnectorErrorKind::Credssp(e)))?;
        buf.clear();
        let written = sequence.handle_process_result(state, &mut buf)?;
        if let Some(length) = written.size() {
            if no_ntlm && buf[..length].windows(8).any(|w| w == b"NTLMSSP\0") {
                return Ok(false);
            }
            framed
                .write_all(&buf[..length])
                .await
                .map_err(|e| ironrdp_connector::custom_err!("write all", e))?;
        }
        let Some(hint) = sequence.next_pdu_hint() else {
            return Ok(true);
        };
        let pdu = framed
            .read_by_hint(hint)
            .await
            .map_err(|e| ironrdp_connector::custom_err!("read frame by hint", e))?;
        match sequence.decode_server_message(&pdu)? {
            Some(next) => request = next,
            None => return Ok(true),
        }
    }
}

/// What a failed exchange means. NTLM only when no KDC answered or the KDC does not know the
/// server: a wrong password has no code of its own, and a second try could lock the account.
fn refusal(error: &ConnectorError, kdc: &Kdc, fallback: bool) -> Refusal {
    let ConnectorErrorKind::Credssp(cause) = error.kind() else {
        return Refusal::Failed(error.to_string());
    };
    let unreachable =
        kdc.down || (!kdc.asked && cause.error_type == ErrorKind::NoAuthenticatingAuthority);
    // The KDC's own words may follow: only the start is sspi's.
    let unknown = cause
        .description
        .starts_with("server not found in Kerberos database");
    let message = if unreachable && kdc.not_tcp && !kdc.asked {
        NOT_TCP
    } else if unreachable {
        NO_KDC
    } else if unknown {
        UNKNOWN_SERVER
    } else if cause.error_type == ErrorKind::TimeSkew {
        return Refusal::Failed(words(CLOCK));
    } else if cause.error_type == ErrorKind::NoAuthenticatingAuthority {
        // It answered: a wrong realm or a referral that leads nowhere. Not a reason for NTLM.
        return Refusal::Failed(words(WRONG_DOMAIN));
    } else {
        return Refusal::Failed(error.to_string());
    };
    if fallback {
        Refusal::NtlmInstead
    } else {
        Refusal::Failed(words(message))
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "../../gss/tests/common/kdc.rs"]
mod test_kdc;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_realm_names_the_user_s_domain() {
        for (user, domain, realm, want) in [
            ("jan", Some("CORP"), None, ("jan", Some("CORP"))),
            (
                "jan",
                Some("CORP"),
                Some("CORP.PL"),
                ("jan", Some("CORP.PL")),
            ),
            ("jan", None, Some("CORP.PL"), ("jan", Some("CORP.PL"))),
            (
                "jan@corp.pl",
                None,
                Some("CORP.PL"),
                ("jan", Some("CORP.PL")),
            ),
            (
                "jan@other.pl",
                None,
                Some("CORP.PL"),
                ("jan@other.pl", None),
            ),
        ] {
            assert_eq!(identity(user, domain, realm), want);
        }
        assert_eq!(kdc_url("dc1:88"), "tcp://dc1:88");
        assert_eq!(kdc_url("fd00::1"), "tcp://[fd00::1]");
        assert_eq!(kdc_url("[fd00::1]:88"), "tcp://[fd00::1]:88");
    }

    /// sspi takes NTLM for an address by itself; no KDC needed.
    #[tokio::test]
    async fn no_ntlm_message_goes_with_another_domain() {
        for no_ntlm in [true, false] {
            let config =
                KerberosConfig::new_with_kdc_url(Some(kdc_url("127.0.0.1:1")), "mugs".into())
                    .unwrap();
            let (mut sequence, first) = CredsspSequence::init(
                Credentials::UsernamePassword {
                    username: "jan".into(),
                    password: "secret".into(),
                },
                Some("CORP.PL"),
                ironrdp_pdu::nego::SecurityProtocol::HYBRID,
                ServerName::new("127.0.0.1".to_string()),
                vec![7; 270],
                CredsspAuth::Negotiate(Some(config)),
            )
            .unwrap();
            let (here, mut there) = tokio::io::duplex(64 * 1024);
            let mut framed = ironrdp_tokio::TokioFramed::new(here);
            let mut kdc = Kdc::new(KDC_WAIT);
            let client = tokio::time::timeout(
                Duration::from_secs(2),
                exchange(&mut framed, &mut sequence, first, &mut kdc, no_ntlm),
            );
            let mut sent = Vec::new();
            let server = tokio::time::timeout(Duration::from_secs(1), async {
                let mut chunk = [0; 4096];
                let n = there.read(&mut chunk).await.unwrap();
                sent.extend_from_slice(&chunk[..n]);
                drop(there);
            });
            let (result, _) = tokio::join!(client, server);
            let found = sent.windows(8).any(|w| w == b"NTLMSSP\0");
            if no_ntlm {
                assert!(matches!(result, Ok(Ok(false))), "{result:?}");
                assert!(!found);
            } else {
                assert!(found, "the check looks for what is really sent");
            }
        }
    }

    #[test]
    fn what_is_not_a_wrong_password_does_not_read_like_one() {
        for message in [NO_KDC, UNKNOWN_SERVER, CLOCK, WRONG_DOMAIN, NOT_TCP]
            .into_iter()
            .flatten()
        {
            assert!(!rdp_proto::is_auth_failure(message), "{message}");
        }
    }

    #[test]
    fn a_kdc_that_answers_for_another_domain_is_not_a_reason_for_ntlm() {
        let cause = SspiError::new(ErrorKind::NoAuthenticatingAuthority, "wrong Realm");
        let error = ConnectorError::new("CredSSP", ConnectorErrorKind::Credssp(cause));
        let mut kdc = Kdc::new(KDC_WAIT);
        kdc.asked = true;
        let Refusal::Failed(message) = refusal(&error, &kdc, true) else {
            panic!("NTLM instead");
        };
        assert_eq!(message, words(WRONG_DOMAIN));
    }

    /// The client here, sspi's CredSSP server there, a real MIT KDC behind both.
    #[cfg(target_os = "linux")]
    mod with_kdc {
        use std::sync::{Arc, Mutex};

        use ironrdp_connector::sspi::credssp::{
            CredSspServer, CredentialsProxy, ServerMode, ServerState,
        };
        use ironrdp_connector::sspi::kerberos::{AuthenticatorsCache, ServerProperties};
        use ironrdp_connector::sspi::{
            AuthIdentity, CredentialsBuffers, KdcResolution, KerberosConfig as SspiKerberos,
            KerberosServerConfig, KeytabIdentity, NegotiateConfig, Username,
        };
        use ironrdp_pdu::nego::SecurityProtocol;
        use picky_krb::crypto::CipherSuite;

        use super::super::test_kdc::{Kdc as TestKdc, PASSWORD, REALM, free_port, tool};
        use super::*;

        const NAME: &str = "server.test.local";

        struct Accounts(AuthIdentity);

        impl CredentialsProxy for Accounts {
            type AuthenticationData = AuthIdentity;
            fn auth_data(&mut self) -> std::io::Result<Vec<AuthIdentity>> {
                // As Windows may name the account that asks for the user-to-user ticket.
                let name = self.0.username.account_name();
                let with = |username: Username| AuthIdentity {
                    username,
                    password: self.0.password.clone(),
                };
                Ok(vec![
                    self.0.clone(),
                    with(Username::parse(&format!("{name}@{REALM}")).unwrap()),
                    with(Username::new(name, None).unwrap()),
                ])
            }
            fn auth_data_by_user(&mut self, _: &Username) -> std::io::Result<AuthIdentity> {
                Ok(self.0.clone())
            }
        }

        /// The service's AES key from the keytab, as `klist -K` prints it.
        fn service_key(dir: &std::path::Path) -> Vec<u8> {
            let out = std::process::Command::new(tool("klist").unwrap())
                .args(["-ekK", "keytab"])
                .current_dir(dir)
                .output()
                .unwrap();
            let text = String::from_utf8(out.stdout).unwrap();
            let line = text
                .lines()
                .find(|l| l.contains("aes256-cts-hmac-sha1-96"))
                .unwrap();
            let hex = &line[line.rfind("(0x").unwrap() + 3..line.rfind(')').unwrap()];
            (0..hex.len() / 2)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
                .collect()
        }

        /// `name`: what the server calls itself, so that the KDC is the one to refuse it.
        fn server(
            key: Vec<u8>,
            port: u16,
            public_key: Vec<u8>,
            name: &str,
        ) -> CredSspServer<Accounts> {
            let properties = ServerProperties::new(
                &["TERMSRV", name],
                Some(CredentialsBuffers::Keytab(KeytabIdentity {
                    principal: Username::parse(&format!("{REALM}\\TERMSRV/{NAME}")).unwrap(),
                    key: key.clone().into(),
                    key_enctype: CipherSuite::Aes256CtsHmacSha196,
                })),
                Duration::from_secs(300),
                Some(key.into()),
                Arc::new(Mutex::new(AuthenticatorsCache::default())),
            )
            .unwrap();
            let kdc_url = format!("tcp://127.0.0.1:{port}").parse().unwrap();
            let kerberos = KerberosServerConfig {
                kerberos_config: SspiKerberos::new(
                    KdcResolution::KdcUrl(Some(kdc_url)),
                    "srv".into(),
                ),
                server_properties: properties,
            };
            let identity = AuthIdentity {
                username: Username::new("jan", Some(REALM)).unwrap(),
                password: PASSWORD.to_string().into(),
            };
            CredSspServer::new(
                public_key,
                Accounts(identity),
                ServerMode::Negotiate(NegotiateConfig::new(Box::new(kerberos), None, "srv".into())),
            )
            .unwrap()
        }

        /// Answers until the exchange ends or the client goes.
        async fn serve(
            mut server: CredSspServer<Accounts>,
            mut stream: tokio::io::DuplexStream,
        ) -> bool {
            let mut kdc = Kdc::new(KDC_WAIT);
            let mut received = Vec::new();
            loop {
                let length = match TsRequest::read_length(&received[..]) {
                    Ok(length) if length <= received.len() => length,
                    _ => {
                        let mut chunk = [0; 4096];
                        match stream.read(&mut chunk).await {
                            Ok(n) if n > 0 => received.extend_from_slice(&chunk[..n]),
                            _ => return false,
                        }
                        continue;
                    }
                };
                let request = TsRequest::from_buffer(&received[..length]).unwrap();
                received.drain(..length);
                let answered = {
                    let mut generator = server.process(request);
                    let mut state = generator.start();
                    loop {
                        match state {
                            GeneratorState::Suspended(to_kdc) => {
                                let reply = kdc.send(&to_kdc).await;
                                state = generator.resume(reply);
                            }
                            GeneratorState::Completed(done) => break done,
                        }
                    }
                };
                match answered {
                    Ok(ServerState::ReplyNeeded(reply)) => {
                        let mut out = vec![0; usize::from(reply.buffer_len().unwrap())];
                        reply.encode_ts_request(&mut out[..]).unwrap();
                        stream.write_all(&out).await.unwrap();
                    }
                    Ok(ServerState::Finished(_)) => return true,
                    Err(e) => {
                        eprintln!("server: {}", e.error);
                        return false;
                    }
                }
            }
        }

        /// Signs in as `user`; `Ok` when both sides are done and it was Kerberos.
        async fn try_sign_in(
            key: &[u8],
            port: u16,
            kdc_port: u16,
            (user, password, name): (&str, &str, &str),
            fallback: bool,
        ) -> Result<(), Refusal> {
            let public_key = vec![7; 270];
            let config = KerberosConfig::new_with_kdc_url(
                Some(kdc_url(&format!("127.0.0.1:{kdc_port}"))),
                "mugs".into(),
            )
            .unwrap();
            let auth = if fallback {
                CredsspAuth::Negotiate(Some(config))
            } else {
                CredsspAuth::Kerberos(Some(config))
            };
            let credentials = Credentials::UsernamePassword {
                username: user.into(),
                password: password.into(),
            };
            let (mut sequence, first) = CredsspSequence::init(
                credentials,
                Some(REALM),
                SecurityProtocol::HYBRID,
                ServerName::new(name.to_string()),
                public_key.clone(),
                auth,
            )
            .unwrap();
            let (here, there) = tokio::io::duplex(64 * 1024);
            let client = async {
                let mut framed = ironrdp_tokio::TokioFramed::new(here);
                let mut kdc = Kdc::new(KDC_WAIT);
                exchange(&mut framed, &mut sequence, first, &mut kdc, false)
                    .await
                    .map(|done| assert!(done))
                    .map_err(|e| refusal(&e, &kdc, fallback))
            };
            let (result, finished) = tokio::join!(
                client,
                serve(server(key.to_vec(), port, public_key, name), there)
            );
            if result.is_ok() {
                assert!(finished && sequence.kerberos_authenticated());
            }
            result
        }

        #[tokio::test]
        async fn signs_in_with_a_real_kdc() {
            let dir = tempfile::tempdir().unwrap();
            let service = format!("TERMSRV/{NAME}");
            let Some(kdc) = TestKdc::start(dir.path(), &["jan"], &[&service]) else {
                return;
            };
            if tool("klist").is_none() {
                return;
            }
            let key = service_key(dir.path());
            let port = kdc.port;
            let good = ("jan", PASSWORD, NAME);
            for fallback in [false, true] {
                let result = try_sign_in(&key, port, port, good, fallback).await;
                assert!(result.is_ok(), "{result:?}");

                // Wrong password, unknown user: a failed login, and never a second try.
                for account in [("jan", "wrong", NAME), ("nobody", PASSWORD, NAME)] {
                    let result = try_sign_in(&key, port, port, account, fallback).await;
                    let Err(Refusal::Failed(message)) = result else {
                        panic!("{account:?}: {result:?}");
                    };
                    assert!(rdp_proto::is_auth_failure(&message), "{message}");
                }

                for (kdc_port, name, want) in [
                    (port, "other.test.local", UNKNOWN_SERVER),
                    (free_port(), NAME, NO_KDC),
                ] {
                    let account = ("jan", PASSWORD, name);
                    match try_sign_in(&key, port, kdc_port, account, fallback).await {
                        Err(Refusal::NtlmInstead) if fallback => {}
                        Err(Refusal::Failed(m)) if !fallback && m == words(want) => {}
                        result => panic!("{want:?} {fallback}: {result:?}"),
                    }
                }
            }
        }
    }
}
