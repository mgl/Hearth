//! A browser whose network blocks UDP: a WebSocket to the relay's TCP port,
//! over TLS with the relay's CA certificate, carrying the TCP fallback's
//! records, through the browser's handshake (challenge, then a signed hello
//! bound to the host name).

use futures_util::{SinkExt, StreamExt};
use hearth_proto::frame::{read_frame, write_frame};
use hearth_proto::record::{self, Parser};
use hearth_proto::*;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>;

/// A relay for `localhost` with a CA certificate, and that certificate.
async fn relay(
    dir: &std::path::Path,
) -> (
    hearth_server::ServerHandle,
    rustls::pki_types::CertificateDer<'static>,
) {
    std::fs::create_dir_all(dir).unwrap();
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let web = hearth_server::WebPki {
        cert_pem: dir.join("cert.pem"),
        key_pem: dir.join("key.pem"),
        names: vec!["localhost".into()],
    };
    std::fs::write(&web.cert_pem, cert.pem()).unwrap();
    std::fs::write(&web.key_pem, key.serialize_pem()).unwrap();
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        web: Some(web),
        ..Default::default()
    })
    .await
    .unwrap();
    (server, cert.der().clone())
}

/// What a browser does: TLS checked against the CA certificate, offering
/// HTTP/1.1, then the WebSocket handshake to `path`.
async fn connect(
    addr: std::net::SocketAddr,
    ca: &rustls::pki_types::CertificateDer<'static>,
    path: &str,
) -> Result<Ws, tokio_tungstenite::tungstenite::Error> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca.clone()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(tls))
        .connect("localhost".try_into().unwrap(), tcp)
        .await
        .expect("the relay serves its CA certificate to browsers");
    let url = format!("wss://localhost:{}{path}", addr.port());
    tokio_tungstenite::client_async(url, tls)
        .await
        .map(|(ws, _)| ws)
}

/// `m` as one control record appended to `r`.
async fn encode(m: &ClientMsg, r: &mut Vec<u8>) {
    let mut frame = Vec::new();
    write_frame(&mut frame, m).await.unwrap();
    record::encode(record::CONTROL, &frame, r);
}

async fn send(ws: &mut Ws, m: &ClientMsg) {
    let mut r = Vec::new();
    encode(m, &mut r).await;
    ws.send(Message::binary(r)).await.unwrap();
}

/// The next control message, from records in messages of any size; `None`
/// once the relay closed.
async fn recv(ws: &mut Ws, parser: &mut Parser, control: &mut Vec<u8>) -> Option<ServerMsg> {
    let mut closed = false;
    loop {
        let mut scratch = Vec::new();
        let mut rest: &[u8] = control;
        if let Ok(Some(m)) = read_frame::<_, ServerMsg>(&mut rest, &mut scratch).await {
            let used = control.len() - rest.len();
            control.drain(..used);
            return Some(m);
        }
        if closed {
            return None;
        }
        let Some(Ok(m)) = ws.next().await else {
            return None;
        };
        parser.push(&m.into_data());
        for (kind, payload) in parser.by_ref() {
            match kind {
                record::CONTROL => control.extend(payload),
                _ => closed = true,
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browsers_connect_over_a_websocket() {
    let dir = std::env::temp_dir().join(format!("hearth-ws-{}", std::process::id()));
    let (server, ca) = relay(&dir).await;
    tokio::time::timeout(Duration::from_secs(20), async {
        // only the Hearth path
        assert!(connect(server.addr, &ca, "/other").await.is_err());

        let mut ws = connect(server.addr, &ca, WEB_PATH).await.unwrap();
        let (mut parser, mut control) = (Parser::default(), Vec::new());
        send(&mut ws, &ClientMsg::Challenge).await;
        let Some(ServerMsg::Challenge { nonce }) = recv(&mut ws, &mut parser, &mut control).await
        else {
            panic!("no challenge");
        };
        let me = hearth_crypto::identity::Identity::generate();
        let binding = WebBinding::Host("localhost".into());
        let hello = |binding: WebBinding, sig| ClientMsg::WebHello {
            version: PROTOCOL_VERSION,
            identity: me.public,
            binding,
            sig,
        };
        let sig = me.sign(&web_auth_message(&nonce, &binding));
        send(&mut ws, &hello(binding, sig)).await;
        let welcome = recv(&mut ws, &mut parser, &mut control).await;
        assert!(
            matches!(welcome, Some(ServerMsg::Welcome { .. })),
            "{welcome:?}"
        );

        // a WebSocket ping (empty, so its pong carries no record bytes) keeps
        // the session, and 200 requests in one message (within the relay's
        // burst, each `t` a 10-byte varint) are taken whole
        ws.send(Message::Ping(Vec::new().into())).await.unwrap();
        let mut pings = Vec::new();
        for t in u64::MAX - 200..u64::MAX {
            encode(&ClientMsg::Ping { t }, &mut pings).await;
        }
        assert!(pings.len() > 2048, "{}", pings.len());
        ws.send(Message::binary(pings)).await.unwrap();
        for t in u64::MAX - 200..u64::MAX {
            let pong = recv(&mut ws, &mut parser, &mut control).await;
            assert!(
                matches!(pong, Some(ServerMsg::Pong { t: p }) if p == t),
                "{pong:?}"
            );
        }

        // a binding to another host is refused
        let mut ws = connect(server.addr, &ca, WEB_PATH).await.unwrap();
        let (mut parser, mut control) = (Parser::default(), Vec::new());
        send(&mut ws, &ClientMsg::Challenge).await;
        let Some(ServerMsg::Challenge { nonce }) = recv(&mut ws, &mut parser, &mut control).await
        else {
            panic!("no challenge");
        };
        let other = WebBinding::Host("evil.example".into());
        let sig = me.sign(&web_auth_message(&nonce, &other));
        send(&mut ws, &hello(other, sig)).await;
        let refused = recv(&mut ws, &mut parser, &mut control).await;
        // an error, or just the close that may overtake it
        assert!(
            matches!(refused, None | Some(ServerMsg::Error { .. })),
            "{refused:?}"
        );
    })
    .await
    .expect("timed out");
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}
