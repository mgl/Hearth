//! Settings and certificates that change while the relay runs.

mod common;

use hearth_server::{Config, config::Connections};
use std::time::Duration;

fn config(max: usize, per_ip: usize) -> Config {
    Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        connections: Connections {
            max,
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
async fn new_limits_apply_without_closing_connections() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let server = hearth_server::start(config(9, 1)).await.unwrap();
        let first = common::quic(server.addr).await.expect("the first");
        assert!(common::quic(server.addr).await.is_err(), "over per_ip");
        assert!(server.reload(&config(9, 9)).unwrap());
        assert!(!server.reload(&config(9, 9)).unwrap(), "nothing changed");
        let second = common::quic(server.addr).await.expect("the second");
        // as many as allowed, over both transports
        assert!(server.reload(&config(2, 9)).unwrap());
        assert!(common::quic(server.addr).await.is_err(), "QUIC over max");
        assert!(common::tcp(server.addr).await.is_err(), "TCP over max");
        server.reload(&config(3, 9)).unwrap();
        common::tcp(server.addr).await.expect("a third");
        for c in [first, second] {
            assert!(c.close_reason().is_none(), "closed by a reload");
        }
        server.shutdown().await;
    })
    .await
    .expect("timed out");
}

#[tokio::test]
async fn limits_follow_the_settings() {
    use hearth_proto::{ClientMsg, ErrorCode, ServerMsg};
    let server = hearth_server::start(config(9, 9)).await.unwrap();
    let mut new = config(9, 9);
    new.files.max_size = 1000;
    new.name = "Chez Zoé".into();
    new.messages.keep = std::time::Duration::from_secs(7200);
    server.reload(&new).unwrap();
    let mut peer = common::Peer::anonymous(server.addr).await;
    let ServerMsg::Welcome {
        keep_messages,
        name,
        ..
    } = &peer.welcome
    else {
        panic!("{:?}", peer.welcome);
    };
    assert_eq!((*keep_messages, name.as_str()), (7200, "Chez Zoé"));
    for (size, fits) in [(1016, true), (1017, false)] {
        let tokens = vec![];
        let create = ClientMsg::BlobCreate {
            req: 1,
            size,
            tokens,
        };
        peer.send(&create).await;
        let refused = matches!(
            peer.next().await,
            ServerMsg::Error {
                code: ErrorCode::TooLarge,
                ..
            }
        );
        assert_eq!(refused, !fits, "{size} bytes, sealed");
    }
    server.shutdown().await;
}

#[tokio::test]
async fn a_renewed_certificate_is_served() {
    let dir = std::env::temp_dir().join(format!("hearth-renewal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let served = |addr| async move { common::browser_certificate(addr).await };
    let server = hearth_server::start(config(9, 9)).await.unwrap();
    let own = served(server.addr).await;

    let (browsers, first) = common::certificate(&dir, "relay.example");
    let new = Config {
        browsers,
        ..config(9, 9)
    };
    assert!(server.reload(&new).unwrap());
    assert!(server.web_hashes().is_empty(), "nothing to pin");
    assert_ne!(own, Some(first.clone()));
    assert_eq!(served(server.addr).await, Some(first.clone()));
    assert!(!server.reload(&new).unwrap(), "the same files");

    // renewed: the certificate is there before its key
    let key = std::fs::read(dir.join("key.pem")).unwrap();
    let (_, second) = common::certificate(&dir, "relay.example");
    let new_key = std::fs::read(dir.join("key.pem")).unwrap();
    std::fs::write(dir.join("key.pem"), key).unwrap();
    assert!(server.reload(&new).is_err(), "not the certificate's key");
    assert_eq!(served(server.addr).await, Some(first));
    std::fs::write(dir.join("key.pem"), new_key).unwrap();
    assert!(server.reload(&new).unwrap());
    assert_eq!(served(server.addr).await, Some(second));

    // another host name alone, then the relay's own certificates again
    let mut renamed = new.clone();
    renamed.browsers.hosts = vec!["other.example".into()];
    assert!(server.reload(&renamed).unwrap());
    assert!(server.reload(&config(9, 9)).unwrap());
    assert_eq!(server.web_hashes().len(), 2);
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn files_go_at_the_rate_of_the_settings() {
    use hearth_proto::{BLOB_CHUNK, ClientMsg};
    let server = hearth_server::start(config(9, 9)).await.unwrap();
    let mut new = config(9, 9);
    new.files.rate = 10 * BLOB_CHUNK as u64;
    server.reload(&new).unwrap();
    let mut peer = common::Peer::anonymous(server.addr).await;
    let start = std::time::Instant::now();
    // a second's worth goes at once
    for (count, at_least) in [(10, 0), (10, 900)] {
        for req in 0..count {
            // (of no file: one that is asked for and is nowhere waits longer)
            let put = ClientMsg::BlobPut {
                req,
                blob: [1; 16],
                index: 0,
                data: vec![0; BLOB_CHUNK],
            };
            peer.send(&put).await;
        }
        for _ in 0..count {
            peer.next().await;
        }
        let took = start.elapsed().as_millis();
        assert!((at_least..at_least + 5000).contains(&took), "{took} ms");
    }
    server.shutdown().await;
}
