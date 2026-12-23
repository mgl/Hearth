//! A network that blocks UDP: the clients reach the relay through a TCP
//! port forwarder, where nothing answers over UDP. They must fall back to
//! TLS/TCP, then message and call (with E2E media both ways) as usual.

use hearth_client::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn tmp() -> PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("hearth-tcp-{n:x}"))
}

fn start(server: &str) -> ClientHandle {
    start_in_runtime(ClientConfig {
        server: Some(server.into()),
        data_dir: tmp(),
        passphrase: None,
        audio: false,
    })
    .unwrap()
}

async fn wait<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            let e = h.events.recv().await.expect("event channel closed");
            if let Some(t) = f(&e) {
                return t;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

/// Forwards TCP only, to the relay's TCP port.
async fn tcp_only_forwarder(to: std::net::SocketAddr) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut a, _)) = l.accept().await {
            tokio::spawn(async move {
                if let Ok(mut b) = tokio::net::TcpStream::connect(to).await {
                    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
                }
            });
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn falls_back_to_tcp_when_udp_is_blocked() {
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let via = tcp_only_forwarder(server.addr).await.to_string();

    let t0 = Instant::now();
    let a = start(&via);
    let b = start(&via);
    for h in [&a, &b] {
        let tcp = wait(h, "connection", |e| match e {
            Event::Connection(ConnState::Connected { tcp, .. }) => Some(*tcp),
            _ => None,
        })
        .await;
        assert!(tcp, "connected without UDP, so over TCP");
    }
    // QUIC gets the head start, then TCP wins
    let took = t0.elapsed();
    assert!(took < Duration::from_secs(5), "fallback took {took:?}");

    // messaging
    a.send(Command::AddContact {
        id: b.me,
        name: "Bob".into(),
    });
    b.send(Command::AddContact {
        id: a.me,
        name: "Alice".into(),
    });
    a.send(Command::SendText {
        conv: ConvId::Direct(b.me),
        channel: None,
        body: "over tcp".into(),
        reply: None,
    });
    wait(&b, "message", |e| match e {
        Event::Message(m) if m.body == "over tcp" && !m.outgoing => Some(()),
        _ => None,
    })
    .await;

    // a call, media both ways (datagrams carried in the TCP stream)
    a.send(Command::StartCall(b.me));
    let call = wait(&b, "incoming call", |e| match e {
        Event::IncomingCall { call, from } if *from == a.me => Some(*call),
        _ => None,
    })
    .await;
    b.send(Command::AcceptCall(call));
    for (h, peer) in [(&a, b.me), (&b, a.me)] {
        wait(h, "call active", |e| match e {
            Event::Call(Some(cv)) if cv.participants.contains(&peer) => Some(()),
            _ => None,
        })
        .await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await; // key switch-over delay
    for _ in 0..50 {
        a.send_raw_media_frame(&[0xAB; 80]);
        b.send_raw_media_frame(&[0xCD; 80]);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (sa, sb) = (a.media_stats(), b.media_stats());
    assert!(sb.received >= 45, "B received {sb:?}");
    assert!(sa.received >= 45, "A received {sa:?}");
    assert_eq!((sa.rejected, sb.rejected), (0, 0));
    // the quality report sees the TCP path (RTT from pings)
    let q = wait(&b, "call quality", |e| match e {
        Event::CallQuality(q) => Some(*q),
        _ => None,
    })
    .await;
    assert!(q.rtt_ms.is_some(), "{q:?}");
    b.send(Command::LeaveCall);
    wait(&a, "call ended", |e| {
        matches!(e, Event::Call(None)).then_some(())
    })
    .await;

    // the relay shuts down: it closes the TCP connections as it does QUIC
    // ones, and the clients know at once
    let t = std::time::Instant::now();
    server.shutdown().await;
    for h in [&a, &b] {
        wait(h, "disconnection", |e| {
            matches!(
                e,
                Event::Connection(ConnState::Connecting { .. } | ConnState::Offline { .. })
            )
            .then_some(())
        })
        .await;
    }
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "the clients learned of the shutdown after {:?}",
        t.elapsed()
    );
}
