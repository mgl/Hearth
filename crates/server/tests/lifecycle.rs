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
        assert!(!dir.join("state.bin").exists());
        server.shutdown().await;
        // shutting down saves the state
        assert!(dir.join("state.bin").exists());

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
    let mut prekeys = hearth_crypto::x3dh::PrekeyStore::new(hearth_proto::now_millis());
    let keys = prekeys.generate_one_time(1);
    peer.send(&hearth_proto::ClientMsg::UploadOneTime { keys })
        .await;
    peer.sync().await;
    // every 15 s
    let saved = async {
        while !dir.join("state.bin").exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let saved = tokio::time::timeout(Duration::from_secs(40), saved).await;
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
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let first = runtime.spawn(hearth_server::start(config(&dir)));
    let first = first.await.unwrap().unwrap();
    let addr = first.addr;
    let client = common::quic(addr).await.unwrap();
    runtime.shutdown_background();
    drop(first);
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
