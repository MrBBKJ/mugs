//! Proxmox VE: the machines of a server, their addresses, consoles, start and stop, with an
//! API token.
//!
//! Every request goes in this order: the address approved on this computer (the hosts file is
//! synced), the server's certificate pinned on this computer, and only then the token. It never
//! goes to the page or into a message.

use std::io::{Read as _, Write as _};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use model::{Kind, Secret};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{self, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, SignatureScheme, StreamOwned};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tauri::{Manager as _, State};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, TcpConnector, Transport,
    TransportAdapter,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::approvals::{self, Approved};
use crate::rdp::KnownCerts;
use crate::sessions::Sessions;
use crate::store::{PasswordChange, Store};

/// Proxmox's own port is 8006; an address without a port means HTTPS's.
const DEFAULT_PORT: u16 = 443;
const TIMEOUT: Duration = Duration::from_secs(15);
/// Some thousands of machines.
const MAX_BODY: u64 = 4 * 1024 * 1024;
const MAX_VMS: usize = 5000;
/// The interfaces of one machine, and how many of their addresses are offered.
const MAX_INTERFACES_BODY: u64 = 256 * 1024;
const MAX_ADDRESSES: usize = 32;

pub(crate) mod console;

type Res<T> = Result<T, ProxmoxError>;

#[derive(Serialize, Debug)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProxmoxError {
    /// The address is new or changed: ask, then call again with `approve` = `digest`.
    Approve {
        host: String,
        url: String,
        /// `host:port` the connection goes to.
        server: String,
        digest: String,
    },
    /// First connection: ask, then call again with `trust` = `fingerprint`.
    UnknownCert {
        server: String,
        fingerprint: String,
        /// The same as Proxmox shows it (`AB:CD:…`), to compare.
        hex: String,
    },
    /// Not the pinned certificate: it is removed in Settings, with the other server keys.
    ChangedCert {
        server: String,
        fingerprint: String,
        hex: String,
    },
    Failed {
        message: String,
    },
    /// The console: `session_cancel` came first.
    Cancelled,
}

fn failed(message: impl Into<String>) -> ProxmoxError {
    ProxmoxError::Failed {
        message: message.into(),
    }
}

/// `https://host[:port]`, nothing else (no path, user or query): the host as `check_address`
/// takes it (IPv6 without brackets) and the port.
pub(crate) fn parse_url(url: &str) -> Option<(String, u16)> {
    if url.len() > model::MAX_PROXMOX_URL {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        let (host, after) = v6.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        match after {
            "" => (host, None),
            _ => (host, Some(after.strip_prefix(':')?)),
        }
    } else {
        match rest.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        }
    };
    if model::check_address(host) != Ok(host) || host.contains('%') {
        return None;
    }
    let port = match port {
        Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => p.parse().ok().filter(|p| *p != 0)?,
        Some(_) => return None,
        None => DEFAULT_PORT,
    };
    Some((host.to_string(), port))
}

fn address(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// `user@realm!id=secret`, printable ASCII: it goes into a header.
fn token_shape(token: &str) -> bool {
    token.len() <= model::MAX_PROXMOX_TOKEN
        && token.bytes().all(|b| b.is_ascii_graphic())
        && token.split_once('=').is_some_and(|(id, secret)| {
            !secret.is_empty()
                && id.split_once('!').is_some_and(|(user, name)| {
                    !name.is_empty() && user.contains('@') && !user.starts_with('@')
                })
        })
}

// ---- TLS with a pinned certificate ----

/// `SHA256:…` as [`KnownCerts`] keeps it, and as Proxmox shows it.
fn fingerprints(hash: &[u8; 32]) -> (String, String) {
    let hex: Vec<String> = hash.iter().map(|b| format!("{b:02X}")).collect();
    let b64 = base64::engine::general_purpose::STANDARD_NO_PAD.encode(hash);
    (format!("SHA256:{b64}"), hex.join(":"))
}

/// Accepts the pinned certificate only (`None`: none at all, to see which one there is). The
/// pin replaces the name, chain and date checks, never the proof that the server has its key.
#[derive(Debug)]
struct Pin {
    expect: Option<String>,
    seen: Mutex<Option<[u8; 32]>>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Pin {
    fn seen(&self) -> Option<(String, String)> {
        let seen = *self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.map(|h| fingerprints(&h))
    }
}

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let hash: [u8; 32] = Sha256::digest(end_entity).into();
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(hash);
        if self.expect.as_deref() == Some(fingerprints(&hash).0.as_str()) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("certificate not pinned".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// ureq's own rustls connector takes no verifier: this one is the same with ours.
#[derive(Debug)]
struct PinnedTls {
    config: Arc<ClientConfig>,
    name: ServerName<'static>,
}

impl<In: Transport> Connector<In> for PinnedTls {
    type Out = PinnedStream;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<PinnedStream>, ureq::Error> {
        let Some(tcp) = chained else {
            return Ok(None);
        };
        let mut conn = ClientConnection::new(Arc::clone(&self.config), self.name.clone())?;
        let mut sock = TransportAdapter::new(tcp.boxed(), Arc::clone(&details.current_time));
        sock.set_timeout(details.timeout);
        conn.complete_io(&mut sock)?;
        Ok(Some(PinnedStream {
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
            stream: StreamOwned::new(conn, sock),
        }))
    }
}

struct PinnedStream {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl std::fmt::Debug for PinnedStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PinnedStream")
    }
}

impl Transport for PinnedStream {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        self.stream.write_all(&self.buffers.output()[..amount])?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let amount = self.stream.read(self.buffers.input_append_buf())?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

/// The server a request goes to, and the certificate it must show.
struct Server {
    host: String,
    port: u16,
    pin: Arc<Pin>,
    agent: ureq::Agent,
    /// The same pinned TLS for the console's WebSocket.
    tls: Arc<ClientConfig>,
    name: ServerName<'static>,
}

impl Server {
    fn new(host: &str, port: u16, expect: Option<String>, timeout: Duration) -> Res<Server> {
        #[expect(
            deprecated,
            reason = "ring has no post-quantum keys; the other provider needs a C compiler"
        )]
        let provider = Arc::new(crypto::ring::default_provider());
        let pin = Arc::new(Pin {
            expect,
            seen: Mutex::new(None),
            algorithms: provider.signature_verification_algorithms,
        });
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| failed(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::clone(&pin) as _)
            .with_no_client_auth();
        let name = ServerName::try_from(host.to_string()).map_err(|_| failed(bad_url()))?;
        let settings = ureq::Agent::config_builder()
            .https_only(true)
            .http_status_as_error(false)
            // A redirect is returned as the answer: the token goes nowhere else.
            .max_redirects(0)
            // Not the environment's: the pinned server is the one asked.
            .proxy(None)
            .timeout_global(Some(timeout))
            .user_agent("Mugs")
            .build();
        let tls = Arc::new(config);
        let connector = ().chain(TcpConnector::default()).chain(PinnedTls {
            config: Arc::clone(&tls),
            name: name.clone(),
        });
        Ok(Server {
            host: host.into(),
            port,
            pin,
            agent: ureq::Agent::with_parts(settings, connector, DefaultResolver::default()),
            tls,
            name,
        })
    }

    /// `token`: `None` only to look at the certificate.
    fn send(&self, post: bool, path: &str, token: Option<&Secret>) -> Res<Vec<u8>> {
        self.request(post, path, token, MAX_BODY)?
            .map_err(status_error)
    }

    /// The body of a 200, at most `limit` bytes; the status of any other answer.
    fn request(
        &self,
        post: bool,
        path: &str,
        token: Option<&Secret>,
        limit: u64,
    ) -> Res<Result<Vec<u8>, u16>> {
        let url = format!("https://{}{path}", address(&self.host, self.port));
        let auth = token
            .map(|t| {
                let value = Zeroizing::new(format!("PVEAPIToken={}", t.expose()));
                ureq::http::HeaderValue::from_str(&value).map(|mut v| {
                    v.set_sensitive(true);
                    v
                })
            })
            .transpose()
            .map_err(|_| failed(bad_token()))?;
        let answer = if post {
            let mut request = self.agent.post(&url);
            if let Some(auth) = auth {
                request = request.header("Authorization", auth);
            }
            request.send_empty()
        } else {
            let mut request = self.agent.get(&url);
            if let Some(auth) = auth {
                request = request.header("Authorization", auth);
            }
            request.call()
        };
        // ureq's messages hold no header, and no body of the answer is repeated.
        let mut answer = answer.map_err(|e| self.failure(&e))?;
        match answer.status().as_u16() {
            200 => answer
                .body_mut()
                .with_config()
                .limit(limit)
                .read_to_vec()
                .map(Ok)
                .map_err(|e| self.failure(&e)),
            code => Ok(Err(code)),
        }
    }

    fn failure(&self, e: &ureq::Error) -> ProxmoxError {
        if let (Some((fingerprint, hex)), Some(expect)) = (self.pin.seen(), &self.pin.expect)
            && fingerprint != *expect
        {
            return ProxmoxError::ChangedCert {
                server: address(&self.host, self.port),
                fingerprint,
                hex,
            };
        }
        failed(tr!(
            "Nie można połączyć się z Proxmoxem ({}): {e}",
            "Cannot connect to Proxmox ({}): {e}",
            address(&self.host, self.port)
        ))
    }
}

fn status_error(code: u16) -> ProxmoxError {
    match code {
        401 => failed(trs!(
            "Proxmox odrzucił token.",
            "Proxmox refused the token."
        )),
        403 => failed(trs!(
            "Token nie ma do tego uprawnień.",
            "The token has no permission for this."
        )),
        code => failed(tr!(
            "Proxmox odpowiedział błędem {code}.",
            "Proxmox answered with error {code}."
        )),
    }
}

// ---- consent, pin, token ----

fn bad_url() -> &'static str {
    trs!(
        "Adres Proxmoxa musi mieć postać https://host:port.",
        "The Proxmox address must be https://host:port."
    )
}

fn bad_token() -> &'static str {
    trs!(
        "Token API musi mieć postać użytkownik@realm!nazwa=sekret.",
        "The API token must be user@realm!name=secret."
    )
}

fn host_node(doc: &model::Document, id: Uuid) -> Result<&model::Node, String> {
    doc.find(id)
        .filter(|n| matches!(n.kind, Kind::Host { .. }))
        .ok_or_else(|| trs!("Host nie istnieje.", "The host does not exist.").into())
}

/// A Proxmox entry as the hosts file has it now.
struct Target {
    id: Uuid,
    name: String,
    url: String,
    token: Option<Secret>,
    file: String,
}

fn target(store: &Store, id: Uuid) -> Res<Target> {
    // Before the store lock: the order is `open`, then `path`.
    let file = store.file_tag();
    store
        .with_open(|o| {
            let node = host_node(&o.doc, id)?;
            let url = node.settings.proxmox_url.clone().ok_or(trs!(
                "Ten host nie ma adresu Proxmoxa.",
                "This host has no Proxmox address."
            ))?;
            Ok(Target {
                id,
                name: node.name.clone(),
                url,
                token: node.settings.proxmox_token.clone(),
                file,
            })
        })
        .map_err(failed)
}

/// The user's answers to the questions of this call.
#[derive(Default, Clone)]
struct Answers {
    trust: Option<String>,
    approve: Option<String>,
}

/// A server ready for the token.
struct Api {
    server: Server,
    token: Secret,
}

fn connect(
    approved: &Approved,
    certs: &KnownCerts,
    target: &Target,
    answers: &Answers,
    timeout: Duration,
) -> Res<Api> {
    let (host, port) = parse_url(&target.url).ok_or_else(|| failed(bad_url()))?;
    let token = target.token.clone().ok_or_else(|| {
        failed(trs!(
            "Ten host nie ma tokenu API.",
            "This host has no API token."
        ))
    })?;
    if !token_shape(token.expose()) {
        return Err(failed(bad_token()));
    }

    let need = approvals::proxmox_need(target.id, &target.url, &target.file);
    let cannot = |e: std::io::Error| {
        failed(tr!(
            "Nie można zapisać ani odczytać zgód dla hostów: {e}",
            "Cannot save or read the host approvals: {e}"
        ))
    };
    if !approved.has(&need).map_err(cannot)? {
        let need = [need];
        let digest = approvals::answer_digest(&need);
        if answers.approve.as_deref() != Some(digest.as_str()) {
            return Err(ProxmoxError::Approve {
                host: approvals::shown(&target.name),
                url: approvals::shown(&target.url),
                server: address(&host, port),
                digest,
            });
        }
        approved.approve(&need).map_err(cannot)?;
    }

    let cannot = |e: std::io::Error| {
        failed(tr!(
            "Nie można zapisać ani odczytać certyfikatu serwera: {e}",
            "Cannot save or read the server certificate: {e}"
        ))
    };
    let pin = match certs.lookup(&host, port).map_err(cannot)? {
        Some((_, pin)) => pin,
        None => {
            // No certificate is accepted, so nothing of HTTP is sent.
            let probe = Server::new(&host, port, None, timeout)?;
            let Err(error) = probe.send(false, "/", None) else {
                return Err(failed(bad_url()));
            };
            let Some((fingerprint, hex)) = probe.pin.seen() else {
                return Err(error);
            };
            if answers.trust.as_deref() != Some(fingerprint.as_str()) {
                return Err(ProxmoxError::UnknownCert {
                    server: address(&host, port),
                    fingerprint,
                    hex,
                });
            }
            certs.learn(&host, port, &fingerprint).map_err(cannot)?;
            fingerprint
        }
    };
    Ok(Api {
        server: Server::new(&host, port, Some(pin), timeout)?,
        token,
    })
}

// ---- machines ----

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Vm {
    vm: u32,
    name: String,
    /// `qemu` or `lxc`.
    #[serde(rename = "type")]
    kind: &'static str,
    node: String,
    /// `running`, `stopped` or `unknown`.
    status: &'static str,
}

#[derive(Deserialize)]
struct Resources {
    data: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Resource {
    #[serde(rename = "type")]
    kind: String,
    vmid: u32,
    node: String,
    name: Option<String>,
    status: Option<String>,
    template: Option<u8>,
}

fn not_proxmox() -> ProxmoxError {
    failed(trs!(
        "To nie jest odpowiedź Proxmoxa.",
        "This is not an answer of Proxmox."
    ))
}

/// A node's name goes into the path of a request.
fn node_name(node: &str) -> bool {
    !node.is_empty()
        && node.len() <= 63
        && node.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The server's list: what is not a machine of the expected shape is left out.
fn parse_vms(body: &[u8]) -> Res<Vec<Vm>> {
    let resources: Resources = serde_json::from_slice(body).map_err(|_| not_proxmox())?;
    let mut vms: Vec<Vm> = resources
        .data
        .into_iter()
        .filter_map(|v| serde_json::from_value::<Resource>(v).ok())
        .filter_map(|r| {
            let kind = match r.kind.as_str() {
                "qemu" => "qemu",
                "lxc" => "lxc",
                _ => return None,
            };
            let ok = (100..=999_999_999).contains(&r.vmid)
                && node_name(&r.node)
                && r.template != Some(1);
            let name: String = r.name.unwrap_or_default().chars().take(128).collect();
            ok.then(|| Vm {
                vm: r.vmid,
                name: approvals::shown(&name),
                kind,
                node: r.node,
                status: match r.status.as_deref() {
                    Some("running") => "running",
                    Some("stopped") => "stopped",
                    _ => "unknown",
                },
            })
        })
        .take(MAX_VMS)
        .collect();
    vms.sort_by_key(|v| v.vm);
    Ok(vms)
}

impl Api {
    fn vms(&self) -> Res<Vec<Vm>> {
        let path = "/api2/json/cluster/resources?type=vm";
        parse_vms(&self.server.send(false, path, Some(&self.token))?)
    }

    fn vm(&self, vm: u32) -> Res<Vm> {
        self.vms()?.into_iter().find(|v| v.vm == vm).ok_or_else(|| {
            failed(tr!(
                "Proxmox nie pokazuje maszyny nr {vm}.",
                "Proxmox does not show machine no. {vm}."
            ))
        })
    }
}

// ---- addresses of a machine ----

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Addresses {
    /// IPv4 first; more than one is for the user to choose from.
    addresses: Vec<String>,
    /// Why they could not be read: `noPermission`, `noAgent` or `notRunning`.
    reason: Option<&'static str>,
}

/// The server's text, taken only as an address another computer can connect to.
fn usable(text: &str) -> Option<IpAddr> {
    // LXC writes `address/prefix`.
    let text = text.split_once('/').map_or(text, |(ip, _)| ip);
    let ip = text.parse::<IpAddr>().ok()?.to_canonical();
    let local = match ip {
        IpAddr::V4(v4) => v4.is_link_local() || v4.is_broadcast() || v4.octets()[0] == 0,
        IpAddr::V6(v6) => v6.is_unicast_link_local(),
    };
    (!local && !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast()).then_some(ip)
}

/// QEMU (the guest agent's `result`) and LXC (`inet`, `inet6`; newer also `ip-addresses`).
fn parse_addresses(body: &[u8], qemu: bool) -> Res<Addresses> {
    let body: Value = serde_json::from_slice(body).map_err(|_| not_proxmox())?;
    let data = body.get("data").ok_or_else(not_proxmox)?;
    let interfaces = match if qemu { &data["result"] } else { data } {
        Value::Array(list) => list.as_slice(),
        // The agent answered with an error of its own.
        _ if qemu => return Ok(no_addresses("noAgent")),
        Value::Null => &[],
        _ => return Err(not_proxmox()),
    };
    let mut found: Vec<IpAddr> = Vec::new();
    for interface in interfaces {
        let listed = interface["ip-addresses"].as_array().into_iter().flatten();
        let texts = listed
            .map(|a| &a["ip-address"])
            .chain([&interface["inet"], &interface["inet6"]]);
        for ip in texts.filter_map(Value::as_str).filter_map(usable) {
            if found.len() < MAX_ADDRESSES && !found.contains(&ip) {
                found.push(ip);
            }
        }
    }
    found.sort_by_key(IpAddr::is_ipv6);
    Ok(Addresses {
        addresses: found.iter().map(IpAddr::to_string).collect(),
        reason: None,
    })
}

fn no_addresses(reason: &'static str) -> Addresses {
    Addresses {
        addresses: Vec::new(),
        reason: Some(reason),
    }
}

impl Api {
    fn addresses(&self, vm: u32) -> Res<Addresses> {
        let found = self.vm(vm)?;
        if found.status == "stopped" {
            return Ok(no_addresses("notRunning"));
        }
        let qemu = found.kind == "qemu";
        let what = if qemu {
            "agent/network-get-interfaces"
        } else {
            "interfaces"
        };
        let path = format!("/api2/json/nodes/{}/{}/{vm}/{what}", found.node, found.kind);
        match self
            .server
            .request(false, &path, Some(&self.token), MAX_INTERFACES_BODY)?
        {
            Ok(body) => parse_addresses(&body, qemu),
            Err(403) => Ok(no_addresses("noPermission")),
            // shortcut: any 500 of the agent's call reads as no agent (the cause is only in the
            // status line's text); tell them apart if users are misled by it.
            Err(500) if qemu => Ok(no_addresses("noAgent")),
            Err(code) => Err(status_error(code)),
        }
    }
}

#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Start,
    /// Asks the system in the machine to shut down.
    Shutdown,
    /// Power off.
    Stop,
}

impl Action {
    fn path(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Shutdown => "shutdown",
            Action::Stop => "stop",
        }
    }

    fn question(self, vm: &Vm) -> String {
        let (name, id, node) = (&vm.name, vm.vm, &vm.node);
        match self {
            Action::Start => tr!(
                "Uruchomić maszynę „{name}” (nr {id}) na węźle {node}?",
                "Start the machine “{name}” (no. {id}) on node {node}?"
            ),
            Action::Shutdown => tr!(
                "Zamknąć system w maszynie „{name}” (nr {id}) na węźle {node}?",
                "Shut down the machine “{name}” (no. {id}) on node {node}?"
            ),
            Action::Stop => tr!(
                "Wyłączyć od razu maszynę „{name}” (nr {id}) na węźle {node}? Niezapisane dane przepadną.",
                "Power off the machine “{name}” (no. {id}) on node {node} now? Unsaved data will be lost."
            ),
        }
    }
}

/// Start or stop, after `confirm` said yes to the machine as the server names it. `false`: no.
fn power(
    approved: &Approved,
    certs: &KnownCerts,
    target: impl Fn() -> Res<Target>,
    vm: u32,
    action: Action,
    answers: &Answers,
    confirm: impl FnOnce(&Vm) -> bool,
) -> Res<bool> {
    let asked = target()?;
    let shown = connect(approved, certs, &asked, answers, TIMEOUT)?.vm(vm)?;
    if !confirm(&shown) {
        return Ok(false);
    }
    // Again: the file may have been locked or changed while the question waited, and the
    // machine moved or given another name.
    let changed = || {
        failed(trs!(
            "Maszyna zmieniła się w czasie pytania. Spróbuj ponownie.",
            "The machine changed while you were asked. Try again."
        ))
    };
    let again = target()?;
    if again.url != asked.url {
        return Err(changed());
    }
    let api = connect(approved, certs, &again, answers, TIMEOUT)?;
    let now = api.vm(vm)?;
    if (&now.name, &now.node, now.kind) != (&shown.name, &shown.node, shown.kind) {
        return Err(changed());
    }
    let path = format!(
        "/api2/json/nodes/{}/{}/{vm}/status/{}",
        now.node,
        now.kind,
        action.path()
    );
    api.server.send(true, &path, Some(&api.token))?;
    Ok(true)
}

// ---- commands ----

fn certs(sessions: &Sessions) -> KnownCerts {
    KnownCerts(sessions.proxmox_certs_file())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| failed(e.to_string()))?
}

/// The machines of the Proxmox entry `host`.
#[tauri::command]
pub async fn proxmox_vms<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    host: Uuid,
    trust: Option<String>,
    approve: Option<String>,
) -> Res<Vec<Vm>> {
    let answers = Answers { trust, approve };
    blocking(move || {
        let (store, sessions) = (app.state::<Store>(), app.state::<Sessions>());
        let target = target(&store, host)?;
        connect(
            sessions.approved(),
            &certs(&sessions),
            &target,
            &answers,
            TIMEOUT,
        )?
        .vms()
    })
    .await
}

/// The addresses of machine `vm` of the Proxmox entry `host`.
#[tauri::command]
pub async fn proxmox_addresses<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    host: Uuid,
    vm: u32,
    trust: Option<String>,
    approve: Option<String>,
) -> Res<Addresses> {
    let answers = Answers { trust, approve };
    blocking(move || {
        let (store, sessions) = (app.state::<Store>(), app.state::<Sessions>());
        let target = target(&store, host)?;
        connect(
            sessions.approved(),
            &certs(&sessions),
            &target,
            &answers,
            TIMEOUT,
        )?
        .addresses(vm)
    })
    .await
}

/// Starts or stops machine `vm`, after a yes in a system window that names it as the server
/// does: the page alone cannot.
#[tauri::command]
pub async fn proxmox_power<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    host: Uuid,
    vm: u32,
    action: Action,
    trust: Option<String>,
    approve: Option<String>,
) -> Res<bool> {
    use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
    let answers = Answers { trust, approve };
    blocking(move || {
        let (store, sessions) = (app.state::<Store>(), app.state::<Sessions>());
        let confirm = |found: &Vm| {
            app.dialog()
                .message(action.question(found))
                .title("Proxmox")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom(
                    match action {
                        Action::Start => trs!("Uruchom", "Start"),
                        Action::Shutdown => trs!("Zamknij system", "Shut down"),
                        Action::Stop => trs!("Wyłącz", "Power off"),
                    }
                    .into(),
                    trs!("Anuluj", "Cancel").into(),
                ))
                .blocking_show()
        };
        power(
            sessions.approved(),
            &certs(&sessions),
            || target(&store, host),
            vm,
            action,
            &answers,
            confirm,
        )
    })
    .await
}

// ---- settings of a host ----

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProxmoxSettings {
    /// For `proxmox_settings_save`.
    version: u64,
    url: Option<String>,
    has_token: bool,
    /// The Proxmox entry whose machine this host is, and its number there.
    proxmox_host: Option<Uuid>,
    vm: Option<u32>,
}

#[tauri::command]
pub fn proxmox_settings(store: State<'_, Store>, host: Uuid) -> Result<ProxmoxSettings, String> {
    store.with_open(|o| {
        let s = &host_node(&o.doc, host)?.settings;
        Ok(ProxmoxSettings {
            version: store.version(),
            url: s.proxmox_url.clone(),
            has_token: s.proxmox_token.is_some(),
            proxmox_host: s.proxmox_host,
            vm: s.proxmox_vm,
        })
    })
}

#[tauri::command(async)]
#[expect(clippy::too_many_arguments, reason = "the fields of the form")]
pub fn proxmox_settings_save(
    store: State<'_, Store>,
    sessions: State<'_, Sessions>,
    host: Uuid,
    version: u64,
    url: Option<String>,
    token: PasswordChange,
    proxmox_host: Option<Uuid>,
    vm: Option<u32>,
) -> Result<(), String> {
    save(
        &store,
        sessions.approved(),
        host,
        version,
        url,
        token,
        (proxmox_host, vm),
    )
}

fn save(
    store: &Store,
    approved: &Approved,
    host: Uuid,
    version: u64,
    url: Option<String>,
    token: PasswordChange,
    (proxmox_host, vm): (Option<Uuid>, Option<u32>),
) -> Result<(), String> {
    let url = url
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty());
    if url.as_deref().is_some_and(|u| parse_url(u).is_none()) {
        return Err(bad_url().into());
    }
    if let PasswordChange::Set(t) = &token
        && !token_shape(t.expose())
    {
        return Err(bad_token().into());
    }
    if vm.is_some_and(|v| !(100..=999_999_999).contains(&v)) {
        return Err(trs!(
            "Numer maszyny to liczba od 100 do 999999999.",
            "The machine number is from 100 to 999999999."
        )
        .into());
    }
    store.change_here(approved, Some(version), |doc| {
        if host_node(doc, host).is_err()
            || proxmox_host.is_some_and(|p| p == host || host_node(doc, p).is_err())
        {
            return Err(trs!("Host nie istnieje.", "The host does not exist.").into());
        }
        let s = &mut doc
            .node_mut(host)
            .map_err(crate::store::tree_error)?
            .settings;
        s.proxmox_url = url;
        match token {
            PasswordChange::Keep => {}
            PasswordChange::Set(t) => s.proxmox_token = Some(t),
            PasswordChange::Clear => s.proxmox_token = None,
        }
        (s.proxmox_host, s.proxmox_vm) = (proxmox_host, vm);
        Ok(())
    })
}

#[cfg(test)]
mod tests;
