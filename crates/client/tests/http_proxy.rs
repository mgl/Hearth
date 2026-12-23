//! A network where only an HTTP proxy reaches the outside: the relay's name
//! does not even resolve here. The client must tunnel TLS/TCP through the
//! proxy `HTTPS_PROXY` names, then message as usual. Alone in its binary:
//! it sets that variable for the whole process.

use hearth_client::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

/// A CONNECT proxy that resolves `relay.invalid` to `relay`, and records
/// the request heads it was sent.
async fn proxy(relay: std::net::SocketAddr) -> (std::net::SocketAddr, Arc<Mutex<Vec<String>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut a, _)) = l.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(a.read_u8().await.unwrap());
                }
                let head = String::from_utf8(head).unwrap();
                log.lock().unwrap().push(head.clone());
                if head.starts_with(&format!("CONNECT relay.invalid:{} ", relay.port()))
                    && let Ok(mut b) = tokio::net::TcpStream::connect(relay).await
                {
                    a.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                        .await
                        .unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
                } else {
                    let _ = a.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
                }
            });
        }
    });
    (addr, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tunnels_through_an_http_proxy() {
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let (via, seen) = proxy(server.addr).await;
    // SAFETY: the only test in this binary, set before any client starts
    unsafe { std::env::set_var("HTTPS_PROXY", format!("http://user:pass@{via}")) };

    let relay = format!("relay.invalid:{}", server.addr.port());
    let [a, b] = [0, 1].map(|i| {
        start_in_runtime(ClientConfig {
            server: Some(relay.clone()),
            data_dir: std::env::temp_dir().join(format!(
                "hearth-proxy-{i}-{:x}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )),
            passphrase: None,
            audio: false,
        })
        .unwrap()
    });
    for h in [&a, &b] {
        let tcp = wait(h, "connection", |e| match e {
            Event::Connection(ConnState::Connected { tcp, .. }) => Some(*tcp),
            _ => None,
        })
        .await;
        assert!(tcp, "through the proxy, so over TCP");
    }

    a.send(Command::AddContact {
        id: b.me,
        name: "Bob".into(),
    });
    a.send(Command::SendText {
        conv: ConvId::Direct(b.me),
        channel: None,
        body: "through the proxy".into(),
        reply: None,
    });
    wait(&b, "message", |e| match e {
        Event::Message(m) if m.body == "through the proxy" => Some(()),
        _ => None,
    })
    .await;
    // each client's signed-in connection, and the anonymous one it sent on
    let heads = seen.lock().unwrap().clone();
    assert!(heads.len() >= 3, "{heads:?}");
    for h in heads {
        // user:pass
        assert!(
            h.contains("\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\n"),
            "{h}"
        );
    }
}
