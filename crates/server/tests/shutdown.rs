//! A relay that shuts down gives its port back at once, for UDP and TCP, and
//! closes the connections it held: a relay restarted in place must get the
//! same port, with its TLS/TCP fallback.

mod common;

use std::time::Duration;
use tokio::io::AsyncReadExt;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relay_gives_its_port_back() {
    let mut listen: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
    for _ in 0..20 {
        let relay = hearth_server::start(hearth_server::Config {
            listen,
            data: None,
            ..Default::default()
        })
        .await
        .expect("the port of the previous relay is still taken");
        listen = relay.addr;
        // a client over TCP, still in its TLS handshake
        let mut tcp = tokio::net::TcpStream::connect(listen).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        relay.shutdown().await;

        let mut b = [0u8; 64];
        let read = tokio::time::timeout(Duration::from_secs(1), tcp.read(&mut b)).await;
        assert!(
            matches!(read, Ok(Ok(0) | Err(_))),
            "the relay kept a TCP connection open after shutdown"
        );
        std::net::UdpSocket::bind(listen).expect("UDP port still taken after shutdown");
        std::net::TcpListener::bind(listen).expect("TCP port still taken after shutdown");
    }
}

/// A client gives up, and of its packets only the last arrives, which says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_gave_up_does_not_hold_the_relay() {
    let relay = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        data: None,
        ..Default::default()
    })
    .await
    .unwrap();
    let network = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let attempt = tokio::spawn(common::quic(network.local_addr().unwrap()));
    let mut packet = [0; 2048];
    network.recv(&mut packet).await.unwrap();
    attempt.abort();
    let mut last = 0;
    while let Ok(n) =
        tokio::time::timeout(Duration::from_millis(500), network.recv(&mut packet)).await
    {
        last = n.unwrap();
    }
    network.send_to(&packet[..last], relay.addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let addr = relay.addr;
    let stopped = tokio::time::timeout(Duration::from_secs(4), relay.shutdown()).await;
    assert!(stopped.is_ok(), "still not stopped");
    std::net::UdpSocket::bind(addr).expect("UDP port still taken after shutdown");
}
