//! The relay's life cycle: start, certificates handed to browsers, shutdown
//! with its state saved, and a restart on the same data.

use std::time::Duration;

fn config(dir: &std::path::Path) -> hearth_server::Config {
    hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        data_dir: Some(dir.to_path_buf()),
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
    std::fs::create_dir_all(&dir).unwrap();
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let cert = rcgen::CertificateParams::new(vec!["chat.example.org".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let web = hearth_server::WebPki {
        cert_pem: dir.join("cert.pem"),
        key_pem: dir.join("key.pem"),
        names: vec!["chat.example.org".into()],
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
    assert!(server.web_hashes().is_empty());
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}
