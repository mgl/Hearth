//! Which connections the relay lets in, over QUIC and TLS/TCP.

mod common;

use std::time::Duration;
use tokio::io::AsyncReadExt;

fn config(per_ip: usize) -> hearth_server::Config {
    hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        connections: hearth_server::config::Connections {
            max: 100,
            per_ip,
            new_per_ip: 100,
            check_clients: true,
            requests: 500,
            requests_per_ip: 10,
        },
        ..Default::default()
    }
}

#[tokio::test]
async fn admitted_connections_wait_for_their_hello() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let server = hearth_server::start(config(4)).await.unwrap();
        let q = common::quic(server.addr).await.expect("QUIC refused");
        // over TLS/TCP: the relay keeps the connection, waiting for the hello
        let mut t = common::tcp(server.addr).await.expect("TLS/TCP refused");
        let mut buf = [0u8; 1];
        let read = tokio::time::timeout(Duration::from_millis(1500), t.read(&mut buf)).await;
        assert!(
            read.is_err(),
            "the relay closed an admitted connection: {read:?}"
        );
        q.close(0u32.into(), b"");
        server.shutdown().await;
    })
    .await
    .expect("timed out");
}

#[tokio::test]
async fn connections_over_the_per_address_limit_are_refused() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let server = hearth_server::start(config(0)).await.unwrap();
        let q = common::quic(server.addr).await;
        assert!(q.is_err(), "QUIC admitted over the limit");
        // over TCP, closed before TLS
        let mut t = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        let mut buf = [0u8; 1];
        let n = tokio::time::timeout(Duration::from_secs(3), t.read(&mut buf))
            .await
            .expect("the relay kept a connection over the limit");
        assert!(matches!(n, Ok(0) | Err(_)), "{n:?}");
        server.shutdown().await;
    })
    .await
    .expect("timed out");
}

#[tokio::test]
async fn a_closed_connection_frees_only_its_own_place() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let server = hearth_server::start(config(2)).await.unwrap();
        let first = common::quic(server.addr).await.expect("first");
        let second = common::quic(server.addr).await.expect("second");
        first.close(0u32.into(), b"");
        // the relay notices the close, and frees that one place
        let mut third = None;
        for _ in 0..100 {
            if let Ok(c) = common::quic(server.addr).await {
                third = Some(c);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let third = third.expect("the closed connection's place was not freed");
        assert!(
            common::quic(server.addr).await.is_err(),
            "admitted over the limit after a close"
        );
        drop((second, third));
        server.shutdown().await;
    })
    .await
    .expect("timed out");
}
