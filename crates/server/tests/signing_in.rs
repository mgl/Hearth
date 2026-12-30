//! Who the relay lets sign in, over QUIC and from a browser.

mod common;

use common::Peer;
use hearth_crypto::identity::Identity;
use hearth_proto::frame::{read_frame, write_frame};
use hearth_proto::*;
use std::net::SocketAddr;

async fn relay() -> hearth_server::ServerHandle {
    hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap()
}

/// What the relay answers to `m`, sent first over a new QUIC connection;
/// None if it closes it.
async fn greet(
    addr: SocketAddr,
    m: impl FnOnce(&quinn::Connection) -> ClientMsg,
) -> Option<ServerMsg> {
    let conn = common::quic(addr).await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &m(&conn)).await.unwrap();
    read_frame(&mut recv, &mut Vec::new()).await.ok().flatten()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_owner_of_an_identity_signs_in_with_it() {
    let server = relay().await;
    let (me, other) = (Identity::generate(), Identity::generate());
    let hello = |label: &[u8], signer: &Identity, version| {
        let label = label.to_vec();
        let secret = signer.to_secret();
        let key = Box::new(me.key().clone());
        move |c: &quinn::Connection| {
            let mut binding = [0u8; 32];
            c.export_keying_material(&mut binding, &label, b"").unwrap();
            let signer = Identity::from_secret(&secret).unwrap();
            ClientMsg::Hello {
                version,
                key: key.clone(),
                sig: Box::new(signer.sign(&[AUTH_SIGN_CONTEXT, &binding].concat())),
            }
        }
    };
    let (ours, version) = (AUTH_EXPORTER_LABEL, PROTOCOL_VERSION);
    let welcome = greet(server.addr, hello(ours, &me, version)).await;
    assert!(
        matches!(welcome, Some(ServerMsg::Welcome { .. })),
        "{welcome:?}"
    );
    let refused = |code| Some(ServerMsg::Error { req: 0, code });
    // signed by someone else, or for another connection
    for forged in [hello(ours, &other, version), hello(b"other", &me, version)] {
        let got = greet(server.addr, forged).await;
        assert_eq!(got, refused(ErrorCode::AuthFailed));
    }
    let got = greet(server.addr, hello(ours, &me, version + 1)).await;
    assert_eq!(got, refused(ErrorCode::VersionMismatch));
    // a browser's greeting: these clients sign their TLS session instead
    let got = greet(server.addr, |_| ClientMsg::Challenge).await;
    assert_eq!(got, None);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browsers_connect_to_the_path_of_hearth_only() {
    let server = relay().await;
    let connect = async |path: &str| {
        let conn = common::quic_as(server.addr, WEB_ALPN).await.unwrap();
        let url = format!("https://localhost:{}{path}", server.addr.port());
        web_transport_quinn::Session::connect(conn, url::Url::parse(&url).unwrap()).await
    };
    assert!(connect("/other").await.is_err());
    let session = connect(WEB_PATH).await.unwrap();
    let (mut send, mut recv) = session.open_bi().await.unwrap();
    write_frame(&mut send, &ClientMsg::Challenge).await.unwrap();
    let got: Option<ServerMsg> = read_frame(&mut recv, &mut Vec::new()).await.unwrap();
    assert!(matches!(got, Some(ServerMsg::Challenge { .. })), "{got:?}");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_takes_over_stays_reachable() {
    let server = relay().await;
    let first = Identity::generate();
    let second = Identity::from_secret(&first.to_secret()).unwrap();
    let to = vec![first.public.into()];
    let mut first = Peer::with(server.addr, first).await;
    let mut second = Peer::with(server.addr, second).await;
    assert_eq!(first.next().await, ServerMsg::Replaced);
    assert!(first.closed().await);
    // its end, which the relay handles about now, does not affect the other
    let mut anon = Peer::anonymous(server.addr).await;
    for req in 0..10 {
        let payload = vec![req as u8; 10];
        let to = to.clone();
        anon.send(&ClientMsg::Send { req, to, payload }).await;
        assert_eq!(anon.next().await, ServerMsg::Sent { req, full: vec![] });
        let got = second.next().await;
        assert!(matches!(got, ServerMsg::Deliver { .. }), "{got:?}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    server.shutdown().await;
}
