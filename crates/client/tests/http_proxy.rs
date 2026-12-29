//! A network where only an HTTP proxy reaches the outside: the relay's name
//! does not even resolve here. The client must tunnel TLS/TCP through the
//! proxy `HTTPS_PROXY` names, or that of its settings, signing in to it with
//! NTLM, then message as usual. Alone in its binary: it sets that variable for the whole process.

#![expect(unsafe_code, reason = "sets an environment variable")]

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

/// An NTLM challenge without target information.
const CHALLENGE: &str = "TlRMTVNTUAACAAAAAAAAAAAAAAAFgggAASNFZ4mrze8AAAAAAAAAAAAAAAAwAAAA";

async fn head(s: &mut tokio::net::TcpStream) -> Option<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.ok()?);
    }
    String::from_utf8(head).ok()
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
                // refuses the first request of a connection without a
                // message, and closes it; challenges the first message
                let Some(mut last) = head(&mut a).await else {
                    return;
                };
                log.lock().unwrap().push(last.clone());
                if !last.contains("Proxy-Authorization: ") {
                    let _ = a
                        .write_all(b"HTTP/1.1 407 No\r\nProxy-Authenticate: Negotiate\r\nProxy-Authenticate: NTLM\r\nProxy-Authenticate: Basic realm=\"x\"\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                let refusal = format!(
                    "HTTP/1.1 407 No\r\nProxy-Authenticate: NTLM {CHALLENGE}\r\nContent-Length: 2\r\n\r\nno"
                );
                a.write_all(refusal.as_bytes()).await.unwrap();
                last = head(&mut a).await.expect("an answer to the challenge");
                log.lock().unwrap().push(last.clone());
                let head = last;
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
    unsafe { std::env::set_var("HTTPS_PROXY", format!("http://CORP%5Cuser:pass@{via}")) };

    let relay = format!("relay.invalid:{}", server.addr.port());
    let client = |i, server| {
        start_in_runtime(ClientConfig {
            server,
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
    };
    let [a, b] = [0, 1].map(|i| client(i, Some(relay.clone())));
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
    // each client's signed-in connection, and the anonymous one it sent on:
    // asked for credentials, then negotiated and answered the challenge
    let heads = seen.lock().unwrap().clone();
    let with = |auth: &str| heads.iter().filter(|h| h.contains(auth)).count();
    // NTLMSSP, then 1 or 3
    let first = with("\r\nProxy-Authorization: NTLM TlRMTVNTUAABAAAA");
    let answers = with("\r\nProxy-Authorization: NTLM TlRMTVNTUAADAAAA");
    assert!(answers >= 3 && first >= answers, "{heads:?}");
    assert_eq!(with("Basic"), 0, "the password in clear: {heads:?}");

    // the same proxy, from the settings and before a relay is chosen
    // SAFETY: no client reads it now, but for connecting again, which these
    // do not
    unsafe { std::env::remove_var("HTTPS_PROXY") };
    for h in [&a, &b] {
        h.send(Command::Shutdown);
    }
    let c = client(2, None);
    let mut proxy = ProxySettings {
        mode: ProxyMode::Manual,
        address: via.to_string(),
        user: "CORP\\user".into(),
        password: "pass".into(),
    };
    c.send(Command::SetProxy(proxy.clone()));
    c.send(Command::SetRelay(relay));
    wait(&c, "connection by the settings", |e| match e {
        Event::Connection(ConnState::Connected { tcp: true, .. }) => Some(()),
        _ => None,
    })
    .await;
    // the session under way does not outlive the choice
    proxy.mode = ProxyMode::Off;
    c.send(Command::SetProxy(proxy));
    wait(&c, "a name that does not resolve", |e| match e {
        Event::Connection(ConnState::Offline { reason, .. }) => {
            reason.contains("resolve relay.invalid").then_some(())
        }
        _ => None,
    })
    .await;
}
