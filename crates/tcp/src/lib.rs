//! Connecting over TCP, the same for SSH, Telnet and RDP.

use std::io::{Error, ErrorKind};
use std::time::Duration;

use tokio::net::TcpStream;

/// Tries after the first one, and the wait before each.
const AGAIN: u32 = 3;
const WAIT: Duration = Duration::from_millis(300);

/// Connects. No time limit of its own: the caller has one.
pub async fn connect(host: &str, port: u16) -> Result<TcpStream, Error> {
    if cfg!(target_os = "macos") {
        patiently(|| TcpStream::connect((host, port))).await
    } else {
        TcpStream::connect((host, port)).await
    }
}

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

    #[tokio::test]
    async fn connects() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        assert!(connect("127.0.0.1", port).await.is_ok());
    }
}
