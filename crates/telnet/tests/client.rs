use std::time::Duration;

use telnet::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Reads from the server side until `expected` has arrived (in any chunking).
async fn expect(server: &mut tokio::net::TcpStream, expected: &[u8]) -> Vec<u8> {
    let mut got = Vec::new();
    let mut buf = [0u8; 256];
    tokio::time::timeout(Duration::from_secs(5), async {
        while !got.windows(expected.len()).any(|w| w == expected) {
            let n = server.read(&mut buf).await.unwrap();
            assert!(n > 0, "client closed; got {got:?}");
            got.extend_from_slice(&buf[..n]);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {expected:?}, got {got:?}"));
    got
}

#[tokio::test(flavor = "multi_thread")]
async fn negotiates_terminal_type_and_size_then_carries_data() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = tokio::spawn(async move {
        connect(
            "127.0.0.1",
            port,
            100,
            30,
            "vt220",
            Some(Duration::from_secs(30)),
            Duration::from_secs(15),
        )
        .await
        .unwrap()
    });
    let (mut server, _) = listener.accept().await.unwrap();
    let Session { mut output, input } = client.await.unwrap();

    server
        .write_all(&[
            IAC, DO, OPT_TTYPE, IAC, DO, OPT_NAWS, IAC, WILL, OPT_ECHO, IAC, SB, OPT_TTYPE, 1, IAC,
            SE,
        ])
        .await
        .unwrap();
    server.write_all(b"login: ").await.unwrap();
    assert_eq!(output.next().await.unwrap(), b"login: ");

    let replies = expect(&mut server, &[IAC, SE]).await;
    for needed in [
        &[IAC, WILL, OPT_TTYPE][..],
        &[
            IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS, 0, 100, 0, 30, IAC, SE,
        ],
        &[IAC, DO, OPT_ECHO],
        &[IAC, SB, OPT_TTYPE, 0, b'V', b'T', b'2', b'2', b'0', IAC, SE],
    ] {
        assert!(
            replies.windows(needed.len()).any(|w| w == needed),
            "missing {needed:?} in {replies:?}"
        );
    }

    input.resize(132, 43).await.unwrap();
    expect(&mut server, &[IAC, SB, OPT_NAWS, 0, 132, 0, 43, IAC, SE]).await;
    input.send(b"root\xff\r").await.unwrap();
    expect(&mut server, b"root\xff\xff\r\0").await;
    input.keepalive().await.unwrap();
    expect(&mut server, &[IAC, NOP]).await;
    // A NOP from the server is no data for the terminal.
    server.write_all(&[IAC, NOP, b'$']).await.unwrap();
    assert_eq!(output.next().await.unwrap(), b"$");

    drop(server);
    assert_eq!(
        output.next().await,
        None,
        "closed connection ends the output"
    );
    assert!(!output.dropped(), "the server closed it: no reconnect");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_connection_counts_as_dropped() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = tokio::spawn(async move {
        connect(
            "127.0.0.1",
            port,
            80,
            24,
            "vt220",
            None,
            Duration::from_secs(15),
        )
        .await
        .unwrap()
    });
    let (server, _) = listener.accept().await.unwrap();
    let Session { mut output, .. } = client.await.unwrap();
    // RST instead of FIN: linger 0, then close.
    socket2::SockRef::from(&server)
        .set_linger(Some(Duration::ZERO))
        .unwrap();
    drop(server);
    assert_eq!(output.next().await, None);
    assert!(output.dropped());
}
