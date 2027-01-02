//! SSH sessions over russh: agent or password auth, bastion chains, opt-in legacy algorithms.
//!
//! Host keys are checked against an app-owned `known_hosts` on every hop; login per hop by
//! key file / agent / password / keyboard-interactive; one PTY shell on the last hop.

#[macro_use]
extern crate lang;

pub mod known_hosts;

use std::fmt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::Algorithm;
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::ssh_key::public::KeyData;
use russh::keys::{
    Certificate, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
};
use russh::{
    Channel, ChannelMsg, ChannelOpenFailure, ChannelReadHalf, ChannelWriteHalf, Disconnect,
    MethodKind, MethodSet, Preferred, cipher, compression, kex, mac,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use zeroize::Zeroizing;

/// Opening a channel (SFTP, a forwarded connection) on a connection that is already up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// `-D`: connections served at once per rule; more are closed right away.
pub const MAX_SOCKS: usize = 128;
/// `-R`: connections served at once per SSH connection; more are refused.
pub const MAX_REMOTE: usize = 128;
/// `-D`: how long a client has to say where it wants to go.
const SOCKS_TIMEOUT: Duration = Duration::from_secs(10);
/// Terminal type when the host sets none.
pub const DEFAULT_TERM: &str = "xterm-256color";

pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
}

/// A private key file (OpenSSH, PEM or PuTTY `.ppk`) to log in with.
pub struct KeyFile {
    pub path: PathBuf,
    /// For an encrypted key; asked at connect time, never stored.
    pub passphrase: Option<Zeroizing<String>>,
}

/// Larger is no private key; reading stops there.
pub const MAX_KEY_FILE: u64 = 64 * 1024;

/// Which user certificate goes with the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cert {
    /// `<key>-cert.pub` beside the key file, if there.
    Detect,
    File(PathBuf),
    /// None, not even one found beside the key (the user did not approve it).
    Off,
}

/// One machine on the way: bastions first, the target last.
pub struct Hop {
    pub target: Target,
    pub password: Option<Zeroizing<String>>,
    /// Tried first, before the agent and the password.
    pub key: Option<KeyFile>,
    /// The key of this computer's `~/.ssh` for a hop with neither a key file nor a password:
    /// only it is tried, before the agent; if it cannot be read (a passphrase), no other.
    pub default_key: Option<PathBuf>,
    /// Also offer old algorithms (SHA-1 key exchange, CBC/3DES, hmac-sha1, DSA host keys).
    pub legacy: bool,
    /// Fingerprint the user accepted for THIS host's unknown key (never shared between hops,
    /// so a bastion cannot answer in the name of the host behind it).
    pub trust: Option<String>,
    /// The tree host's id (or one tag shared by all typed hosts): a key learned for it is
    /// tagged with it, so another host with the same address (behind another bastion) does not
    /// share it.
    pub id: Option<String>,
    /// Also trust the keys in this file (the user's `~/.ssh/known_hosts`); only read.
    pub user_known_hosts: Option<PathBuf>,
    pub cert: Cert,
    /// Sign in with this computer's Kerberos ticket, before anything else.
    pub kerberos: Option<Kerberos>,
}

/// See [`Hop::kerberos`].
pub struct Kerberos {
    /// The server's domain; `None`: the system finds it from the name.
    pub realm: Option<String>,
    /// The server's name in Kerberos; `None`: the address.
    pub name: Option<String>,
    /// Hand the ticket on to the server.
    pub delegate: bool,
    /// Whether another method (key, certificate, agent, password) may be used when Kerberos
    /// fails.
    pub fallback: bool,
}

/// One port forwarding rule (`model::parse_forwards` reads them from a host's settings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    /// `-R`: the server listens, this computer connects on; `-L` and `-D` the other way round.
    pub remote: bool,
    /// Where the listening side binds (`*`: every address); `None`: loopback here (`-L`),
    /// the server's loopback (`-R`).
    pub bind: Option<String>,
    pub bind_port: u16,
    /// Where the other side connects to; `None`: `-D`, a SOCKS5 proxy whose client names it.
    pub target: Option<(String, u16)>,
}

/// The server's ports this connection asked to listen on (`-R`), and where each leads here.
/// The connections of an entry end when it is removed (its sender is dropped).
type Remote = Arc<Mutex<Vec<(u32, String, u16, watch::Sender<()>)>>>;

pub struct Options {
    /// The app's own known_hosts file (OpenSSH format).
    pub known_hosts: PathBuf,
    pub use_agent: bool,
    pub cols: u32,
    pub rows: u32,
    /// Terminal type in the pty request (`TERM` on the server), e.g. "vt220".
    pub term: String,
    /// SSH keepalive on every hop; `None`: off.
    pub keepalive: Option<Duration>,
    /// For each step: connecting, logging in, opening the shell.
    pub timeout: Duration,
    /// Ask for zlib compression (the server may still say no).
    pub compression: bool,
    /// Port forwarding on the target (never on a bastion), set up once the shell is open.
    pub forwards: Vec<Forward>,
    /// Puts the server's login questions to the user; `None`: there is no one to ask.
    pub ask: Option<Ask>,
}

/// A keyboard-interactive round of a server (a one-time code, a new password). Every text is
/// the server's: untrusted, already cut and without control characters, to be shown as plain
/// text beside the host's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// Index into the hops.
    pub hop: usize,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<Prompt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    /// The answer may be shown while typed.
    pub echo: bool,
}

/// One answer per prompt, or `None`: the user gave up.
pub type Answers = Option<Vec<Zeroizing<String>>>;
pub type Ask = Arc<dyn Fn(Question) -> Pin<Box<dyn Future<Output = Answers> + Send>> + Send + Sync>;

/// Which hop (index into the hops passed to [`connect`]) failed, and how.
#[derive(Debug, PartialEq, Eq)]
pub struct HopError {
    pub hop: usize,
    pub error: Error,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// TCP connect failed or timed out.
    Network(String),
    /// Not in known_hosts. Ask the user, then retry with [`Hop::trust`].
    UnknownHostKey {
        fingerprint: String,
        /// As `ssh-keygen -l` names it ("ED25519", "RSA"...), to compare with the admin's.
        key_type: String,
        /// Another entry with this address has a different key pinned: warn, do not refuse
        /// (equal private addresses behind different bastions are different machines).
        other_key: bool,
    },
    /// known_hosts has a different key for this host: possible interception. Never auto-accepted.
    HostKeyChanged {
        fingerprint: String,
        line: usize,
        /// The line is in the user's `~/.ssh/known_hosts`, not the app's file.
        user_file: bool,
    },
    /// Every offered method was rejected.
    AuthFailed {
        tried_password: bool,
        /// Why something was not even offered (an expired certificate).
        note: Option<String>,
    },
    /// The key file cannot be used (missing, too big, not a private key...).
    KeyFile(String),
    /// The key file is encrypted: ask for its passphrase (`wrong`: the one given did not open it).
    KeyPassphrase {
        wrong: bool,
    },
    /// Kerberos failed and the hop allows no password: why. Nothing to ask the user for.
    Kerberos(String),
    /// The user did not answer the server's question.
    Cancelled,
    /// The server did not accept the user's answers (a one-time code).
    Refused,
    Protocol(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Network(e) => write!(f, "network error: {e}"),
            Error::UnknownHostKey {
                fingerprint,
                key_type,
                ..
            } => write!(f, "unknown {key_type} host key {fingerprint}"),
            Error::HostKeyChanged {
                fingerprint, line, ..
            } => {
                write!(
                    f,
                    "host key changed (now {fingerprint}, known_hosts line {line})"
                )
            }
            Error::AuthFailed { .. } => write!(f, "authentication failed"),
            Error::KeyFile(e) => write!(f, "key file: {e}"),
            Error::KeyPassphrase { wrong: false } => write!(f, "the key needs its passphrase"),
            Error::KeyPassphrase { wrong: true } => write!(f, "wrong key passphrase"),
            Error::Kerberos(e) => write!(f, "{e}"),
            Error::Cancelled => write!(f, "cancelled"),
            Error::Refused => write!(f, "sign-in refused"),
            Error::Protocol(e) => write!(f, "SSH error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// A host key's type as `ssh-keygen -l` names it; a fixed word, never the server's own name.
fn key_type(a: &Algorithm) -> &'static str {
    match a {
        Algorithm::Ed25519 => "ED25519",
        Algorithm::Rsa { .. } => "RSA",
        Algorithm::Ecdsa { .. } => "ECDSA",
        Algorithm::Dsa => "DSA",
        Algorithm::SkEd25519 => "ED25519-SK",
        Algorithm::SkEcdsaSha2NistP256 => "ECDSA-SK",
        _ => trs!("inny", "other"),
    }
}

/// Outcome of the host key check, read after `client::connect` fails.
type KeyVerdict = Arc<Mutex<Option<Error>>>;

struct Client {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    user_known_hosts: Option<PathBuf>,
    id: Option<String>,
    trust: Option<String>,
    verdict: KeyVerdict,
    remote: Remote,
    /// Free places for `-R` connections ([`MAX_REMOTE`]).
    remote_places: Arc<tokio::sync::Semaphore>,
    /// The `-R` connections being served: ended with the session, as this is dropped with it.
    remote_tasks: tokio::task::JoinSet<()>,
    /// The server's identification line, once keys are exchanged.
    server: Server,
}

/// The last identification line received: the target's, as it is connected last.
type Server = Arc<Mutex<Vec<u8>>>;

/// Channels the server tries to open towards us (X11, agent, forwarding...) are refused:
/// nothing here requests them, and accepting them would let a server pile up channels.
async fn refuse(reply: client::ChannelOpenHandle) -> Result<(), russh::Error> {
    reply
        .reject(ChannelOpenFailure::AdministrativelyProhibited)
        .await;
    Ok(())
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        _names: &russh::Names,
        session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        *self
            .server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = session.remote_sshid().to_vec();
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Here, for either kind of key: a damaged CA line must not turn into a first-use
        // prompt for the plain key.
        let authorities = self.authorities();
        let authorities = match authorities {
            Ok(a) => a,
            Err(e) => {
                self.reject(Error::Protocol(format!("known_hosts: {e}")));
                return Ok(false);
            }
        };
        let key = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key,
            PublicKeyOrCertificate::Certificate(cert) => {
                return Ok(match self.check_certificate(cert, &authorities) {
                    Ok(()) => true,
                    Err(why) => {
                        self.reject(Error::Protocol(tr!(
                            "odrzucony certyfikat hosta: {why}",
                            "host certificate refused: {why}"
                        )));
                        false
                    }
                });
            }
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let own = known_hosts::lookup(&self.known_hosts, &self.host, self.port, self.id.as_deref());
        let user = match &self.user_known_hosts {
            Some(p) => known_hosts::lookup(p, &self.host, self.port, None),
            None => Ok(Vec::new()),
        };
        // A file that cannot be read refuses the connect: "nothing recorded" would ask the
        // user to trust whatever key a man in the middle shows.
        let (own, user) = match (own, user) {
            (Ok(own), Ok(user)) => (own, user),
            (Err(e), _) | (_, Err(e)) => {
                self.reject(Error::Protocol(format!("known_hosts: {e}")));
                return Ok(false);
            }
        };
        let recorded: Vec<(&known_hosts::Recorded, bool)> = own
            .iter()
            .map(|r| (r, false))
            .chain(user.iter().map(|r| (r, true)))
            .collect();
        let same = |r: &known_hosts::Recorded| r.key.key_data() == key.key_data();
        match self.revoked(&[key.key_data()]) {
            Ok(None) => {}
            Ok(Some(line)) => {
                self.reject(Error::Protocol(tr!(
                    "klucz hosta jest odwołany (@revoked, wiersz {})",
                    "the host key is revoked (@revoked, line {})",
                    line
                )));
                return Ok(false);
            }
            Err(e) => {
                self.reject(Error::Protocol(format!("known_hosts: {e}")));
                return Ok(false);
            }
        }
        let live: Vec<_> = recorded.into_iter().filter(|(r, _)| !r.revoked).collect();
        let changed = |(r, user_file): &(&known_hosts::Recorded, bool)| Error::HostKeyChanged {
            fingerprint: fingerprint.clone(),
            line: r.line,
            user_file: *user_file,
        };
        // Any recorded key of this type that differs (in either file) wins over a match:
        // two files that disagree are never resolved by accepting.
        if let Some(r) = live
            .iter()
            .find(|(r, _)| r.key.algorithm() == key.algorithm() && !same(r))
        {
            self.reject(changed(r));
            return Ok(false);
        }
        if live.iter().any(|(r, _)| same(r)) {
            return Ok(true);
        }
        // Only a key of another type is recorded: the server changed (or someone pretends to
        // be it); that must not become a first-use prompt.
        if let Some(r) = live.first() {
            self.reject(changed(r));
            return Ok(false);
        }
        if self.trust.as_deref() == Some(fingerprint.as_str()) {
            return match known_hosts::learn(
                &self.known_hosts,
                &self.host,
                self.port,
                key,
                self.id.as_deref(),
            ) {
                Ok(()) => Ok(true),
                Err(e) => {
                    self.reject(Error::Protocol(format!("known_hosts: {e}")));
                    Ok(false)
                }
            };
        }
        // Every line about this entry was looked at above: what is left is other entries'.
        let others =
            known_hosts::lookup_others(&self.known_hosts, &self.host, self.port, None, false);
        let other_key = match others {
            Ok(all) => {
                let mut pinned = all.iter().filter(|r| !r.revoked).peekable();
                pinned.peek().is_some() && !pinned.any(same)
            }
            Err(e) => {
                self.reject(Error::Protocol(format!("known_hosts: {e}")));
                return Ok(false);
            }
        };
        self.reject(Error::UnknownHostKey {
            other_key,
            fingerprint,
            key_type: key_type(&key.algorithm()).into(),
        });
        Ok(false)
    }

    async fn server_channel_open_session(
        &mut self,
        _: Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        refuse(reply).await
    }

    async fn server_channel_open_direct_tcpip(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        _: u32,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        refuse(reply).await
    }

    /// Only for a port this connection asked the server to listen on (`-R`); anything else
    /// is refused, as before forwarding existed.
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        _: &str,
        connected_port: u32,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let to = self
            .remote
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(port, ..)| *port == connected_port)
            .map(|(_, host, port, gone)| (host.clone(), *port, gone.subscribe()));
        let Some((host, port, mut gone)) = to else {
            return refuse(reply).await;
        };
        let Ok(place) = self.remote_places.clone().try_acquire_owned() else {
            return refuse(reply).await;
        };
        reply.accept().await;
        while self.remote_tasks.try_join_next().is_some() {}
        self.remote_tasks.spawn(async move {
            let _place = place;
            let serve = async {
                let connect = tcp::connect(&host, port);
                if let Ok(Ok(mut local)) = tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
                    let mut remote = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                } else {
                    let _ = channel.close().await;
                }
            };
            tokio::select! {
                _ = serve => {}
                _ = gone.changed() => {}
            }
        });
        Ok(())
    }

    async fn server_channel_open_direct_streamlocal(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        refuse(reply).await
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        refuse(reply).await
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        _: Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        refuse(reply).await
    }

    async fn server_channel_open_x11(
        &mut self,
        _: Channel<client::Msg>,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        refuse(reply).await
    }
}

/// The CA keys trusted for this server: the app's file, and the user's when the host allows.
fn trusted_authorities(
    own: &Path,
    user: Option<&Path>,
    host: &str,
    port: u16,
) -> Result<Vec<known_hosts::Recorded>, String> {
    let mut found = known_hosts::authorities(own, host, port)?;
    if let Some(user) = user {
        found.extend(known_hosts::authorities(user, host, port)?);
    }
    Ok(found)
}

impl Client {
    fn authorities(&self) -> Result<Vec<known_hosts::Recorded>, String> {
        trusted_authorities(
            &self.known_hosts,
            self.user_known_hosts.as_deref(),
            &self.host,
            self.port,
        )
    }

    /// The line of a `@revoked` entry for one of `keys`, with the port or without (as for a
    /// CA, a line without the port covers a server on another one).
    fn revoked(&self, keys: &[&KeyData]) -> Result<Option<usize>, String> {
        // The user's file knows no tree hosts: every line of it counts.
        let files = [
            (Some(&self.known_hosts), self.id.as_deref()),
            (self.user_known_hosts.as_ref(), None),
        ];
        for (path, id) in files {
            let Some(path) = path else { continue };
            for port in [self.port, 22] {
                // A line for port 22 is another server's: one that cannot be read refuses
                // the connect only when it revokes a key.
                let found = if port == self.port {
                    known_hosts::lookup(path, &self.host, port, id)?
                } else {
                    known_hosts::lookup_others(path, &self.host, port, id, true)?
                };
                let hit =
                    |r: &&known_hosts::Recorded| r.revoked && keys.contains(&r.key.key_data());
                if let Some(r) = found.iter().find(hit) {
                    return Ok(Some(r.line));
                }
            }
        }
        Ok(None)
    }

    /// A certificate stands on its CA alone: `trust` and recorded plain keys play no part.
    fn check_certificate(
        &self,
        cert: &Certificate,
        authorities: &[known_hosts::Recorded],
    ) -> Result<(), String> {
        // For the key or for the CA.
        if self
            .revoked(&[cert.public_key(), cert.signature_key()])?
            .is_some()
        {
            return Err(trs!(
                "klucz jest odwołany (@revoked)",
                "the key is revoked (@revoked)"
            )
            .into());
        }
        if !authorities
            .iter()
            .any(|r| r.key.key_data() == cert.signature_key())
        {
            return Err(trs!("nieznane CA", "unknown CA").into());
        }
        if !cert.cert_type().is_host() {
            return Err(trs!("to nie jest certyfikat hosta", "not a host certificate").into());
        }
        if !cert
            .valid_principals()
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&self.host))
        {
            return Err(trs!("wystawiony dla innej nazwy", "issued for another name").into());
        }
        if !cert.critical_options().is_empty() {
            return Err(trs!(
                "ma nieznane opcje krytyczne",
                "has unknown critical options"
            )
            .into());
        }
        // `ssh-rsa` and `ssh-dss` sign with SHA-1.
        if matches!(
            cert.signature().algorithm(),
            Algorithm::Rsa { hash: None } | Algorithm::Dsa
        ) {
            return Err(trs!("CA podpisało go SHA-1", "the CA signed it with SHA-1").into());
        }
        let now = unix_now();
        if !valid_at(cert, now) {
            return Err(trs!("wygasł lub jeszcze nie działa", "expired or not yet valid").into());
        }
        let ca = cert.signature_key().fingerprint(HashAlg::Sha256);
        cert.validate_at(now, [&ca])
            .map_err(|_| trs!("zły podpis CA", "bad CA signature").to_string())
    }

    fn reject(&self, e: Error) {
        *self
            .verdict
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e);
    }
}

/// The safe defaults: russh's, without `ssh-rsa` host keys signed with SHA-1 (OpenSSH turned
/// those off in 8.8; `rsa-sha2-256/512` stay). SHA-1 comes back only with `legacy_preferred`.
fn safe_preferred() -> Preferred {
    let d = Preferred::DEFAULT;
    let key: Vec<Algorithm> = d
        .key
        .iter()
        .filter(|a| **a != Algorithm::Rsa { hash: None })
        .cloned()
        .collect();
    // russh 0.67 dropped the large fixed DH groups from its defaults: group18 and 16 stay
    // here, for servers that have nothing else.
    let mut kex = d.kex.to_vec();
    let at = kex.iter().position(|k| *k == kex::DH_G14_SHA256);
    let at = at.unwrap_or(kex.len());
    kex.splice(at..at, [kex::DH_G18_SHA512, kex::DH_G16_SHA512]);
    Preferred {
        kex: kex.into(),
        key: key.into(),
        ..d
    }
}

/// Like OpenSSH's `order_hostkeyalgs`: key types already recorded for this host go first, so a
/// server that also has a key of another type shows the one on record (`check_server_key`
/// treats "only another type recorded" as a changed key, which cannot be accepted).
fn recorded_first(p: &mut Preferred, recorded: &[known_hosts::Recorded]) {
    // `rsa-sha2-256/512` sign with the same RSA key that is recorded as `ssh-rsa`.
    let family = |a: &Algorithm, b: &Algorithm| match (a, b) {
        (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
        _ => a == b,
    };
    let known = |a: &Algorithm| {
        recorded
            .iter()
            .any(|r| !r.revoked && family(&r.key.algorithm(), a))
    };
    let (mut first, rest): (Vec<Algorithm>, Vec<Algorithm>) =
        p.key.iter().cloned().partition(|a| known(a));
    first.extend(rest);
    p.key = first.into();
}

/// Algorithms an old server (e.g. AIX with an old OpenSSH) may need, after the safe defaults.
fn legacy_preferred() -> Preferred {
    let d = Preferred::DEFAULT;
    Preferred {
        kex: [
            &safe_preferred().kex[..],
            &[kex::DH_GEX_SHA1, kex::DH_G14_SHA1, kex::DH_G1_SHA1],
        ]
        .concat()
        .into(),
        key: [&d.key[..], &[Algorithm::Dsa]].concat().into(),
        cipher: [
            &d.cipher[..],
            &[
                cipher::AES_256_CBC,
                cipher::AES_192_CBC,
                cipher::AES_128_CBC,
                cipher::TRIPLE_DES_CBC,
            ],
        ]
        .concat()
        .into(),
        mac: [&d.mac[..], &[mac::HMAC_SHA1_ETM, mac::HMAC_SHA1]]
            .concat()
            .into(),
        ..d
    }
}

/// The version, if the identification line names an OpenSSH older than 8.0: those are long
/// out of upstream support (a distribution may still patch its own).
pub fn old_openssh(sshid: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(sshid).ok()?;
    let rest = text.trim_end().split_once("OpenSSH_")?.1;
    let rest = rest.strip_prefix("for_Windows_").unwrap_or(rest);
    let version = rest.split_whitespace().next()?;
    let major: u32 = version.split(['.', 'p']).next()?.parse().ok()?;
    (major < 8
        && version.len() <= 16
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.'))
    .then(|| version.to_string())
}

/// Connects through `hops` (bastions first, target last), checking each host key and
/// logging in on each, then starts a PTY shell on the target.
pub async fn connect(hops: &[Hop], opts: &Options) -> Result<Session, HopError> {
    let remote = Remote::default();
    let server = Server::default();
    let (mut handles, password_used, cert_valid_until) =
        connect_chain(hops, opts, &remote, &server).await?;
    let last = hops.len().saturating_sub(1);
    let at = |e| HopError {
        hop: last,
        error: protocol(e),
    };
    let handle = handles.pop().ok_or(HopError {
        hop: 0,
        error: Error::Protocol("no host to connect to".into()),
    })?;
    // A server that stalls here must not hang the connect forever.
    let shell = async {
        let channel = handle.channel_open_session().await?;
        channel
            .request_pty(false, &opts.term, opts.cols, opts.rows, 0, 0, &[])
            .await?;
        channel.request_shell(false).await?;
        Ok::<_, russh::Error>(channel)
    };
    let channel = tokio::time::timeout(opts.timeout, shell)
        .await
        .map_err(|_| HopError {
            hop: last,
            error: Error::Network("the server did not open a shell in time".into()),
        })?
        .map_err(at)?;
    let (read, write) = channel.split();
    let handle = Arc::new(handle);
    let (listeners, notes) = start_forwards(&handle, &remote, &opts.forwards, opts.timeout).await;
    let timeout = opts.timeout;
    let old_openssh = old_openssh(
        &server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    Ok(Session {
        password_used,
        cert_valid_until,
        old_openssh,
        output: Output {
            read,
            ended: false,
            notes: (!notes.is_empty()).then_some(notes),
        },
        input: Input {
            handle,
            bastions: handles,
            write,
            listeners,
            remote,
            turn: Arc::default(),
            timeout,
        },
    })
}

/// The forwarding rules of an open connection and what each is doing. It holds nothing that
/// keeps the connection, so it can be read from anywhere.
#[derive(Default)]
pub struct Tunnels(Mutex<Table>);

#[derive(Default)]
struct Table {
    /// The connection is gone: nothing may listen any more.
    closed: bool,
    rules: Vec<Rule>,
}

struct Rule {
    forward: Forward,
    on: bool,
    error: Option<Why>,
    /// `-L` and `-D`: the task that listens here.
    listener: Option<tokio::task::JoinHandle<()>>,
}

/// One rule of [`Tunnels::list`].
pub struct Tunnel {
    pub forward: Forward,
    pub on: bool,
    /// Why it is not on, though it was asked for.
    pub error: Option<String>,
}

impl Tunnels {
    fn table(&self) -> std::sync::MutexGuard<'_, Table> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// In the order of [`Options::forwards`].
    pub fn list(&self) -> Vec<Tunnel> {
        self.table()
            .rules
            .iter()
            .map(|r| Tunnel {
                forward: r.forward.clone(),
                on: r.on,
                error: r.error.as_ref().map(Why::text),
            })
            .collect()
    }

    /// Records how turning rule `at` on went. A listener for a connection gone meanwhile is
    /// stopped.
    fn started(&self, at: usize, started: Result<Option<tokio::task::JoinHandle<()>>, Why>) {
        let mut table = self.table();
        let closed = table.closed;
        let Some(rule) = table.rules.get_mut(at) else {
            return;
        };
        match started {
            Ok(Some(task)) if closed => task.abort(),
            Ok(task) => (rule.on, rule.error, rule.listener) = (true, None, task),
            Err(why) => (rule.on, rule.error) = (false, Some(why)),
        }
    }
}

/// Why a rule is not on.
#[derive(Debug)]
enum Why {
    Busy,
    Refused,
    NoAnswer,
    NotLoopback,
    NoAddress,
    /// The operating system's own words.
    Os(String),
}

impl Why {
    fn os(e: std::io::Error) -> Why {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            Why::Busy
        } else {
            Why::Os(e.to_string())
        }
    }

    /// For the interface.
    fn text(&self) -> String {
        match self {
            Why::Busy => trs!("port jest zajęty", "the port is in use").into(),
            Why::Refused => trs!("serwer odmówił", "the server refused").into(),
            Why::NoAnswer => trs!("serwer nie odpowiedział", "the server did not answer").into(),
            Why::NotLoopback => trs!("tylko adres loopback", "loopback addresses only").into(),
            Why::NoAddress => trs!("nie ma takiego adresu", "no such address").into(),
            Why::Os(e) => e.clone(),
        }
    }

    /// For the terminal, whose character set may not have Polish letters.
    fn plain(&self) -> String {
        match self {
            Why::Busy => trs!("port jest zajety", "the port is in use").into(),
            Why::Refused => trs!("serwer odmowil", "the server refused").into(),
            Why::NoAnswer => trs!("serwer nie odpowiedzial", "the server did not answer").into(),
            _ => self.text(),
        }
    }
}

/// Owned by the session: when it goes, so does every listener.
struct Listeners(Arc<Tunnels>);

impl Drop for Listeners {
    fn drop(&mut self) {
        let mut table = self.0.table();
        table.closed = true;
        for rule in &mut table.rules {
            rule.on = false;
            if let Some(task) = rule.listener.take() {
                task.abort();
            }
        }
    }
}

fn bracketed(address: &str) -> String {
    if address.contains(':') {
        format!("[{address}]")
    } else {
        address.to_string()
    }
}

impl Forward {
    /// `address:port` of the listening side.
    pub fn listen(&self) -> String {
        let bind = match (self.remote, self.bind.as_deref()) {
            (_, Some(b)) => b,
            (false, None) => "127.0.0.1",
            (true, None) => "localhost",
        };
        format!("{}:{}", bracketed(bind), self.bind_port)
    }

    /// `host:port` the other side connects to; `None`: `-D`.
    pub fn destination(&self) -> Option<String> {
        let (host, port) = self.target.as_ref()?;
        Some(format!("{}:{port}", bracketed(host)))
    }
}

/// `-L 127.0.0.1:8080 -> db:5432`, for the notes in the terminal.
fn describe(f: &Forward) -> String {
    match f.destination() {
        None => format!("-D {}", f.listen()),
        Some(to) => {
            let side = if f.remote { "-R" } else { "-L" };
            format!("{side} {} -> {to}", f.listen())
        }
    }
}

/// Turns one rule on: the listening task for `-L` and `-D`, nothing to keep for `-R`.
async fn start_rule(
    handle: &Arc<client::Handle<Client>>,
    remote: &Remote,
    f: &Forward,
    timeout: Duration,
) -> Result<Option<tokio::task::JoinHandle<()>>, Why> {
    match &f.target {
        None => socks_forward(handle, f).await.map(Some),
        Some((host, port)) if f.remote => remote_forward(handle, remote, f, (host, *port), timeout)
            .await
            .map(|()| None),
        Some((host, port)) => local_forward(handle, f, (host, *port)).await.map(Some),
    }
}

/// Sets up every forward; one that fails does not stop the others or the session, it is only
/// told in the terminal, like each one that works.
async fn start_forwards(
    handle: &Arc<client::Handle<Client>>,
    remote: &Remote,
    forwards: &[Forward],
    timeout: Duration,
) -> (Listeners, Vec<u8>) {
    let rules = forwards.iter().map(|f| Rule {
        forward: f.clone(),
        on: false,
        error: None,
        listener: None,
    });
    // The guard first: a connect given up on half way leaves no listener behind.
    let listeners = Listeners(Arc::new(Tunnels(Mutex::new(Table {
        closed: false,
        rules: rules.collect(),
    }))));
    let mut notes = String::new();
    for (at, f) in forwards.iter().enumerate() {
        let started = start_rule(handle, remote, f, timeout).await;
        notes.push_str(&match &started {
            Ok(_) => tr!(
                "\r\n[Menedzer sesji: przekierowanie {}]",
                "\r\n[Session manager: forwarding {}]",
                describe(f)
            ),
            Err(why) => tr!(
                "\r\n[Menedzer sesji: przekierowanie {} nie dziala: {}]",
                "\r\n[Session manager: forwarding {} failed: {}]",
                describe(f),
                why.plain()
            ),
        });
        listeners.0.started(at, started);
    }
    if !notes.is_empty() {
        notes.push_str("\r\n");
    }
    (listeners, notes.into_bytes())
}

/// `-L`: listens here; each connection becomes a direct-tcpip channel to `host:port` from the
/// server. The listener holds the connection only weakly: closing the tab ends it. The
/// connections live in the listener's task and end with it.
async fn local_forward(
    handle: &Arc<client::Handle<Client>>,
    f: &Forward,
    (host, port): (&str, u16),
) -> Result<tokio::task::JoinHandle<()>, Why> {
    let bind = match f.bind.as_deref() {
        None => "127.0.0.1",
        Some("*") => "0.0.0.0",
        Some(b) => b,
    };
    let listener = listen(bind, f.bind_port).await?;
    let weak = Arc::downgrade(handle);
    let (host, port) = (host.to_string(), u32::from(port));
    Ok(tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        loop {
            let (mut local, peer) = match listener.accept().await {
                Ok(c) => c,
                // Out of descriptors, or a client that gave up before the accept: keep
                // listening (the task ends with the session, see `Listeners`).
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let Some(handle) = weak.upgrade() else { break };
            while connections.try_join_next().is_some() {}
            let host = host.clone();
            connections.spawn(async move {
                let open = handle.channel_open_direct_tcpip(
                    host,
                    port,
                    peer.ip().to_string(),
                    u32::from(peer.port()),
                );
                let channel = tokio::time::timeout(CONNECT_TIMEOUT, open).await;
                drop(handle);
                if let Ok(Ok(channel)) = channel {
                    let mut remote = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                }
            });
        }
    }))
}

/// `-D`: a SOCKS5 proxy here (CONNECT only, no authentication, so loopback only); each
/// connection becomes a direct-tcpip channel to the address the client names, resolved by the
/// server. The connections live in the listener's task and end with it.
async fn socks_forward(
    handle: &Arc<client::Handle<Client>>,
    f: &Forward,
) -> Result<tokio::task::JoinHandle<()>, Why> {
    let bind = match f.bind.as_deref() {
        None | Some("localhost") => "127.0.0.1",
        Some(b) => b,
    };
    if !bind
        .parse::<std::net::IpAddr>()
        .is_ok_and(|a| a.is_loopback())
    {
        return Err(Why::NotLoopback);
    }
    let listener = listen(bind, f.bind_port).await?;
    let weak = Arc::downgrade(handle);
    Ok(tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        loop {
            let Ok((local, peer)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            while connections.try_join_next().is_some() {}
            if connections.len() < MAX_SOCKS {
                connections.spawn(socks_connection(local, peer, weak.clone()));
            }
        }
    }))
}

async fn socks_connection(
    mut local: tokio::net::TcpStream,
    peer: std::net::SocketAddr,
    handle: std::sync::Weak<client::Handle<Client>>,
) {
    let asked = tokio::time::timeout(SOCKS_TIMEOUT, socks_request(&mut local)).await;
    let Ok(Ok((host, port))) = asked else { return };
    let Some(handle) = handle.upgrade() else {
        return;
    };
    let open = handle.channel_open_direct_tcpip(
        host,
        port.into(),
        peer.ip().to_string(),
        u32::from(peer.port()),
    );
    let channel = tokio::time::timeout(CONNECT_TIMEOUT, open).await;
    drop(handle);
    let Ok(Ok(channel)) = channel else {
        // General failure.
        let _ = socks_reply(&mut local, 1).await;
        return;
    };
    if socks_reply(&mut local, 0).await.is_ok() {
        let mut remote = channel.into_stream();
        let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
    }
}

/// A SOCKS5 reply; the bound address is not known here, so it is all zeros.
async fn socks_reply(local: &mut tokio::net::TcpStream, code: u8) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    local.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

/// The SOCKS5 greeting and request (RFC 1928): where the client wants to connect. Anything
/// else is answered as the protocol asks, where it can be, and is an error.
async fn socks_request(local: &mut tokio::net::TcpStream) -> std::io::Result<(String, u16)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let bad = || std::io::Error::from(std::io::ErrorKind::InvalidData);
    let mut head = [0u8; 2];
    local.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Err(bad());
    }
    let mut methods = vec![0; head[1].into()];
    local.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        local.write_all(&[5, 0xff]).await?;
        return Err(bad());
    }
    local.write_all(&[5, 0]).await?;
    let mut request = [0u8; 4];
    local.read_exact(&mut request).await?;
    let [version, command, reserved, kind] = request;
    if version != 5 || reserved != 0 {
        return Err(bad());
    }
    let host = match kind {
        1 => {
            let mut a = [0u8; 4];
            local.read_exact(&mut a).await?;
            Some(std::net::Ipv4Addr::from(a).to_string())
        }
        3 => {
            let mut name = vec![0; local.read_u8().await?.into()];
            local.read_exact(&mut name).await?;
            String::from_utf8(name)
                .ok()
                .filter(|n| !n.is_empty() && !n.chars().any(char::is_control))
        }
        4 => {
            let mut a = [0u8; 16];
            local.read_exact(&mut a).await?;
            Some(std::net::Ipv6Addr::from(a).to_string())
        }
        _ => {
            socks_reply(local, 8).await?;
            return Err(bad());
        }
    };
    // The whole request is read before any refusal: closing with bytes unread can reset the
    // connection and lose the reply.
    let port = local.read_u16().await?;
    if command != 1 {
        socks_reply(local, 7).await?;
        return Err(bad());
    }
    match host {
        Some(host) if port != 0 => Ok((host, port)),
        _ => {
            socks_reply(local, 1).await?;
            Err(bad())
        }
    }
}

/// A listener on `bind:port` that never takes the port over from a local service: macOS and
/// Windows let 127.0.0.1:port be bound over a service on every address, and that service's
/// local clients would then reach the SSH server instead.
async fn listen(bind: &str, port: u16) -> Result<tokio::net::TcpListener, Why> {
    let addr = tokio::net::lookup_host((bind, port))
        .await
        .map_err(Why::os)?
        .next()
        .ok_or(Why::NoAddress)?;
    let bound = |addr: std::net::SocketAddr| {
        let socket = if addr.is_ipv4() {
            tokio::net::TcpSocket::new_v4()
        } else {
            tokio::net::TcpSocket::new_v6()
        }?;
        // On Unix it only lets a port be used again right after a closed connection (a
        // reconnect); on Windows it would take over a port in use.
        socket.set_reuseaddr(cfg!(unix))?;
        socket.bind(addr)?;
        Ok::<_, std::io::Error>(socket)
    };
    // Binding every address shows whether a service already has the port there (Linux refuses
    // by itself). This socket never listens and is closed at once.
    if !cfg!(target_os = "linux") && !addr.ip().is_unspecified() {
        let every: std::net::IpAddr = if addr.is_ipv4() {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        } else {
            std::net::Ipv6Addr::UNSPECIFIED.into()
        };
        bound((every, port).into()).map_err(Why::os)?;
    }
    bound(addr).and_then(|s| s.listen(128)).map_err(Why::os)
}

/// The address a `-R` rule names to the server, to listen and to stop.
fn remote_bind(f: &Forward) -> &str {
    match f.bind.as_deref() {
        None => "localhost",
        Some("*") => "",
        Some(b) => b,
    }
}

/// `-R`: asks the server to listen; what it then opens on that port is let through (see
/// `server_channel_open_forwarded_tcpip`) to `host:port` as seen from here.
async fn remote_forward(
    handle: &client::Handle<Client>,
    remote: &Remote,
    f: &Forward,
    (host, host_port): (&str, u16),
    timeout: Duration,
) -> Result<(), Why> {
    let bind = remote_bind(f);
    let port = u32::from(f.bind_port);
    let table = || {
        remote
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    // In the table first: the server may open a channel as soon as it listens.
    table().push((port, host.to_string(), host_port, watch::Sender::new(())));
    let asked = tokio::time::timeout(timeout, handle.tcpip_forward(bind, port)).await;
    match asked {
        Ok(Ok(_)) => Ok(()),
        failed => {
            table().retain(|(p, ..)| *p != port);
            Err(match failed {
                Err(_) => Why::NoAnswer,
                _ => Why::Refused,
            })
        }
    }
}

/// A raw byte stream over an SSH channel (a tunnel or the SFTP subsystem).
pub type Stream = russh::ChannelStream<client::Msg>;

/// SSH connections that carry a tunnel; the tunnel closes when this is dropped.
pub struct Bastions {
    handles: Vec<client::Handle<Client>>,
    /// Per bastion: the server accepted the stored password (see [`Session::password_used`]).
    pub password_used: Vec<bool>,
    /// [`Options::timeout`], for further tunnels.
    timeout: std::time::Duration,
}

impl Bastions {
    /// Another raw TCP stream to `host:port` from the last bastion (e.g. an RDP reconnect).
    pub async fn open(
        &self,
        host: &str,
        port: u16,
    ) -> Result<russh::ChannelStream<client::Msg>, Error> {
        let last = self
            .handles
            .last()
            .ok_or_else(|| Error::Protocol("no bastion to tunnel through".into()))?;
        direct(last, host, port, self.timeout).await
    }
}

/// A direct-tcpip channel to `host:port` from `bastion`; a bastion that never answers the
/// open is a timeout, not a connect that hangs until the user cancels.
async fn direct(
    bastion: &client::Handle<Client>,
    host: &str,
    port: u16,
    timeout: std::time::Duration,
) -> Result<Stream, Error> {
    match tokio::time::timeout(
        timeout,
        bastion.channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0),
    )
    .await
    {
        Err(_) => Err(Error::Network("connection timed out".into())),
        Ok(Err(_)) => Err(Error::Network(
            "the bastion could not reach this host".into(),
        )),
        Ok(Ok(channel)) => Ok(channel.into_stream()),
    }
}

/// A raw TCP stream to `host:port` opened from the last of `bastions` (e.g. Telnet or RDP
/// behind a jump host). Errors for the target itself use index `bastions.len()`.
pub async fn tunnel(
    bastions: &[Hop],
    host: &str,
    port: u16,
    opts: &Options,
) -> Result<(russh::ChannelStream<client::Msg>, Bastions), HopError> {
    let (handles, password_used, _) =
        connect_chain(bastions, opts, &Remote::default(), &Server::default()).await?;
    let target = bastions.len();
    let last = handles.last().ok_or(HopError {
        hop: 0,
        error: Error::Protocol("no bastion to tunnel through".into()),
    })?;
    let stream = direct(last, host, port, opts.timeout)
        .await
        .map_err(|error| HopError { hop: target, error })?;
    Ok((
        stream,
        Bastions {
            handles,
            password_used,
            timeout: opts.timeout,
        },
    ))
}

/// The logged-in connections, and per hop whether the stored password was what logged in.
/// `remote`: the forward table of the last hop; every other hop gets its own empty one, so a
/// bastion cannot open a channel into a forward the target asked for.
async fn connect_chain(
    hops: &[Hop],
    opts: &Options,
    remote: &Remote,
    server: &Server,
) -> Result<(Vec<client::Handle<Client>>, Vec<bool>, Option<u64>), HopError> {
    // Every key first: a missing passphrase is asked before anything goes over the network.
    let keys = hops
        .iter()
        .enumerate()
        .map(|(i, h)| {
            h.key
                .as_ref()
                .map(load_key)
                .transpose()
                .map_err(|error| HopError { hop: i, error })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let certs = hops
        .iter()
        .zip(&keys)
        .enumerate()
        .map(|(i, (h, key))| user_cert(h, key.as_ref()).map_err(|error| HopError { hop: i, error }))
        .collect::<Result<Vec<_>, _>>()?;
    let mut cert_until = None;
    let mut handles: Vec<client::Handle<Client>> = Vec::new();
    let mut password_used = Vec::new();
    for (i, (hop, key)) in hops.iter().zip(&keys).enumerate() {
        let table = if i + 1 == hops.len() {
            remote.clone()
        } else {
            Remote::default()
        };
        let (handle, used, until) = connect_hop(
            i,
            hop,
            key.as_ref(),
            &certs[i],
            handles.last(),
            opts,
            table,
            server.clone(),
        )
        .await
        .map_err(|error| HopError { hop: i, error })?;
        handles.push(handle);
        password_used.push(used);
        // The last hop's, the target's (unless this is only a chain of bastions).
        cert_until = until;
    }
    Ok((handles, password_used, cert_until))
}

#[allow(clippy::too_many_arguments)]
async fn connect_hop(
    index: usize,
    hop: &Hop,
    key: Option<&PrivateKey>,
    cert: &UserCert,
    via: Option<&client::Handle<Client>>,
    opts: &Options,
    remote: Remote,
    server: Server,
) -> Result<(client::Handle<Client>, bool, Option<u64>), Error> {
    let t = &hop.target;
    let verdict = KeyVerdict::default();
    let handler = Client {
        host: t.host.clone(),
        port: t.port,
        known_hosts: opts.known_hosts.clone(),
        user_known_hosts: hop.user_known_hosts.clone(),
        id: hop.id.clone(),
        trust: hop.trust.clone(),
        verdict: verdict.clone(),
        remote,
        remote_places: Arc::new(tokio::sync::Semaphore::new(MAX_REMOTE)),
        remote_tasks: Default::default(),
        server,
    };
    // `client::Config` is non-exhaustive since russh 0.67.
    let mut config = client::Config::default();
    config.keepalive_interval = opts.keepalive;
    // As much silence as TCP gets ([`tcp::tune`]): a short break ends no session.
    if let Some(every) = opts.keepalive {
        config.keepalive_max = (90 / every.as_secs().max(1)).max(3) as usize;
    }
    config.preferred = {
        let mut p = if hop.legacy {
            legacy_preferred()
        } else {
            safe_preferred()
        };
        // Errors here are left to `check_server_key`, which refuses the connect on them.
        let mut recorded =
            known_hosts::lookup(&opts.known_hosts, &t.host, t.port, hop.id.as_deref())
                .unwrap_or_default();
        if let Some(user) = &hop.user_known_hosts {
            recorded.extend(known_hosts::lookup(user, &t.host, t.port, None).unwrap_or_default());
        }
        recorded_first(&mut p, &recorded);
        // Certificates are asked for only where a CA is trusted: other servers keep the
        // plain key path. Never SHA-1 kinds, not even in legacy mode.
        if trusted_authorities(
            &opts.known_hosts,
            hop.user_known_hosts.as_deref(),
            &t.host,
            t.port,
        )
        .is_ok_and(|a| !a.is_empty())
        {
            p.host_key_certificates = safe_preferred().key;
        }
        if opts.compression {
            // Only the delayed kind (after login): nothing about logging in is compressed.
            p.compression = (&[compression::ZLIB_LEGACY, compression::NONE][..]).into();
        }
        p
    };
    let config = Arc::new(config);
    let connecting = async {
        match via {
            None => {
                let stream = tcp::connect(&t.host, t.port).await?;
                tcp::tune(&stream, opts.keepalive);
                client::connect_stream(config, stream, handler).await
            }
            Some(bastion) => {
                let tunnel = bastion
                    .channel_open_direct_tcpip(t.host.as_str(), t.port.into(), "127.0.0.1", 0)
                    .await?;
                client::connect_stream(config, tunnel.into_stream(), handler).await
            }
        }
    };
    let mut handle = match tokio::time::timeout(opts.timeout, connecting).await {
        Err(_) => return Err(Error::Network("connection timed out".into())),
        Ok(Ok(h)) => h,
        Ok(Err(e)) => {
            let rejected = verdict
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            return Err(rejected.unwrap_or_else(|| match e {
                russh::Error::IO(io) => Error::Network(io.to_string()),
                russh::Error::ChannelOpenFailure(_) => {
                    Error::Network("the bastion could not reach this host".into())
                }
                other => Error::Protocol(other.to_string()),
            }));
        }
    };
    // A KDC out of reach (no VPN) must leave time for the other methods.
    let kerberos_wait = (opts.timeout / 3).min(MAX_KERBEROS_WAIT);
    let mut notes = Vec::new();
    // The time the user takes to answer does not count.
    let (asking, mut waiting) = watch::channel(false);
    let asker = Asker {
        ask: opts.ask.as_ref(),
        hop: index,
        asking: &asking,
    };
    let logged_in = within(
        opts.timeout,
        &mut waiting,
        login(
            &mut handle,
            hop,
            key,
            cert,
            opts.use_agent,
            kerberos_wait,
            &asker,
            &mut notes,
        ),
    )
    .await
    .ok_or_else(|| Error::Network("login timed out".into()))?;
    match logged_in {
        Login::Failed { password_sent } => {
            notes.extend(cert.note.clone());
            let note = (!notes.is_empty()).then(|| notes.join("; "));
            if hop.kerberos.as_ref().is_some_and(|k| !k.fallback) {
                return Err(Error::Kerberos(note.unwrap_or_default()));
            }
            Err(Error::AuthFailed {
                tried_password: password_sent,
                note,
            })
        }
        // Typically sshd's MaxAuthTries used up by agent keys: the password never went, so it
        // must not be reported (and dropped) as a wrong one.
        Login::Closed => Err(Error::Protocol(trs!(
            "serwer zamknął połączenie, zanim sprawdził hasło (np. po zbyt wielu próbach kluczy)",
            "the server closed the connection before checking the password (e.g. after too many key attempts)"
        ).into())),
        Login::Cancelled => Err(Error::Cancelled),
        Login::Refused => Err(Error::Refused),
        Login::WithoutPassword => Ok((handle, false, None)),
        Login::WithCertificate { valid_until } => Ok((handle, false, valid_until)),
        Login::WithPassword => Ok((handle, true, None)),
    }
}

/// How a login ended. `WithPassword` only when the server accepted the stored password: a
/// key or agent login leaves a typed password unchecked, so it must not be saved.
#[derive(Debug, PartialEq, Eq)]
enum Login {
    /// Refused; `password_sent`: the stored password reached the server and was not accepted.
    Failed {
        password_sent: bool,
    },
    /// The connection went away before the server answered the password.
    Closed,
    /// The user gave no answer to the server's question.
    Cancelled,
    /// The user's answers were not accepted, and no stored password is in question.
    Refused,
    WithoutPassword,
    WithPassword,
    WithCertificate {
        valid_until: Option<u64>,
    },
}

fn protocol(e: russh::Error) -> Error {
    Error::Protocol(e.to_string())
}

/// Reads and decodes a private key file. Only a regular file up to [`MAX_KEY_FILE`] is read.
pub fn load_key(k: &KeyFile) -> Result<PrivateKey, Error> {
    let shown = k.path.display();
    let meta = std::fs::metadata(&k.path).map_err(|e| Error::KeyFile(format!("{shown}: {e}")))?;
    if !meta.is_file() {
        return Err(Error::KeyFile(tr!(
            "{shown}: to nie jest zwykły plik",
            "{shown}: not a regular file"
        )));
    }
    if meta.len() > MAX_KEY_FILE {
        return Err(Error::KeyFile(tr!(
            "{shown}: plik jest za duży na klucz",
            "{shown}: the file is too large for a key"
        )));
    }
    let text = read_secret(&k.path).map_err(|e| Error::KeyFile(format!("{shown}: {e}")))?;
    let pass = k.passphrase.as_ref().map(|p| p.as_str());
    match russh::keys::decode_secret_key(&text, pass) {
        Ok(key) => Ok(key),
        Err(russh::keys::Error::KeyIsEncrypted) => Err(Error::KeyPassphrase { wrong: false }),
        Err(_) if pass.is_none() && looks_encrypted(&text) => {
            Err(Error::KeyPassphrase { wrong: false })
        }
        Err(_) if pass.is_some() => Err(Error::KeyPassphrase { wrong: true }),
        Err(e) => Err(Error::KeyFile(tr!(
            "{shown}: to nie jest obsługiwany klucz prywatny ({e})",
            "{shown}: not a supported private key ({e})"
        ))),
    }
}

/// PEM ("Proc-Type: 4,ENCRYPTED") and PuTTY ("Encryption: aes256-cbc") mark encrypted keys.
fn looks_encrypted(text: &str) -> bool {
    text.contains("ENCRYPTED")
        || text
            .lines()
            .any(|l| l.starts_with("Encryption:") && !l.trim_end().ends_with("none"))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn valid_at(cert: &Certificate, now: u64) -> bool {
    cert.valid_after() <= now && now < cert.valid_before()
}

/// `<key>-cert.pub`, as `ssh-keygen -s` names it.
fn beside(key: &Path) -> PathBuf {
    let mut name = key.as_os_str().to_os_string();
    name.push("-cert.pub");
    name.into()
}

/// A user certificate file: like a key, only a regular file up to [`MAX_KEY_FILE`].
fn load_cert(path: &Path) -> Result<Certificate, String> {
    let shown = path.display();
    let meta = std::fs::metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    if !meta.is_file() || meta.len() > MAX_KEY_FILE {
        return Err(tr!(
            "{shown}: to nie jest plik certyfikatu",
            "{shown}: not a certificate file"
        ));
    }
    let text = read_secret(path).map_err(|e| format!("{shown}: {e}"))?;
    Certificate::from_openssh(text.trim())
        .ok()
        .filter(|c| c.cert_type().is_user())
        .ok_or_else(|| {
            tr!(
                "{shown}: to nie jest certyfikat użytkownika",
                "{shown}: not a user certificate"
            )
        })
}

/// The certificate file of one hop, read before anything goes over the network.
#[derive(Default)]
struct UserCert {
    /// Valid now; offered only with the key it was issued for.
    cert: Option<Certificate>,
    /// Why it is not offered.
    note: Option<String>,
}

/// A certificate the user named must be usable; one found beside a key is skipped if not.
fn user_cert(hop: &Hop, key: Option<&PrivateKey>) -> Result<UserCert, Error> {
    let (path, named) = match &hop.cert {
        Cert::Off => return Ok(UserCert::default()),
        Cert::File(path) => (path.clone(), true),
        Cert::Detect => {
            let default = hop.default_key.as_ref().filter(|_| hop.password.is_none());
            match hop.key.as_ref().map(|k| &k.path).or(default) {
                Some(key) => (beside(key), false),
                None => return Ok(UserCert::default()),
            }
        }
    };
    let loaded = load_cert(&path).and_then(|cert| {
        if key.is_some_and(|k| k.public_key().key_data() != cert.public_key()) {
            let shown = path.display();
            return Err(tr!(
                "{shown}: certyfikat jest dla innego klucza",
                "{shown}: the certificate is for another key"
            ));
        }
        Ok(cert)
    });
    let cert = match loaded {
        Ok(cert) => cert,
        Err(e) if named => return Err(Error::KeyFile(e)),
        Err(_) => return Ok(UserCert::default()),
    };
    let now = unix_now();
    if valid_at(&cert, now) {
        return Ok(UserCert {
            cert: Some(cert),
            note: None,
        });
    }
    let note = if now < cert.valid_after() {
        let day = date(cert.valid_after());
        tr!(
            "certyfikat działa dopiero od {day}",
            "the certificate is not valid before {day}"
        )
    } else {
        let day = date(cert.valid_before());
        tr!(
            "certyfikat wygasł {day}",
            "the certificate expired on {day}"
        )
    };
    Ok(UserCert {
        cert: None,
        note: Some(note),
    })
}

/// `YYYY-MM-DD` (UTC) of a Unix time: days to civil date, proleptic Gregorian.
fn date(time: u64) -> String {
    let z = time / 86_400 + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertState {
    Ok,
    Expired,
    NotYet,
    /// Issued for another key.
    Mismatch,
    Unreadable,
}

/// What a host's certificate file says now, for showing it.
#[derive(Debug, PartialEq, Eq)]
pub struct CertInfo {
    pub path: PathBuf,
    /// Unix seconds; `None`: unreadable, or valid forever.
    pub valid_until: Option<u64>,
    pub state: CertState,
}

/// `None`: there is no certificate (off, or none beside the key).
pub fn cert_info(key: Option<&Path>, cert: &Cert) -> Option<CertInfo> {
    let path = match cert {
        Cert::Off => return None,
        Cert::File(path) => path.clone(),
        Cert::Detect => beside(key?),
    };
    if *cert == Cert::Detect && !path.exists() {
        return None;
    }
    let Ok(cert) = load_cert(&path) else {
        return Some(CertInfo {
            path,
            valid_until: None,
            state: CertState::Unreadable,
        });
    };
    // An OpenSSH key shows its public half even when encrypted; other encrypted kinds do
    // not, and then nothing is claimed about a mismatch.
    let public = key.and_then(|k| {
        // As `load_key`: opening a FIFO would hang.
        std::fs::metadata(k)
            .ok()
            .filter(|m| m.is_file() && m.len() <= MAX_KEY_FILE)?;
        let text = read_secret(k).ok()?;
        PrivateKey::from_openssh(text.as_str())
            .ok()
            .or_else(|| russh::keys::decode_secret_key(&text, None).ok())
            .map(|k| k.public_key().clone())
    });
    let now = unix_now();
    let state = if public.is_some_and(|p| p.key_data() != cert.public_key()) {
        CertState::Mismatch
    } else if now < cert.valid_after() {
        CertState::NotYet
    } else if now >= cert.valid_before() {
        CertState::Expired
    } else {
        CertState::Ok
    };
    Some(CertInfo {
        path,
        valid_until: until(&cert),
        state,
    })
}

fn until(cert: &Certificate) -> Option<u64> {
    Some(cert.valid_before()).filter(|t| *t != u64::MAX)
}

/// The file's text in a buffer that is wiped when dropped (capacity reserved up front).
fn read_secret(path: &Path) -> std::io::Result<Zeroizing<String>> {
    use std::io::Read as _;
    let mut text = Zeroizing::new(String::with_capacity(MAX_KEY_FILE as usize));
    std::fs::File::open(path)?
        .take(MAX_KEY_FILE)
        .read_to_string(&mut text)?;
    Ok(text)
}

/// Longest wait for the system's Kerberos library, which may be asking a KDC.
const MAX_KERBEROS_WAIT: Duration = Duration::from_secs(7);

/// `gssapi-with-mic` with the system's ticket.
struct Gss {
    /// Away while a call runs; gone for good once one is given up on.
    context: Option<gss::Context>,
    /// What is left of the time for the library's calls.
    left: Duration,
    failed: Option<String>,
}

#[derive(Debug)]
struct GssFailed;

impl From<russh::SendError> for GssFailed {
    fn from(_: russh::SendError) -> Self {
        GssFailed
    }
}

impl Gss {
    /// Runs a blocking call of the library off the async threads, within the time left.
    async fn call<T: Send + 'static>(
        &mut self,
        run: impl FnOnce() -> Result<T, gss::Error> + Send + 'static,
    ) -> Result<T, GssFailed> {
        let started = std::time::Instant::now();
        let done = tokio::time::timeout(self.left, tokio::task::spawn_blocking(run)).await;
        self.left = self.left.saturating_sub(started.elapsed());
        match done {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(e))) => Err(self.fail(e.0)),
            _ => Err(self.fail(trs!("brak odpowiedzi na czas", "no answer in time").into())),
        }
    }

    fn fail(&mut self, why: String) -> GssFailed {
        self.failed = Some(why);
        GssFailed
    }
}

impl russh::GssapiAuthenticator for Gss {
    type Error = GssFailed;

    async fn gssapi_step(
        &mut self,
        mechanism: Option<Vec<u8>>,
        token: Option<Vec<u8>>,
        mic_data: Vec<u8>,
    ) -> Result<russh::GssapiStep, GssFailed> {
        let mut context = match self.context.take() {
            Some(c) if mechanism.is_none_or(|m| m == gss::KRB5_OID_DER) => c,
            _ => {
                let why = trs!("zła odpowiedź serwera", "bad answer from the server");
                return Err(self.fail(why.into()));
            }
        };
        let (context, token, mic) = self
            .call(move || {
                let (token, done) = context.step(token.as_deref().unwrap_or_default())?;
                let mic = done.then(|| context.mic(&mic_data)).transpose()?;
                Ok((context, token, mic))
            })
            .await?;
        self.context = Some(context);
        Ok(match mic {
            None => russh::GssapiStep::Continue { token },
            Some(mic) => russh::GssapiStep::Complete {
                token: (!token.is_empty()).then_some(token),
                mic: Some(mic),
            },
        })
    }

    async fn gssapi_error(&mut self, _: russh::GssapiError) {}
}

/// `Err`: why not; the connection is still good for the next method.
async fn kerberos_login(
    h: &mut client::Handle<Client>,
    user: &str,
    host: &str,
    k: &Kerberos,
    wait: Duration,
) -> Result<Option<MethodSet>, String> {
    let service = format!("host@{}", k.name.as_deref().unwrap_or(host));
    let (realm, delegate) = (k.realm.clone(), k.delegate);
    let mut gss = Gss {
        context: None,
        left: wait,
        failed: None,
    };
    let context = gss
        .call(move || gss::Context::new(&service, realm.as_deref(), delegate))
        .await;
    if let Ok(context) = context {
        gss.context = Some(context);
        let mechanisms = vec![gss::KRB5_OID_DER.to_vec()];
        let result = h
            .authenticate_gssapi_with_mic(user, mechanisms, &mut gss)
            .await;
        match result {
            Ok(AuthResult::Success) => return Ok(None),
            Ok(AuthResult::Failure {
                partial_success: true,
                remaining_methods,
            }) => return Ok(Some(remaining_methods)),
            _ => {}
        }
    }
    Err(match gss.failed {
        Some(why) => format!("Kerberos: {why}"),
        None => trs!(
            "serwer odrzucił logowanie Kerberos",
            "the server refused the Kerberos sign-in"
        )
        .into(),
    })
}

/// Rounds of one keyboard-interactive login (a password change takes about six), and
/// questions in one round.
const MAX_ROUNDS: usize = 12;
const MAX_PROMPTS: usize = 8;
/// How long a question waits for the user.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(300);

/// Runs `f` for at most `limit`, not counting the time `asking` is true.
async fn within<F: Future>(
    limit: Duration,
    asking: &mut watch::Receiver<bool>,
    f: F,
) -> Option<F::Output> {
    let mut f = std::pin::pin!(f);
    let mut left = limit;
    loop {
        let waiting = *asking.borrow_and_update();
        let started = tokio::time::Instant::now();
        tokio::select! {
            r = &mut f => return Some(r),
            _ = asking.changed() => {}
            () = tokio::time::sleep(left), if !waiting => return None,
        }
        if !waiting {
            left = left.saturating_sub(started.elapsed());
        }
    }
}

struct Asker<'a> {
    ask: Option<&'a Ask>,
    hop: usize,
    asking: &'a watch::Sender<bool>,
}

/// A method that did not fail: it logged in, or it counted and the server wants more.
enum Tried {
    In(Login),
    More(MethodSet),
}

fn tried(result: Result<AuthResult, impl Sized>, login: Login) -> Option<Tried> {
    match result {
        Ok(AuthResult::Success) => Some(Tried::In(login)),
        Ok(AuthResult::Failure {
            partial_success: true,
            remaining_methods,
        }) => Some(Tried::More(remaining_methods)),
        _ => None,
    }
}

/// Whether `method` may come next: any before a partial success, then only what was named.
fn wants(more: &Option<MethodSet>, method: MethodKind) -> bool {
    more.as_ref().is_none_or(|m| m.contains(&method))
}

/// Kerberos first, when on. Then the key file (its certificate before the plain key), agent
/// keys, the stored password, and keyboard-interactive: many older servers such as AIX use it
/// for passwords, and one-time codes and forced password changes come through it.
/// `notes`: why something was not used.
#[allow(clippy::too_many_arguments)]
async fn login(
    h: &mut client::Handle<Client>,
    hop: &Hop,
    key: Option<&PrivateKey>,
    cert: &UserCert,
    use_agent: bool,
    kerberos_wait: Duration,
    asker: &Asker<'_>,
    notes: &mut Vec<String>,
) -> Login {
    let user = hop.target.user.as_str();
    let mut password = hop.password.as_ref();
    let cert = cert.cert.as_ref();
    // What the server still wants after a method it accepted only in part.
    let mut more = None;
    if let Some(k) = &hop.kerberos {
        match kerberos_login(h, user, &hop.target.host, k, kerberos_wait).await {
            Ok(None) => return Login::WithoutPassword,
            Ok(Some(methods)) => more = Some(methods),
            Err(why) => {
                notes.push(why);
                // Kerberos only: no key, certificate, agent or password instead.
                if !k.fallback {
                    return Login::Failed {
                        password_sent: false,
                    };
                }
            }
        }
        if !k.fallback {
            password = None;
        }
    }
    if more.is_none() {
        match keys_login(h, hop, key, cert, use_agent, notes).await {
            Some(Tried::In(login)) => return login,
            Some(Tried::More(methods)) => more = Some(methods),
            None => {}
        }
    }
    // The password was accepted as one of several methods; or reached the server and was not.
    let mut accepted = false;
    let mut refused = false;
    if let Some(password) = password
        && wants(&more, MethodKind::Password)
    {
        // russh 0.65 wipes this copy (`auth::Method::Password` zeroizes on drop).
        match h.authenticate_password(user, password.as_str()).await {
            Ok(AuthResult::Success) => return Login::WithPassword,
            Ok(AuthResult::Failure {
                partial_success: true,
                remaining_methods,
            }) => {
                accepted = true;
                more = Some(remaining_methods);
            }
            Ok(_) => refused = true,
            Err(_) => return Login::Closed,
        }
    }
    let failed = |password_sent| Login::Failed { password_sent };
    if !wants(&more, MethodKind::KeyboardInteractive) {
        return failed(refused);
    }
    let Ok(mut reply) = h.authenticate_keyboard_interactive_start(user, None).await else {
        // The plain password was refused; the server offers nothing else.
        return failed(refused);
    };
    // The stored password answered a question; the user did; a new password was asked for.
    let (mut sent, mut answered, mut changed) = (false, false, false);
    // What rounds without a question said, for the next one.
    let mut said = String::new();
    for _ in 0..MAX_ROUNDS {
        // Only an answer with the password counts (a server may let anyone in here), and a
        // changed one is no longer the password.
        let login = |sent: bool, changed: bool| match (sent || accepted) && !changed {
            true => Login::WithPassword,
            false => Login::WithoutPassword,
        };
        match reply {
            KeyboardInteractiveAuthResponse::Success => return login(sent, changed),
            KeyboardInteractiveAuthResponse::Failure {
                partial_success,
                remaining_methods,
            } => {
                if partial_success {
                    let next = Some(remaining_methods);
                    if let Some(password) = password.filter(|_| !accepted)
                        && wants(&next, MethodKind::Password)
                        && h.authenticate_password(user, password.as_str())
                            .await
                            .is_ok_and(|r| r.success())
                    {
                        return login(true, changed);
                    }
                    // Kerberos only: no key or agent after a partial success either.
                    if wants(&next, MethodKind::PublicKey)
                        && hop.kerberos.as_ref().is_none_or(|k| k.fallback)
                        && let Some(Tried::In(login)) =
                            keys_login(h, hop, key, cert, use_agent, notes).await
                    {
                        return login;
                    }
                    // The answers were right: what is missing is a password.
                    return failed(false);
                }
                if answered && !sent && !refused {
                    return Login::Refused;
                }
                return failed(sent || refused);
            }
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let wants_password =
                    matches!(&prompts[..], [p] if !p.echo && asks_for_password(&p.prompt));
                let answers = if prompts.is_empty() {
                    for text in [name, instructions] {
                        if !text.trim().is_empty() && said.len() < MAX_TEXT {
                            said.push_str(&text);
                            said.push('\n');
                        }
                    }
                    Vec::new()
                } else if wants_password && !sent && !accepted && password.is_some() {
                    sent = true;
                    // shortcut: russh 0.65 keeps keyboard-interactive answers in plain
                    // `Vec<String>` it never wipes (client/encrypted.rs, `AuthInfoResponse`),
                    // so this copy and the typed ones stay in freed memory; upgrade when
                    // russh takes zeroizing answers.
                    password.iter().map(|p| p.to_string()).collect()
                } else if wants_password && sent && !changed {
                    return failed(true);
                } else if wants_password && password.is_none() && more.is_none() && !answered {
                    // Nothing typed yet: the usual login window, which can save it.
                    return failed(false);
                } else {
                    // A question the stored password does not answer.
                    let Some(ask) = asker.ask.filter(|_| prompts.len() <= MAX_PROMPTS) else {
                        return failed(sent || refused);
                    };
                    changed |= prompts.iter().any(|p| asks_for_new(&p.prompt));
                    let question = Question {
                        hop: asker.hop,
                        name: clean(&name, MAX_LINE),
                        instructions: clean(&format!("{said}{instructions}"), MAX_TEXT),
                        prompts: prompts
                            .iter()
                            .map(|p| Prompt {
                                text: clean(&p.prompt, MAX_LINE),
                                echo: p.echo,
                            })
                            .collect(),
                    };
                    said.clear();
                    asker.asking.send_replace(true);
                    let typed = tokio::time::timeout(ANSWER_TIMEOUT, ask(question)).await;
                    asker.asking.send_replace(false);
                    match typed {
                        Ok(Some(typed)) if typed.len() == prompts.len() => {
                            answered = true;
                            typed.iter().map(|a| a.to_string()).collect()
                        }
                        _ => return Login::Cancelled,
                    }
                };
                match h.authenticate_keyboard_interactive_respond(answers).await {
                    Ok(r) => reply = r,
                    // Gone after the password was sent (e.g. "too many authentication
                    // failures"): it was refused, not unchecked.
                    Err(_) if answered && !sent && !refused => return Login::Refused,
                    Err(_) if sent || answered => return failed(sent || refused),
                    Err(_) => return Login::Closed,
                }
            }
        }
    }
    failed(sent || refused)
}

/// The key file (or the default key), then the agent's keys.
async fn keys_login(
    h: &mut client::Handle<Client>,
    hop: &Hop,
    key: Option<&PrivateKey>,
    cert: Option<&Certificate>,
    use_agent: bool,
    notes: &mut Vec<String>,
) -> Option<Tried> {
    let user = hop.target.user.as_str();
    // Whether the certificate had a key to go with.
    let mut offered = false;
    if let Some(key) = key
        && let Some(done) = key_login(h, user, key, cert).await
    {
        return Some(done);
    }
    // With no key file and no password the default key goes before the agent: an agent
    // holding many keys would use up the server's MaxAuthTries before it was tried.
    if key.is_none()
        && hop.password.is_none()
        && let Some(path) = &hop.default_key
    {
        let file = KeyFile {
            path: path.clone(),
            passphrase: None,
        };
        if let Ok(key) = load_key(&file) {
            offered |= cert.is_some_and(|c| c.public_key() == key.public_key().key_data());
            if let Some(done) = key_login(h, user, &key, cert).await {
                return Some(done);
            }
        }
    }
    // With a key file its certificate has been tried already: once is enough for `MaxAuthTries`.
    if use_agent
        && let Some(done) = agent_login(h, user, cert.filter(|_| key.is_none()), &mut offered).await
    {
        return Some(done);
    }
    // A named certificate (with a key file, `user_cert` has checked the two).
    if key.is_none() && cert.is_some() && !offered && matches!(hop.cert, Cert::File(_)) {
        notes.push(
            trs!(
                "certyfikat nie pasuje do żadnego klucza",
                "the certificate matches no key"
            )
            .into(),
        );
    }
    None
}

/// Longest name or prompt, and instructions, of a server that are shown.
const MAX_LINE: usize = 200;
const MAX_TEXT: usize = 2000;

/// A server's text as plain text: at most `max` characters, only line breaks of the control
/// characters, nothing that reorders the line it is shown in.
fn clean(text: &str, max: usize) -> String {
    text.chars()
        .filter(|&c| {
            c == '\n'
                || !(c.is_control()
                    || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        })
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Asks for a new password (or to repeat it): the stored one is about to be out of date.
fn asks_for_new(prompt: &str) -> bool {
    prompt
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| ["new", "retype", "nowe"].contains(&w))
}

/// A hidden prompt asking for the login password ("Password:", "root's Password:",
/// "Hasło:"), not for a new or repeated one or a one-time code. An empty prompt counts:
/// some servers send no text.
fn asks_for_password(prompt: &str) -> bool {
    // Whole words, without user@host or host names ("Password for root@old.example:").
    let lower = prompt.to_lowercase();
    let words: Vec<&str> = lower
        .split_whitespace()
        .filter(|t| !t.contains('@') && !t.contains('.'))
        .flat_map(|t| t.split(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    let password = words.is_empty()
        || words.iter().any(|w| {
            [
                "password",
                "passwort",
                "hasło",
                "haslo",
                "contraseña",
                "senha",
            ]
            .contains(w)
        })
        || lower.contains("mot de passe");
    let other = words.iter().any(|w| {
        [
            "new",
            "again",
            "retype",
            "re",
            "confirm",
            "old",
            "current",
            "nowe",
            "ponownie",
            "powtórz",
            "stare",
            "code",
            "kod",
            "token",
            "otp",
            "pin",
            "passcode",
            "verification",
            "weryfikacyjny",
            "one",
            "time",
            "onetime",
            "oath",
            "factor",
            "sms",
            "jednorazowe",
            "jednorazowy",
            "neues",
        ]
        .contains(w)
    });
    password && !other
}

/// The certificate issued for this key first (if any), then the key alone. Each try counts
/// towards the server's `MaxAuthTries`.
async fn key_login(
    h: &mut client::Handle<Client>,
    user: &str,
    key: &PrivateKey,
    cert: Option<&Certificate>,
) -> Option<Tried> {
    let hash = rsa_hash(h, key.public_key()).await;
    let with_hash = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), hash);
    if let Some(cert) = cert.filter(|c| c.public_key() == key.public_key().key_data()) {
        let result = h
            .authenticate_openssh_cert(user, with_hash.clone(), cert.clone())
            .await;
        let login = Login::WithCertificate {
            valid_until: until(cert),
        };
        if let Some(done) = tried(result, login) {
            return Some(done);
        }
    }
    let result = h.authenticate_publickey(user, with_hash).await;
    tried(result, Login::WithoutPassword)
}

async fn agent_login(
    h: &mut client::Handle<Client>,
    user: &str,
    cert: Option<&Certificate>,
    offered: &mut bool,
) -> Option<Tried> {
    #[cfg(unix)]
    if let Ok(agent) = AgentClient::connect_env().await {
        return try_agent_keys(h, user, cert, offered, agent).await;
    }
    #[cfg(windows)]
    if let Ok(agent) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
        return try_agent_keys(h, user, cert, offered, agent).await;
    }
    None
}

/// `file`: the hop's certificate file, offered too when the agent holds its key.
async fn try_agent_keys<R>(
    h: &mut client::Handle<Client>,
    user: &str,
    file: Option<&Certificate>,
    offered: &mut bool,
    mut agent: AgentClient<R>,
) -> Option<Tried>
where
    R: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    for identity in agent.request_identities().await.ok()? {
        *offered |= file.is_some_and(|c| {
            let held = match &identity {
                AgentIdentity::PublicKey { key, .. } => key.key_data(),
                AgentIdentity::Certificate { certificate, .. } => certificate.public_key(),
            };
            c.public_key() == held
        });
        let (cert, key) = match identity {
            AgentIdentity::PublicKey { key, .. } => {
                let cert = file.filter(|c| c.public_key() == key.key_data()).cloned();
                (cert, Some(key))
            }
            AgentIdentity::Certificate { certificate, .. } => {
                let usable =
                    certificate.cert_type().is_user() && valid_at(&certificate, unix_now());
                (usable.then_some(certificate), None)
            }
        };
        if let Some(cert) = cert {
            let public = PublicKey::new(cert.public_key().clone(), "");
            let hash = rsa_hash(h, &public).await;
            let valid_until = until(&cert);
            let result = h
                .authenticate_certificate_with(user, cert, hash, &mut agent)
                .await;
            if let Some(done) = tried(result, Login::WithCertificate { valid_until }) {
                return Some(done);
            }
        }
        let Some(key) = key else {
            continue;
        };
        let hash = rsa_hash(h, &key).await;
        let result = h
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await;
        if let Some(done) = tried(result, Login::WithoutPassword) {
            return Some(done);
        }
    }
    None
}

async fn rsa_hash(h: &client::Handle<Client>, key: &PublicKey) -> Option<HashAlg> {
    if !key.algorithm().is_rsa() {
        return None;
    }
    h.best_supported_rsa_hash().await.ok().flatten().flatten()
}

/// A running shell. Split it to read and write from different tasks.
pub struct Session {
    /// Per hop (bastions first): the server accepted the stored password. `false` when a key
    /// or the agent logged in, even if a password was given (it was never checked).
    pub password_used: Vec<bool>,
    /// The certificate that logged in to the target runs out then (Unix seconds; `None`: no
    /// certificate, or one valid forever).
    pub cert_valid_until: Option<u64>,
    /// The target runs this old OpenSSH (see [`old_openssh`]).
    pub old_openssh: Option<String>,
    pub output: Output,
    pub input: Input,
}

pub struct Output {
    read: ChannelReadHalf,
    /// The server ended the shell (exit status, EOF or close): not a dropped connection.
    ended: bool,
    /// What became of the port forwards, shown before the first output.
    notes: Option<Vec<u8>>,
}

impl Output {
    /// Next chunk of terminal output (stdout and stderr), or `None` once the shell is gone.
    pub async fn next(&mut self) -> Option<Vec<u8>> {
        if let Some(notes) = self.notes.take() {
            return Some(notes);
        }
        loop {
            match self.read.wait().await? {
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    return Some(data.to_vec());
                }
                ChannelMsg::Close => {
                    self.ended = true;
                    return None;
                }
                ChannelMsg::Eof | ChannelMsg::ExitStatus { .. } | ChannelMsg::ExitSignal { .. } => {
                    self.ended = true;
                }
                _ => {}
            }
        }
    }

    /// After `next` gave `None`: the connection went away without the shell ending (network,
    /// keepalive), rather than the user logging out.
    pub fn dropped(&self) -> bool {
        !self.ended
    }
}

/// Most of a command's stderr that is kept.
pub const MAX_STDERR: usize = 2 * 1024;

/// What a command of [`Input::exec`] said.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Ran {
    pub out: Vec<u8>,
    pub err: Vec<u8>,
    /// `None`: the server told no exit status (a signal, or it does not say).
    pub status: Option<u32>,
}

/// Why [`Input::exec`] has no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum ExecError {
    Refused,
    Timeout,
    TooLarge,
    Lost,
}

pub struct Input {
    handle: Arc<client::Handle<Client>>,
    /// Kept alive for the tunnel; disconnected after the target.
    bastions: Vec<client::Handle<Client>>,
    write: ChannelWriteHalf<client::Msg>,
    listeners: Listeners,
    remote: Remote,
    /// Rules are turned on and off one at a time.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// [`Options::timeout`], for `-R` requests.
    timeout: Duration,
}

impl Input {
    pub fn tunnels(&self) -> Arc<Tunnels> {
        self.listeners.0.clone()
    }

    /// Turns rule `at` of [`Input::tunnels`] on or off; off also ends its connections. A
    /// failure is left in the rule, the session goes on. The future holds no borrow, so that
    /// it can run beside the terminal.
    pub fn set_tunnel(&self, at: usize, on: bool) -> impl Future<Output = ()> + Send + use<> {
        let handle = self.handle.clone();
        let (tunnels, remote) = (self.tunnels(), self.remote.clone());
        let (turn, timeout) = (self.turn.clone(), self.timeout);
        async move {
            let _turn = turn.lock().await;
            let (forward, was, listener) = {
                let mut table = tunnels.table();
                if table.closed {
                    return;
                }
                let Some(rule) = table.rules.get_mut(at) else {
                    return;
                };
                if on && rule.on {
                    return;
                }
                (rule.forward.clone(), rule.on, rule.listener.take())
            };
            if on {
                let started = start_rule(&handle, &remote, &forward, timeout).await;
                tunnels.started(at, started);
                return;
            }
            let mut error = None;
            if let Some(task) = listener {
                task.abort();
                // The port is free once the task is gone, not once it is told to go.
                let _ = task.await;
            } else if was {
                let port = u32::from(forward.bind_port);
                remote
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|(p, ..)| *p != port);
                let cancel = handle.cancel_tcpip_forward(remote_bind(&forward), port);
                error = match tokio::time::timeout(timeout, cancel).await {
                    Ok(Ok(())) => None,
                    Ok(Err(_)) => Some(Why::Refused),
                    Err(_) => Some(Why::NoAnswer),
                };
            }
            if let Some(rule) = tunnels.table().rules.get_mut(at) {
                (rule.on, rule.error) = (false, error);
            }
        }
    }

    pub async fn send(&self, bytes: &[u8]) -> Result<(), Error> {
        self.write.data(bytes).await.map_err(protocol)
    }

    pub async fn resize(&self, cols: u32, rows: u32) -> Result<(), Error> {
        self.write
            .window_change(cols, rows, 0, 0)
            .await
            .map_err(protocol)
    }

    /// A second channel on this connection with the SFTP subsystem (file transfers), through
    /// the same bastions. It ends with the connection.
    pub async fn sftp(&self) -> Result<Stream, Error> {
        let open = async {
            let channel = self.handle.channel_open_session().await?;
            channel.request_subsystem(false, "sftp").await?;
            Ok::<_, russh::Error>(channel.into_stream())
        };
        tokio::time::timeout(CONNECT_TIMEOUT, open)
            .await
            .map_err(|_| Error::Network("the server did not open SFTP in time".into()))?
            .map_err(|_| Error::Network("the server refused SFTP".into()))
    }

    /// Runs `command` on a channel of its own; `stdin` (if any) goes to it, then EOF. Stdout
    /// over `limit` bytes and more than `timeout` are errors; of stderr the first
    /// [`MAX_STDERR`] bytes are kept. The caller answers for `command`: nothing from the page or
    /// the server may go into it unchecked. The future holds no borrow, so that it can run
    /// beside the terminal.
    pub fn exec(
        &self,
        command: String,
        stdin: Option<Vec<u8>>,
        limit: usize,
        timeout: Duration,
    ) -> impl Future<Output = Result<Ran, ExecError>> + Send + use<> {
        let handle = self.handle.clone();
        async move {
            let until = tokio::time::Instant::now() + timeout;
            let mut channel =
                match tokio::time::timeout_at(until, handle.channel_open_session()).await {
                    Ok(Ok(channel)) => channel,
                    Ok(Err(russh::Error::ChannelOpenFailure(_))) => return Err(ExecError::Refused),
                    Ok(Err(_)) => return Err(ExecError::Lost),
                    Err(_) => return Err(ExecError::Timeout),
                };
            let run = async {
                channel
                    .exec(true, command)
                    .await
                    .map_err(|_| ExecError::Lost)?;
                let mut ran = Ran::default();
                let mut stdin = stdin;
                loop {
                    match channel.wait().await.ok_or(ExecError::Lost)? {
                        ChannelMsg::Failure => return Err(ExecError::Refused),
                        // Stdin only once the command runs: before, the server may give the
                        // channel no window, and a refusal would look like a timeout.
                        ChannelMsg::Success => {
                            if let Some(bytes) = stdin.take() {
                                // A shell may end before it has read everything.
                                let _ = channel.data(&bytes[..]).await;
                                let _ = channel.eof().await;
                            }
                        }
                        ChannelMsg::Data { data } if ran.out.len() + data.len() > limit => {
                            return Err(ExecError::TooLarge);
                        }
                        ChannelMsg::Data { data } => ran.out.extend_from_slice(&data),
                        ChannelMsg::ExtendedData { data, .. } => {
                            let room = MAX_STDERR - ran.err.len();
                            ran.err.extend_from_slice(&data[..data.len().min(room)]);
                        }
                        ChannelMsg::ExitStatus { exit_status } => ran.status = Some(exit_status),
                        ChannelMsg::Close => return Ok(ran),
                        _ => {}
                    }
                }
            };
            let ran = tokio::time::timeout_at(until, run)
                .await
                .unwrap_or(Err(ExecError::Timeout));
            // A connection that takes nothing must not hold the answer back.
            let _ = tokio::time::timeout(Duration::from_secs(2), channel.close()).await;
            ran
        }
    }

    /// Runs `command` in a terminal on a channel of its own. The caller answers for `command`,
    /// as with [`Input::exec`]. The future holds no borrow.
    pub fn terminal(
        &self,
        command: String,
        term: &'static str,
        cols: u32,
        rows: u32,
    ) -> impl Future<Output = Result<(Terminal, Output), ExecError>> + Send + use<> {
        let handle = self.handle.clone();
        async move {
            let until = tokio::time::Instant::now() + CONNECT_TIMEOUT;
            let mut channel =
                match tokio::time::timeout_at(until, handle.channel_open_session()).await {
                    Ok(Ok(channel)) => channel,
                    Ok(Err(russh::Error::ChannelOpenFailure(_))) => return Err(ExecError::Refused),
                    Ok(Err(_)) => return Err(ExecError::Lost),
                    Err(_) => return Err(ExecError::Timeout),
                };
            let run = async {
                channel
                    .request_pty(false, term, cols, rows, 0, 0, &[])
                    .await
                    .map_err(|_| ExecError::Lost)?;
                channel
                    .exec(true, command)
                    .await
                    .map_err(|_| ExecError::Lost)?;
                loop {
                    match channel.wait().await {
                        Some(ChannelMsg::Success) => return Ok(()),
                        Some(ChannelMsg::Failure) => return Err(ExecError::Refused),
                        Some(ChannelMsg::Close) | None => return Err(ExecError::Lost),
                        _ => {}
                    }
                }
            };
            let ran = tokio::time::timeout_at(until, run)
                .await
                .unwrap_or(Err(ExecError::Timeout));
            if let Err(e) = ran {
                // A late answer must not leave the command running unseen.
                let _ = tokio::time::timeout(Duration::from_secs(2), channel.close()).await;
                return Err(e);
            }
            let (read, write) = channel.split();
            let output = Output {
                read,
                ended: false,
                notes: None,
            };
            Ok((Terminal { write }, output))
        }
    }

    pub async fn close(&self) {
        let _ = self.write.close().await;
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
        for b in self.bastions.iter().rev() {
            let _ = b.disconnect(Disconnect::ByApplication, "", "en").await;
        }
    }
}

/// The writing side of [`Input::terminal`].
pub struct Terminal {
    write: ChannelWriteHalf<client::Msg>,
}

impl Terminal {
    pub async fn send(&self, bytes: &[u8]) -> Result<(), Error> {
        self.write.data(bytes).await.map_err(protocol)
    }

    pub async fn resize(&self, cols: u32, rows: u32) -> Result<(), Error> {
        self.write
            .window_change(cols, rows, 0, 0)
            .await
            .map_err(protocol)
    }

    /// The channel only: the connection stays.
    pub async fn close(&self) {
        let _ = self.write.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_forwarded_port_is_never_taken_over_but_is_free_again_at_once() {
        use tokio::io::AsyncReadExt as _;
        for every in ["0.0.0.0:0", "[::]:0"] {
            // No IPv6 here: nothing to take over.
            let Ok(service) = std::net::TcpListener::bind(every) else {
                continue;
            };
            let port = service.local_addr().unwrap().port();
            assert!(
                listen("127.0.0.1", port).await.is_err() || cfg!(windows) && every != "0.0.0.0:0",
                "{every}"
            );
        }

        // This side closes first, so the port is left in TIME_WAIT, as after a dropped session.
        let l = listen("127.0.0.1", 0).await.unwrap();
        let port = l.local_addr().unwrap().port();
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        drop(l.accept().await.unwrap());
        assert_eq!(client.read(&mut [0; 1]).await.unwrap(), 0);
        drop((client, l));
        listen("127.0.0.1", port).await.unwrap();
    }

    #[test]
    fn key_types_as_ssh_keygen_names_them() {
        let rsa = Algorithm::Rsa {
            hash: Some(russh::keys::HashAlg::Sha512),
        };
        let p256 = Algorithm::Ecdsa {
            curve: russh::keys::EcdsaCurve::NistP256,
        };
        assert_eq!(key_type(&rsa), "RSA");
        assert_eq!(key_type(&p256), "ECDSA");
        assert_eq!(key_type(&Algorithm::Ed25519), "ED25519");
        assert_eq!(key_type(&Algorithm::new("x-evil@example").unwrap()), "inny");
    }

    #[test]
    fn sha1_rsa_host_keys_only_in_legacy_mode() {
        let sha1 = Algorithm::Rsa { hash: None };
        assert!(!safe_preferred().key.contains(&sha1));
        assert!(
            safe_preferred()
                .key
                .iter()
                .any(|a| matches!(a, Algorithm::Rsa { hash: Some(_) }))
        );
        assert!(legacy_preferred().key.contains(&sha1));
    }

    #[test]
    fn large_dh_groups_stay_offered() {
        for p in [safe_preferred(), legacy_preferred()] {
            assert!(p.kex.contains(&kex::DH_G18_SHA512));
            assert!(p.kex.contains(&kex::DH_G16_SHA512));
        }
    }

    #[test]
    fn what_asks_for_the_password() {
        for ok in [
            "Password: ",
            "root's Password:",
            "Hasło:",
            "",
            "Passwort:",
            "Password for root@codeserver.old.example:",
            "(admin@10.0.0.5) Password:",
        ] {
            assert!(asks_for_password(ok), "{ok:?}");
        }
        for no in [
            "New password:",
            "Retype new password:",
            "Verification code:",
            "OTP:",
            "Enter PASSCODE:",
            "Nowe hasło:",
            "Re-enter password:",
            "One-time password (OATH) for `admin':",
            "Hasło jednorazowe:",
            "SMS password:",
        ] {
            assert!(!asks_for_password(no), "{no:?}");
        }
    }

    #[test]
    fn a_servers_text_is_cut_and_loses_what_is_not_text() {
        assert_eq!(clean(" a\x1b\r\u{202e}b\nc\u{7} ", 20), "ab\nc");
        assert_eq!(clean("ąęść", 2), "ąę");
    }
}
