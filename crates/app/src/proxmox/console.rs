//! The console of a machine, as Proxmox's own page shows it: `vncproxy` (QEMU, for our VNC
//! client) or `termproxy` (LXC, a terminal), then `vncwebsocket` behind the same pinned
//! certificate and with the same API token. The tickets stay here: not for the page, not for
//! a message.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use serde::Deserialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{Manager as _, State};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    Answers, Api, ProxmoxError, Res, TIMEOUT, Target, address, bad_token, blocking, certs, connect,
    failed, not_proxmox, status_error, target,
};
use crate::sessions::{self, Opened, Sessions};
use crate::store::Store;

/// The answer of `vncproxy` and `termproxy` (with the cluster's certificate).
const MAX_TICKET_BODY: u64 = 64 * 1024;
/// pveproxy sends at most 128 KiB at once and takes no more.
const MAX_MESSAGE: usize = 256 * 1024;
/// What we send at once.
const PIECE: usize = 32 * 1024;
/// A server that takes nothing for this long is gone.
const STUCK: Duration = Duration::from_secs(10);
/// xterm.js pings this often; the proxy ends a silent connection.
pub(crate) const PING: Duration = Duration::from_secs(30);

type Socket = WebSocketStream<TlsStream<TcpStream>>;
type Sink = SplitSink<Socket, Message>;

/// A connected console, to be made a session of.
pub(crate) enum Console {
    Vnc(crate::vnc::Connected),
    Terminal(Input, Output),
}

enum Cmd {
    Data(Vec<u8>),
    Resize(u16, u16),
    Ping,
}

/// The write side of a terminal. Dropping it ends the connection.
pub(crate) struct Input(mpsc::Sender<Cmd>);

impl Input {
    pub(crate) async fn data(&self, bytes: Vec<u8>) -> bool {
        self.0.send(Cmd::Data(bytes)).await.is_ok()
    }

    pub(crate) async fn resize(&self, cols: u16, rows: u16) -> bool {
        self.0.send(Cmd::Resize(cols, rows)).await.is_ok()
    }

    pub(crate) async fn ping(&self) -> bool {
        self.0.send(Cmd::Ping).await.is_ok()
    }
}

pub(crate) struct Output {
    data: mpsc::Receiver<Vec<u8>>,
    failed: Arc<AtomicBool>,
}

impl Output {
    pub(crate) async fn next(&mut self) -> Option<Vec<u8>> {
        self.data.recv().await
    }

    /// The connection broke rather than was closed.
    pub(crate) fn dropped(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

/// The ticket goes into a query and, for a terminal, into a line.
#[derive(Deserialize)]
pub(super) struct Ticket {
    ticket: Zeroizing<String>,
    /// A number or its text.
    port: serde_json::Value,
    /// The VNC password. Without it the ticket is the password, of which VNC takes the first
    /// 8 characters.
    password: Option<Zeroizing<String>>,
}

#[derive(Deserialize)]
struct Proxy {
    data: Ticket,
}

pub(super) fn parse_ticket(body: &[u8]) -> Res<(Ticket, u16)> {
    let ticket = serde_json::from_slice::<Proxy>(body)
        .map_err(|_| not_proxmox())?
        .data;
    let printable =
        |s: &str| !s.is_empty() && s.len() <= 2048 && s.bytes().all(|b| b.is_ascii_graphic());
    let port = match &ticket.port {
        serde_json::Value::Number(n) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    };
    let port = port.filter(|p| *p != 0).ok_or_else(not_proxmox)?;
    let password_ok = ticket.password.as_ref().is_none_or(|p| printable(p));
    if !printable(&ticket.ticket) || !password_ok {
        return Err(not_proxmox());
    }
    Ok((ticket, port))
}

fn query_value(text: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(text.len() * 3));
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(b.into());
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Without the library's own words: they may quote the request.
fn broke(why: &WsError) -> ProxmoxError {
    match why {
        WsError::Http(answer) => status_error(answer.status().as_u16()),
        _ => failed(trs!(
            "Połączenie z konsolą Proxmoxa się nie udało.",
            "The connection to the Proxmox console failed."
        )),
    }
}

impl Api {
    /// The WebSocket of the proxy `ticket` at `base` (`/api2/json/nodes/…/{vm}`).
    pub(super) async fn socket(&self, base: &str, ticket: &str, port: u16) -> Res<Socket> {
        let server = &self.server;
        let tcp = tcp::connect(&server.host, server.port)
            .await
            .map_err(|e| failed(e.to_string()))?;
        // A machine's console has no keepalive setting: nothing here ends it.
        tcp::tune(&tcp, None);
        let tls = TlsConnector::from(Arc::clone(&server.tls))
            .connect(server.name.clone(), tcp)
            .await
            .map_err(|e| server.failure(&ureq::Error::Io(e)))?;
        let url = Zeroizing::new(format!(
            "wss://{}{base}/vncwebsocket?port={port}&vncticket={}",
            address(&server.host, server.port),
            query_value(ticket).as_str(),
        ));
        let mut request = url.as_str().into_client_request().map_err(|e| broke(&e))?;
        let auth = Zeroizing::new(format!("PVEAPIToken={}", self.token.expose()));
        let mut auth = HeaderValue::from_str(&auth).map_err(|_| failed(bad_token()))?;
        auth.set_sensitive(true);
        request.headers_mut().insert("Authorization", auth);
        let limits = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let (socket, _) = tokio_tungstenite::client_async_with_config(request, tls, Some(limits))
            .await
            .map_err(|e| broke(&e))?;
        Ok(socket)
    }

    /// Asks for the proxy of machine `vm`: its path, ticket, port and whether it is a VNC one.
    fn proxy(&self, vm: u32) -> Res<(String, Ticket, u16, bool)> {
        let found = self.vm(vm)?;
        if found.status == "stopped" {
            return Err(failed(trs!(
                "Maszyna jest wyłączona.",
                "The machine is stopped."
            )));
        }
        let qemu = found.kind == "qemu";
        let base = format!("/api2/json/nodes/{}/{}/{vm}", found.node, found.kind);
        let what = if qemu {
            "vncproxy?websocket=1"
        } else {
            "termproxy"
        };
        let body = self
            .server
            .request(
                true,
                &format!("{base}/{what}"),
                Some(&self.token),
                MAX_TICKET_BODY,
            )?
            .map_err(status_error)?;
        let body = Zeroizing::new(body);
        let (ticket, port) = parse_ticket(&body)?;
        Ok((base, ticket, port, qemu))
    }

    /// The token's name, which is who the proxy was asked by.
    fn token_id(&self) -> &str {
        let token = self.token.expose();
        token.split_once('=').map_or("", |(id, _)| id)
    }
}

pub(super) async fn open(api: Api, vm: u32, size: (u16, u16)) -> Res<Console> {
    let (api, proxy) = blocking(move || {
        let proxy = api.proxy(vm)?;
        Ok((api, proxy))
    })
    .await?;
    let (base, ticket, port, qemu) = proxy;
    let connecting = async {
        let socket = api.socket(&base, &ticket.ticket, port).await?;
        if qemu {
            let password = ticket.password.clone().unwrap_or(ticket.ticket.clone());
            vnc(socket, password).await
        } else {
            terminal(socket, api.token_id(), &ticket.ticket, size).await
        }
    };
    tokio::time::timeout(TIMEOUT, connecting)
        .await
        .map_err(|_| {
            failed(trs!(
                "Przekroczono czas łączenia z konsolą.",
                "Connecting to the console timed out."
            ))
        })?
}

async fn send(sink: &mut Sink, bytes: Vec<u8>) -> bool {
    let sending = sink.send(Message::binary(bytes));
    matches!(tokio::time::timeout(STUCK, sending).await, Ok(Ok(())))
}

/// The next bytes; `Ok(None)`: the server closed.
async fn receive(stream: &mut SplitStream<Socket>) -> Result<Option<Vec<u8>>, WsError> {
    loop {
        return match stream.next().await {
            Some(Ok(Message::Binary(b))) => Ok(Some(b.into())),
            Some(Ok(Message::Text(t))) => Ok(Some(t.as_bytes().to_vec())),
            Some(Ok(Message::Close(_))) | None => Ok(None),
            Some(Ok(_)) => continue,
            Some(Err(e)) => Err(e),
        };
    }
}

/// Our VNC client over a pipe whose other end is the WebSocket.
async fn vnc(socket: Socket, password: Zeroizing<String>) -> Res<Console> {
    let (ours, theirs) = tokio::io::duplex(PIECE);
    let (mut sink, mut stream) = socket.split();
    tokio::spawn(async move {
        let (mut from_client, mut to_client) = tokio::io::split(theirs);
        let up = async {
            let mut piece = vec![0; PIECE];
            while let Ok(n @ 1..) = from_client.read(&mut piece).await {
                if !send(&mut sink, piece[..n].to_vec()).await {
                    break;
                }
            }
            let _ = tokio::time::timeout(STUCK, sink.close()).await;
        };
        let down = async {
            while let Ok(Some(bytes)) = receive(&mut stream).await {
                if to_client.write_all(&bytes).await.is_err() {
                    break;
                }
            }
        };
        // Either end gone: both go, so the other side sees the end.
        tokio::select! { () = up => {}, () = down => {} }
    });
    crate::vnc::connect(ours, None, Some(password), ())
        .await
        .map(Console::Vnc)
        .map_err(|e| match e {
            crate::vnc::Error::Failed(message) => failed(message),
            _ => failed(trs!(
                "Konsola odrzuciła logowanie.",
                "The console refused the sign-in."
            )),
        })
}

/// What `termproxy` reads.
fn frames(cmd: Cmd) -> Vec<Vec<u8>> {
    match cmd {
        Cmd::Data(bytes) => bytes
            .chunks(PIECE)
            .map(|c| [format!("0:{}:", c.len()).as_bytes(), c].concat())
            .collect(),
        Cmd::Resize(cols, rows) => vec![format!("1:{cols}:{rows}:").into_bytes()],
        Cmd::Ping => vec![b"2".to_vec()],
    }
}

async fn terminal(
    socket: Socket,
    user: &str,
    ticket: &str,
    (cols, rows): (u16, u16),
) -> Res<Console> {
    let (mut sink, mut stream) = socket.split();
    let lost = || {
        failed(trs!(
            "Konsola odrzuciła logowanie.",
            "The console refused the sign-in."
        ))
    };
    let login = format!("{user}:{ticket}\n").into_bytes();
    if !send(&mut sink, login).await {
        return Err(lost());
    }
    let mut said = Vec::new();
    while said.len() < 2 {
        let more = receive(&mut stream).await.map_err(|e| broke(&e))?;
        said.extend(more.ok_or_else(lost)?);
    }
    let Some(rest) = said.strip_prefix(b"OK") else {
        return Err(lost());
    };
    for frame in frames(Cmd::Resize(cols, rows)) {
        if !send(&mut sink, frame).await {
            return Err(lost());
        }
    }
    let (input, mut commands) = mpsc::channel(64);
    let (out, data) = mpsc::channel(4);
    let failed = Arc::new(AtomicBool::new(false));
    if !rest.is_empty() {
        let _ = out.try_send(rest.to_vec());
    }
    let broken = Arc::clone(&failed);
    tokio::spawn(async move {
        let up = async {
            while let Some(cmd) = commands.recv().await {
                for frame in frames(cmd) {
                    if !send(&mut sink, frame).await {
                        broken.store(true, Ordering::Release);
                        return;
                    }
                }
            }
            let _ = tokio::time::timeout(STUCK, sink.close()).await;
        };
        let down = async {
            loop {
                match receive(&mut stream).await {
                    Ok(Some(bytes)) => {
                        if out.send(bytes).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        broken.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        };
        tokio::select! { () = up => {}, () = down => {} }
    });
    Ok(Console::Terminal(Input(input), Output { data, failed }))
}

/// The console of machine `vm` of the Proxmox entry `host`, as a session like any other.
/// A lock ends it. `attempt`: as in `session_open`.
#[tauri::command]
#[expect(clippy::too_many_arguments, reason = "flat arguments, as session_open")]
pub async fn proxmox_console<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    sessions: State<'_, Sessions>,
    host: Uuid,
    vm: u32,
    trust: Option<String>,
    approve: Option<String>,
    // The size of a container's terminal; a VNC desktop has its own.
    cols: u32,
    rows: u32,
    output: Channel<InvokeResponseBody>,
    closed: Channel<String>,
    attempt: Option<u64>,
) -> Res<Opened> {
    let (cancel, cancelled) = oneshot::channel();
    let _pending = attempt.map(|a| sessions::Pending::new(&sessions, a, cancel));
    let epoch = sessions.epoch();
    let answers = Answers { trust, approve };
    let opening = async {
        let handle = app.clone();
        let (api, defaults) = blocking(move || {
            let (store, sessions) = (handle.state::<Store>(), handle.state::<Sessions>());
            let target: Target = target(&store, host)?;
            let api = connect(
                sessions.approved(),
                &certs(&sessions),
                &target,
                &answers,
                TIMEOUT,
            )?;
            let mut defaults = store.terminal_defaults().map_err(failed)?;
            // No question on this path: a map not approved here goes without what types or
            // pastes by itself.
            sessions::gate_local(
                sessions.approved(),
                String::new(),
                &mut defaults,
                Some("skip"),
            )
            .map_err(|_| {
                failed(
                    trs!(
                        "Nie udało się sprawdzić zatwierdzeń mapy klawiszy.",
                        "Could not check the key map's approvals."
                    )
                    .to_string(),
                )
            })?;
            Ok((api, defaults))
        })
        .await?;
        let size = |v: u32| v.clamp(1, u16::MAX.into()) as u16;
        let console = open(api, vm, (size(cols), size(rows))).await?;
        sessions::start_console(&sessions, epoch, console, defaults, output, closed)
            .await
            .map_err(failed)
    };
    tokio::select! {
        biased;
        r = opening => r,
        Ok(()) = cancelled => Err(ProxmoxError::Cancelled),
    }
}
