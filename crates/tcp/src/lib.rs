//! Connecting over TCP, the same for SSH, Telnet and RDP.

use std::io::{Error, ErrorKind};
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;

/// Tries after the first one, and the wait before each.
const AGAIN: u32 = 3;
const WAIT: Duration = Duration::from_millis(300);

/// Time for each address but the last, when a name has several (an IPv6 route that drops
/// packets must not use up the whole connect, leaving IPv4 untried).
const PER_ADDRESS: Duration = Duration::from_secs(5);

/// One spelling per server, so that another spelling in the (synced) hosts file cannot pass
/// for a server not seen before.
pub fn canonical(host: &str) -> String {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let host = host.trim_end_matches('.');
    // `IpAddr` takes no zone (`fe80::1%eth0`).
    let (ip, zone) = match host.split_once('%') {
        Some((ip, zone)) => (ip, Some(zone)),
        None => (host, None),
    };
    // A v4-mapped address connects to the IPv4 server, and so do the resolver's other forms.
    let ip = ip
        .parse()
        .ok()
        .or_else(|| inet_aton(ip).map(std::net::IpAddr::V4));
    match (ip, zone) {
        (Some(ip), None) => ip.to_canonical().to_string(),
        (Some(ip), Some(zone)) => format!("{}%{}", ip.to_canonical(), zone.to_ascii_lowercase()),
        (None, _) => host.to_ascii_lowercase(),
    }
}

/// IPv4 as `inet_aton`, and so the system resolver, reads it: one to four numbers, decimal,
/// octal (leading `0`) or hex (`0x`), the last one filling the bytes left.
fn inet_aton(host: &str) -> Option<std::net::Ipv4Addr> {
    let parts = host
        .split('.')
        .map(|p| {
            let (digits, radix) = match p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
                Some(hex) => (hex, 16),
                None if p.len() > 1 && p.starts_with('0') => (&p[1..], 8),
                None => (p, 10),
            };
            // `from_str_radix` alone would take a `+`.
            if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u32::from_str_radix(digits, radix).ok()
        })
        .collect::<Option<Vec<u32>>>()?;
    let (&last, first) = parts.split_last()?;
    if first.len() > 3 || first.iter().any(|&n| n > 255) {
        return None;
    }
    let free = 32 - 8 * first.len();
    if u64::from(last) >> free != 0 {
        return None;
    }
    let high = first
        .iter()
        .enumerate()
        .fold(0, |a, (i, &n)| a | n << (24 - 8 * i));
    Some(std::net::Ipv4Addr::from(high | last))
}

/// Connects, trying the name's addresses in the system's order. No time limit of its own for
/// the last address: the caller has one.
pub async fn connect(host: &str, port: u16) -> Result<TcpStream, Error> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    // The whole round of addresses, not each one: an unreachable IPv6 address must not cost
    // the waits before IPv4 is tried.
    if cfg!(target_os = "macos") {
        patiently(|| each(&addrs)).await
    } else {
        each(&addrs).await
    }
}

async fn each(addrs: &[SocketAddr]) -> Result<TcpStream, Error> {
    let mut last = Error::new(ErrorKind::NotFound, "no address");
    for (i, &a) in addrs.iter().enumerate() {
        let r = if i + 1 < addrs.len() {
            tokio::time::timeout(PER_ADDRESS, TcpStream::connect(a))
                .await
                .unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()))
        } else {
            TcpStream::connect(a).await
        };
        match r {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// The silence after which a connection with keepalive is given up: long enough that a short
/// break (Wi-Fi moving, a router restarting) does not end a session.
const DEAD: Duration = Duration::from_secs(90);
/// The longest keepalive that still gets a limit on unacknowledged data: beyond it the limit
/// would be no sooner than the system's own.
const LIMITED: Duration = Duration::from_secs(15 * 60);

/// A session's socket: no delay for small packets and, with the host's keepalive `every`
/// (`None`: off, the connection is never given up here), probes of an idle connection and a
/// limit on data the server does not acknowledge, so a server gone without a word (power cut,
/// NAT entry dropped) shows up as a closed session within minutes.
pub fn tune(stream: &TcpStream, every: Option<Duration>) {
    let _ = stream.set_nodelay(true);
    let Some(every) = every else { return };
    let socket = socket2::SockRef::from(stream);
    let interval = every.clamp(Duration::from_secs(1), Duration::from_secs(15));
    let _ = socket.set_tcp_keepalive(
        &socket2::TcpKeepalive::new()
            .with_time(every)
            .with_interval(interval)
            .with_retries((DEAD.as_secs() / interval.as_secs()) as u32),
    );
    // Not shorter than the idle time and the probes: on Linux it also ends those.
    if every <= LIMITED {
        limit(&socket, every + DEAD);
    }
}

#[cfg(target_os = "linux")]
fn limit(socket: &socket2::SockRef<'_>, after: Duration) {
    let _ = socket.set_tcp_user_timeout(Some(after));
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn limit(socket: &socket2::SockRef<'_>, after: Duration) {
    use std::os::fd::AsRawFd as _;
    // <netinet/tcp.h>, in seconds; not in the libc crate.
    const TCP_RXT_CONNDROPTIME: libc::c_int = 0x80;
    let seconds = after.as_secs() as libc::c_int;
    // SAFETY: an open socket of `socket`, and a pointer to an int with its size.
    unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_TCP,
            TCP_RXT_CONNDROPTIME,
            (&raw const seconds).cast(),
            size_of_val(&seconds) as libc::socklen_t,
        );
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn limit(socket: &socket2::SockRef<'_>, after: Duration) {
    use std::os::windows::io::AsRawSocket as _;
    use windows_sys::Win32::Networking::WinSock::{IPPROTO_TCP, TCP_MAXRT, setsockopt};
    let seconds = after.as_secs() as u32;
    // SAFETY: an open socket of `socket`, and a pointer to a DWORD with its size.
    unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            IPPROTO_TCP,
            TCP_MAXRT,
            (&raw const seconds).cast(),
            size_of_val(&seconds) as i32,
        );
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn limit(_: &socket2::SockRef<'_>, _: Duration) {}

/// macOS checks the Local Network permission during a program's first connection, and refuses
/// that one at once ("No route to host") even when the permission was given long ago; a moment
/// later it lets the same connection through. Seen again when the system forgets the answer.
async fn patiently<T, F>(mut connect: impl FnMut() -> F) -> Result<T, Error>
where
    F: Future<Output = Result<T, Error>>,
{
    for _ in 0..AGAIN {
        match connect().await {
            Err(e) if e.kind() == ErrorKind::HostUnreachable => tokio::time::sleep(WAIT).await,
            done => return done,
        }
    }
    connect().await
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_spelling_per_server() {
        for (a, b) in [
            ("Server.Example.", "server.example"),
            ("[::ffff:10.0.0.5]", "10.0.0.5"),
            ("012.0.0.5", "10.0.0.5"),
            ("FE80::1%Eth0", "fe80::1%eth0"),
        ] {
            assert_eq!(super::canonical(a), b);
        }
    }

    use super::*;

    /// Answers in turn, then "connected"; how many times it was asked and what came out.
    async fn run(errors: &[ErrorKind]) -> (usize, Result<(), ErrorKind>) {
        let mut asked = 0;
        let result = patiently(|| {
            asked += 1;
            std::future::ready(errors.get(asked - 1).map_or(Ok(()), |&e| Err(e.into())))
        });
        let result = result.await.map_err(|e: Error| e.kind());
        (asked, result)
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_missing_route_is_tried_again() {
        use ErrorKind::{ConnectionRefused, HostUnreachable};
        assert_eq!(run(&[]).await, (1, Ok(())));
        assert_eq!(run(&[HostUnreachable]).await, (2, Ok(())));
        assert_eq!(run(&[HostUnreachable; 9]).await, (4, Err(HostUnreachable)));
        let refused = run(&[ConnectionRefused]).await;
        assert_eq!(refused, (1, Err(ConnectionRefused)));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn keepalive_off_leaves_the_connection_alone() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        for (every, limit) in [(None, None), (Some(30), Some(120)), (Some(3600), None)] {
            let stream = connect("127.0.0.1", port).await.unwrap();
            tune(&stream, every.map(Duration::from_secs));
            let socket = socket2::SockRef::from(&stream);
            assert!(stream.nodelay().unwrap());
            assert_eq!(socket.keepalive().unwrap(), every.is_some());
            let limit = limit.map(Duration::from_secs);
            assert_eq!(socket.tcp_user_timeout().unwrap(), limit, "{every:?}");
        }
    }

    #[tokio::test]
    async fn connects() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        assert!(connect("127.0.0.1", port).await.is_ok());
    }
}
