//! The relay's life cycle: start, certificates handed to browsers, shutdown
//! with its state saved, and a restart on the same data.

mod common;

use std::time::Duration;

fn config(dir: &std::path::Path) -> hearth_server::Config {
    hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        data: Some(dir.to_path_buf()),
        ..Default::default()
    }
}

#[tokio::test]
async fn restart_keeps_identity_certificates_and_state() {
    let dir = std::env::temp_dir().join(format!("hearth-lifecycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    tokio::time::timeout(Duration::from_secs(30), async {
        let server = hearth_server::start(config(&dir)).await.unwrap();
        // browsers pin the current and the next certificate
        let hashes = server.web_hashes();
        assert_eq!(hashes.len(), 2);
        assert_ne!(hashes[0], hashes[1]);
        assert!(hashes.iter().all(|h| h.iter().any(|&b| b != 0 && b != 1)));
        let cert = server.cert_der.clone();
        server.shutdown().await;
        assert!(dir.join("store").exists());

        // the same data: same pinned identity, same browser certificates
        let again = hearth_server::start(config(&dir)).await.unwrap();
        assert_eq!(again.cert_der, cert);
        assert_eq!(again.web_hashes(), hashes);
        again.shutdown().await;
    })
    .await
    .expect("the relay did not start or stop in time");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ca_certificate_means_nothing_to_pin() {
    let dir = std::env::temp_dir().join(format!("hearth-lifecycle-ca-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (browsers, _) = common::certificate(&dir, "chat.example.org");
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        browsers,
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(server.web_hashes().is_empty());
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relay_saves_what_changed_while_it_runs() {
    let dir = std::env::temp_dir().join(format!("hearth-lifecycle-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let server = hearth_server::start(config(&dir)).await.unwrap();
    let mut peer = common::Peer::new(server.addr).await;
    peer.publish().await;
    let mut prekeys = hearth_crypto::x3dh::PrekeyStore::new(hearth_proto::now_millis());
    let keys = prekeys.generate_one_time(1);
    let key = keys[0].key;
    peer.send(&hearth_proto::ClientMsg::UploadOneTime { keys })
        .await;
    peer.sync().await;
    // nobody waits to see it on disk: within a second
    let on_disk = || {
        let files = std::fs::read_dir(dir.join("store")).unwrap();
        let mut files = files.filter_map(|f| std::fs::read(f.unwrap().path()).ok());
        files.any(|f| f.windows(key.len()).any(|w| w == key))
    };
    let saved = async {
        while !on_disk() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let saved = tokio::time::timeout(Duration::from_secs(10), saved).await;
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
    saved.expect("only saved at the end");
}

/// The connections of a relay that crashed end as soon as another answers,
/// not once they have been silent for 30 s.
#[tokio::test]
async fn a_relay_that_crashed_ends_its_connections_when_it_is_back() {
    let dir = std::env::temp_dir().join(format!("hearth-lifecycle-crash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // nothing of the first relay runs once its only thread has left it, so
    // that it cannot say goodbye
    let (started, addr) = tokio::sync::oneshot::channel();
    let (crash, crashed) = tokio::sync::oneshot::channel::<()>();
    let first = config(&dir);
    let first = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let relay = runtime.block_on(async {
            let relay = hearth_server::start(first).await.unwrap();
            started.send(relay.addr).unwrap();
            crashed.await.unwrap();
            relay
        });
        runtime.shutdown_background();
        drop(relay);
    });
    let addr = addr.await.unwrap();
    let client = common::quic(addr).await.unwrap();
    crash.send(()).unwrap();
    first.join().unwrap();
    let again = loop {
        let config = hearth_server::Config {
            listen: addr,
            ..config(&dir)
        };
        match hearth_server::start(config).await {
            Ok(relay) => break relay,
            // the port takes a moment to be free
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    };
    let mut stream = client.open_uni().await.unwrap();
    stream.write_all(&[0; 100]).await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(10), client.closed());
    let ended = ended.await.expect("the connection still waits");
    assert_eq!(ended, quinn::ConnectionError::Reset);
    again.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_expired_goes_while_the_relay_runs() {
    use hearth_proto::{ClientMsg, ServerMsg};
    let mut config = hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    config.files.keep = Duration::from_millis(1);
    let server = hearth_server::start(config).await.unwrap();
    let mut peer = common::Peer::new(server.addr).await;
    let mut anon = common::Peer::anonymous(server.addr).await;
    let tokens = common::tokens(&mut peer, &mut anon, 1).await;
    let (req, size, index) = (1, 1, 0);
    anon.send(&ClientMsg::BlobCreate { req, size, tokens })
        .await;
    let blob = match anon.next().await {
        ServerMsg::BlobCreated { blob, .. } => blob,
        m => panic!("{m:?}"),
    };
    let data = vec![1];
    anon.send(&ClientMsg::BlobPut {
        req,
        blob,
        index,
        data,
    })
    .await;
    assert_eq!(anon.next().await, ServerMsg::BlobStored { req });
    // every 15 s
    let gone = async {
        while server.files().0 > 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let gone = tokio::time::timeout(Duration::from_secs(40), gone).await;
    server.shutdown().await;
    gone.expect("it is still there");
}
