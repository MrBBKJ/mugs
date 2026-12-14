//! Telnet client (RFC 854) with terminal type (RFC 1091) and window size (RFC 1073) negotiation.
//!
//! Everything from the server is untrusted: the parser is a byte-at-a-time state machine
//! with a hard cap on subnegotiation size, and unknown options are refused.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;

type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

pub const IAC: u8 = 255;
pub const DONT: u8 = 254;
pub const DO: u8 = 253;
pub const WONT: u8 = 252;
pub const WILL: u8 = 251;
pub const SB: u8 = 250;
pub const SE: u8 = 240;
/// No operation: servers ignore it (RFC 854); sent to keep an idle connection alive.
pub const NOP: u8 = 241;

pub const OPT_BINARY: u8 = 0;
pub const OPT_ECHO: u8 = 1;
pub const OPT_SGA: u8 = 3;
pub const OPT_TTYPE: u8 = 24;
pub const OPT_NAWS: u8 = 31;

const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;
/// AIX and other old systems know `xterm` but often not `xterm-256color`.
/// Terminal type when the host sets none.
pub const DEFAULT_TERMINAL_TYPE: &str = "XTERM";
const MAX_SUBNEG: usize = 512;

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Negotiate { command: u8, option: u8 },
    Subnegotiation(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Data,
    /// Previous data byte was CR (a following NUL is dropped).
    Cr,
    Iac,
    Command(u8),
    Sub,
    SubIac,
}

/// Splits the server's byte stream into terminal data and telnet commands.
#[derive(Debug)]
pub struct Parser {
    state: State,
    sub: Vec<u8>,
    sub_overflow: bool,
    /// The server sends binary (RFC 856): CR NUL is data, not an NVT line end.
    binary: bool,
}

impl Default for Parser {
    fn default() -> Self {
        Parser {
            state: State::Data,
            sub: Vec::new(),
            sub_overflow: false,
            binary: false,
        }
    }
}

impl Parser {
    /// The server agreed to send binary (it said WILL BINARY and we said DO), or stopped.
    pub fn set_binary(&mut self, on: bool) {
        self.binary = on;
    }

    /// Feeds raw bytes; appends terminal data to `data` and returns telnet events in order.
    pub fn feed(&mut self, input: &[u8], data: &mut Vec<u8>) -> Vec<Event> {
        let mut events = Vec::new();
        for &b in input {
            self.state = match (self.state, b) {
                (State::Data | State::Cr, IAC) => State::Iac,
                (State::Cr, 0) if !self.binary => State::Data,
                (State::Data | State::Cr, b) => {
                    data.push(b);
                    if b == b'\r' && !self.binary {
                        State::Cr
                    } else {
                        State::Data
                    }
                }
                (State::Iac, IAC) => {
                    data.push(IAC);
                    State::Data
                }
                (State::Iac, WILL | WONT | DO | DONT) => State::Command(b),
                (State::Iac, SB) => {
                    self.sub.clear();
                    self.sub_overflow = false;
                    State::Sub
                }
                // NOP, GA, AYT and the rest carry nothing for a terminal.
                (State::Iac, _) => State::Data,
                (State::Command(command), option) => {
                    events.push(Event::Negotiate { command, option });
                    State::Data
                }
                (State::Sub, IAC) => State::SubIac,
                (State::Sub, b) => {
                    self.push_sub(b);
                    State::Sub
                }
                (State::SubIac, SE) => {
                    if !self.sub_overflow {
                        events.push(Event::Subnegotiation(std::mem::take(&mut self.sub)));
                    }
                    State::Data
                }
                (State::SubIac, b) => {
                    self.push_sub(b); // IAC IAC inside SB is a literal 255
                    State::Sub
                }
            };
        }
        events
    }

    fn push_sub(&mut self, b: u8) {
        if self.sub.len() < MAX_SUBNEG {
            self.sub.push(b);
        } else {
            self.sub_overflow = true;
        }
    }
}

/// Decides replies to the server's negotiation. Replies only to a request that would change an
/// option's state: agreed (DO/WILL) or refused (DONT/WONT, RFC 854); a request for the state
/// already in force gets nothing, so two peers cannot loop acknowledging each other (RFC 1143
/// spirit). A refusal leaves the state as it is, so a server repeating it gets 3 bytes for 3.
#[derive(Debug)]
pub struct Negotiator {
    /// Options the server performs (it said WILL, we agreed).
    pub remote: [bool; 256],
    /// Options we perform (it said DO, we agreed).
    pub local: [bool; 256],
    /// Sent in TTYPE IS: capitals (RFC 1091), printable ASCII only, so never IAC.
    terminal_type: Vec<u8>,
}

impl Default for Negotiator {
    fn default() -> Self {
        Negotiator::new(DEFAULT_TERMINAL_TYPE)
    }
}

impl Negotiator {
    /// `terminal_type` is sent in capitals; characters other than printable ASCII are
    /// dropped and an empty result falls back to [`DEFAULT_TERMINAL_TYPE`].
    pub fn new(terminal_type: &str) -> Self {
        let mut t: Vec<u8> = terminal_type
            .bytes()
            .filter(u8::is_ascii_graphic)
            .take(40)
            .map(|b| b.to_ascii_uppercase())
            .collect();
        if t.is_empty() {
            t = DEFAULT_TERMINAL_TYPE.as_bytes().to_vec();
        }
        Negotiator {
            remote: [false; 256],
            local: [false; 256],
            terminal_type: t,
        }
    }

    /// Bytes to send back for `event`, given the current window size.
    pub fn reply(&mut self, event: &Event, cols: u16, rows: u16) -> Vec<u8> {
        match *event {
            Event::Negotiate { command, option } => {
                let o = option as usize;
                match command {
                    WILL => {
                        if self.remote[o] {
                            return vec![]; // already on
                        }
                        let accept = matches!(option, OPT_ECHO | OPT_SGA | OPT_BINARY);
                        self.remote[o] = accept;
                        vec![IAC, if accept { DO } else { DONT }, option]
                    }
                    WONT if self.remote[o] => {
                        self.remote[o] = false;
                        vec![IAC, DONT, option]
                    }
                    DO => {
                        let accept = matches!(option, OPT_TTYPE | OPT_NAWS | OPT_SGA | OPT_BINARY);
                        let mut out = vec![];
                        if !self.local[o] {
                            self.local[o] = accept;
                            out = vec![IAC, if accept { WILL } else { WONT }, option];
                        }
                        if accept && option == OPT_NAWS {
                            out.extend(naws(cols, rows));
                        }
                        out
                    }
                    DONT if self.local[o] => {
                        self.local[o] = false;
                        vec![IAC, WONT, option]
                    }
                    _ => vec![],
                }
            }
            Event::Subnegotiation(ref sub) => {
                if sub.as_slice() == [OPT_TTYPE, TTYPE_SEND] && self.local[OPT_TTYPE as usize] {
                    let mut out = vec![IAC, SB, OPT_TTYPE, TTYPE_IS];
                    out.extend_from_slice(&self.terminal_type);
                    out.extend_from_slice(&[IAC, SE]);
                    out
                } else {
                    vec![]
                }
            }
        }
    }
}

/// IAC SB NAWS <width> <height> IAC SE, with 255 bytes doubled.
pub fn naws(cols: u16, rows: u16) -> Vec<u8> {
    let mut out = vec![IAC, SB, OPT_NAWS];
    for b in [cols.to_be_bytes(), rows.to_be_bytes()].concat() {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        }
    }
    out.extend_from_slice(&[IAC, SE]);
    out
}

/// Terminal input to wire bytes: IAC doubled; outside BINARY mode a bare CR becomes CR NUL.
pub fn escape(input: &[u8], binary: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + 2);
    for (i, &b) in input.iter().enumerate() {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        } else if b == b'\r' && !binary && input.get(i + 1) != Some(&b'\n') {
            out.push(0);
        }
    }
    out
}

#[derive(Debug)]
pub enum Error {
    Network(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Network(e) => write!(f, "network error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

struct Shared {
    write: Mutex<Writer>,
    naws: AtomicBool,
    binary_out: AtomicBool,
    cols: AtomicU32,
    rows: AtomicU32,
}

pub struct Session {
    pub output: Output,
    pub input: Input,
}

/// `terminal_type` is what TTYPE answers (in capitals), e.g. "vt220" → "VT220". `keepalive`:
/// the OS probes the idle connection this often (`None`: off); NOPs are the caller's
/// ([`Input::keepalive`]).
pub async fn connect(
    host: &str,
    port: u16,
    cols: u16,
    rows: u16,
    terminal_type: &str,
    keepalive: Option<Duration>,
    timeout: Duration,
) -> Result<Session, Error> {
    let stream = tokio::time::timeout(timeout, tcp::connect(host, port))
        .await
        .map_err(|_| Error::Network("connection timed out".into()))?
        .map_err(|e| Error::Network(e.to_string()))?;
    let _ = stream.set_nodelay(true);
    // The OS also probes an idle connection, so a server gone without a word (power cut, NAT
    // entry dropped) shows up as a closed session within minutes, not hours.
    if let Some(every) = keepalive {
        let _ = socket2::SockRef::from(&stream).set_tcp_keepalive(
            &socket2::TcpKeepalive::new()
                .with_time(every)
                .with_interval(every.min(Duration::from_secs(15))),
        );
    }
    Ok(start(stream, cols, rows, terminal_type))
}

/// Runs Telnet over an already open stream (e.g. an SSH tunnel through a bastion).
pub fn start(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    cols: u16,
    rows: u16,
    terminal_type: &str,
) -> Session {
    let (read, write) = tokio::io::split(stream);
    let shared = Arc::new(Shared {
        write: Mutex::new(Box::new(write)),
        naws: AtomicBool::new(false),
        binary_out: AtomicBool::new(false),
        cols: AtomicU32::new(cols.into()),
        rows: AtomicU32::new(rows.into()),
    });
    Session {
        output: Output {
            read: Box::new(read),
            shared: shared.clone(),
            parser: Parser::default(),
            neg: Negotiator::new(terminal_type),
            broken: false,
        },
        input: Input { shared },
    }
}

pub struct Output {
    read: Reader,
    shared: Arc<Shared>,
    parser: Parser,
    neg: Negotiator,
    /// Reading failed (reset, timed out): the connection dropped, the server did not close it.
    broken: bool,
}

impl Output {
    /// After `next` gave `None`: the connection dropped rather than the server closing it.
    pub fn dropped(&self) -> bool {
        self.broken
    }
}

impl Output {
    /// Next chunk of terminal data, or `None` when the connection closes.
    /// Negotiation is answered here, as it arrives.
    pub async fn next(&mut self) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = match self.read.read(&mut buf).await {
                Ok(0) => return None,
                Ok(n) => n,
                Err(_) => {
                    self.broken = true;
                    return None;
                }
            };
            let mut data = Vec::new();
            // Exact to the read: bytes after WILL BINARY in the same read still count as NVT.
            self.parser.set_binary(self.neg.remote[OPT_BINARY as usize]);
            let events = self.parser.feed(&buf[..n], &mut data);
            let (cols, rows) = self.shared.size();
            let mut reply = Vec::new();
            for e in &events {
                reply.extend(self.neg.reply(e, cols, rows));
            }
            let naws_on = self.neg.local[OPT_NAWS as usize];
            self.shared.naws.store(naws_on, Ordering::SeqCst);
            self.shared
                .binary_out
                .store(self.neg.local[OPT_BINARY as usize], Ordering::Relaxed);
            if !reply.is_empty() {
                let mut w = self.shared.write.lock().await;
                if w.write_all(&reply).await.is_err() {
                    return None;
                }
                // A resize between reading the size above and storing `naws` sent nothing,
                // or was overtaken by this reply: send the size the window has now.
                let now = self.shared.size();
                if naws_on && now != (cols, rows) && w.write_all(&naws(now.0, now.1)).await.is_err()
                {
                    return None;
                }
            }
            if !data.is_empty() {
                return Some(data);
            }
        }
    }
}

impl Shared {
    fn size(&self) -> (u16, u16) {
        let clamp = |v: u32| v.min(u16::MAX.into()) as u16;
        (
            clamp(self.cols.load(Ordering::SeqCst)),
            clamp(self.rows.load(Ordering::SeqCst)),
        )
    }
}

pub struct Input {
    shared: Arc<Shared>,
}

impl Input {
    pub async fn send(&self, bytes: &[u8]) -> Result<(), Error> {
        let wire = escape(bytes, self.shared.binary_out.load(Ordering::Relaxed));
        self.shared
            .write
            .lock()
            .await
            .write_all(&wire)
            .await
            .map_err(|e| Error::Network(e.to_string()))
    }

    pub async fn resize(&self, cols: u16, rows: u16) -> Result<(), Error> {
        self.shared.cols.store(cols.into(), Ordering::SeqCst);
        self.shared.rows.store(rows.into(), Ordering::SeqCst);
        if !self.shared.naws.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.shared
            .write
            .lock()
            .await
            .write_all(&naws(cols, rows))
            .await
            .map_err(|e| Error::Network(e.to_string()))
    }

    /// Keeps an idle connection alive (firewalls and NAT forget quiet ones): IAC NOP, which the
    /// server ignores. An error means the connection is gone.
    pub async fn keepalive(&self) -> Result<(), Error> {
        self.shared
            .write
            .lock()
            .await
            .write_all(&[IAC, NOP])
            .await
            .map_err(|e| Error::Network(e.to_string()))
    }

    pub async fn close(&self) {
        let _ = self.shared.write.lock().await.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(chunks: &[&[u8]]) -> (Vec<u8>, Vec<Event>) {
        let mut p = Parser::default();
        let mut data = Vec::new();
        let events = chunks.iter().flat_map(|c| p.feed(c, &mut data)).collect();
        (data, events)
    }

    #[test]
    fn commands_split_across_reads_are_reassembled() {
        let (data, events) =
            feed_all(&[b"ab\xff", b"\xfd", b"\x18cd\xff\xfa\x18", b"\x01\xff\xf0ef"]);
        assert_eq!(data, b"abcdef");
        assert_eq!(
            events,
            vec![
                Event::Negotiate {
                    command: DO,
                    option: OPT_TTYPE
                },
                Event::Subnegotiation(vec![OPT_TTYPE, TTYPE_SEND]),
            ]
        );
    }

    #[test]
    fn escaped_iac_and_cr_nul_become_plain_bytes() {
        let (data, events) = feed_all(&[b"x\xff\xffy\r\0z\r\n"]);
        assert_eq!(data, b"x\xffy\rz\r\n");
        assert!(events.is_empty());
    }

    #[test]
    fn oversized_subnegotiation_is_dropped_not_buffered() {
        let mut huge = vec![IAC, SB, OPT_TTYPE];
        huge.extend(std::iter::repeat_n(b'A', 100_000));
        huge.extend([IAC, SE, b'k']);
        let mut p = Parser::default();
        let mut data = Vec::new();
        assert!(p.feed(&huge, &mut data).is_empty());
        assert_eq!(data, b"k");
        assert!(p.sub.capacity() <= 4 * MAX_SUBNEG);
    }

    #[test]
    fn garbage_never_panics() {
        let mut p = Parser::default();
        let mut data = Vec::new();
        let mut seed = 0x1234_5678u32;
        for _ in 0..200_000 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            p.feed(&[(seed >> 16) as u8, IAC, (seed >> 8) as u8], &mut data);
        }
    }

    #[test]
    fn negotiation_accepts_what_a_terminal_needs_and_refuses_the_rest() {
        let mut n = Negotiator::default();
        let neg = |command, option| Event::Negotiate { command, option };
        assert_eq!(n.reply(&neg(WILL, OPT_ECHO), 80, 24), [IAC, DO, OPT_ECHO]);
        assert_eq!(
            n.reply(&neg(WILL, OPT_ECHO), 80, 24),
            [] as [u8; 0],
            "no reply loop"
        );
        assert_eq!(
            n.reply(&neg(WILL, 39), 80, 24),
            [IAC, DONT, 39],
            "a request to turn on an unknown option is refused"
        );
        assert_eq!(n.reply(&neg(DO, 39), 80, 24), [IAC, WONT, 39]);
        assert_eq!(
            n.reply(&neg(WONT, 39), 80, 24),
            [] as [u8; 0],
            "already off: nothing to say"
        );
        assert_eq!(n.reply(&neg(DONT, 39), 80, 24), [] as [u8; 0]);
        assert_eq!(n.reply(&neg(DO, OPT_TTYPE), 80, 24), [IAC, WILL, OPT_TTYPE]);
        assert_eq!(
            n.reply(&Event::Subnegotiation(vec![OPT_TTYPE, TTYPE_SEND]), 80, 24),
            [&[IAC, SB, OPT_TTYPE, TTYPE_IS][..], b"XTERM", &[IAC, SE]].concat()
        );
        assert_eq!(
            n.reply(&neg(DO, OPT_NAWS), 80, 24),
            [&[IAC, WILL, OPT_NAWS][..], &naws(80, 24)].concat()
        );
    }

    #[test]
    fn terminal_type_is_sent_in_capitals_and_never_carries_control_bytes() {
        let ttype = |t: &str| {
            let mut n = Negotiator::new(t);
            n.reply(
                &Event::Negotiate {
                    command: DO,
                    option: OPT_TTYPE,
                },
                80,
                24,
            );
            n.reply(&Event::Subnegotiation(vec![OPT_TTYPE, TTYPE_SEND]), 80, 24)
        };
        let is = |name: &[u8]| [&[IAC, SB, OPT_TTYPE, TTYPE_IS][..], name, &[IAC, SE]].concat();
        assert_eq!(ttype("vt220"), is(b"VT220"));
        assert_eq!(ttype("xterm-256color"), is(b"XTERM-256COLOR"));
        assert_eq!(ttype("vt\u{ff}\r\n 100\u{0}"), is(b"VT100"));
        assert_eq!(ttype(" \t"), is(b"XTERM"));
    }

    #[test]
    fn naws_and_input_escape_255() {
        assert_eq!(
            naws(255, 24),
            [IAC, SB, OPT_NAWS, 0, 255, 255, 0, 24, IAC, SE]
        );
        assert_eq!(escape(b"a\xffb\rc\r\n", false), b"a\xff\xffb\r\0c\r\n");
        assert_eq!(escape(b"\r", true), b"\r");
    }

    #[test]
    fn a_bsd_telnetd_gets_an_answer_to_every_option_it_asks_for() {
        // getterminaltype() in BSD/netkit telnetd waits for WILL or WONT on each of these.
        const TSPEED: u8 = 32;
        const XDISPLOC: u8 = 35;
        const NEW_ENVIRON: u8 = 39;
        let mut n = Negotiator::default();
        let neg = |option| Event::Negotiate {
            command: DO,
            option,
        };
        assert_eq!(n.reply(&neg(OPT_TTYPE), 80, 24), [IAC, WILL, OPT_TTYPE]);
        for o in [TSPEED, XDISPLOC, NEW_ENVIRON] {
            assert_eq!(n.reply(&neg(o), 80, 24), [IAC, WONT, o]);
        }
    }

    #[test]
    fn cr_nul_is_data_once_the_server_sends_binary() {
        let mut p = Parser::default();
        let mut data = Vec::new();
        p.feed(b"a\r\0b", &mut data);
        assert_eq!(data, b"a\rb", "NVT: CR NUL is a line end");
        p.set_binary(true);
        data.clear();
        p.feed(b"a\r\0b", &mut data);
        assert_eq!(data, b"a\r\0b", "binary: every byte is data");
    }
}
