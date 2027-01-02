//! What the relay logs by itself as it runs. Its own test binary, as for
//! `log.rs`.

mod common;

use common::Peer;
use common::metrics::Exported;
use std::time::Duration;
use tracing_subscriber::layer::SubscriberExt;

#[derive(Clone, Default)]
struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn the_log_tells_of_limits_and_how_the_relay_does() {
    let metrics = Exported::new();
    let log = Capture::default();
    let writer = log.clone();
    let fmt = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(move || writer.clone());
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::registry()
            .with(fmt)
            .with(hearth_server::CountProblems),
    );
    let lines = |what: &str| -> Vec<String> {
        let out = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let lines = out.lines().filter(|l| l.contains(what));
        lines.map(String::from).collect()
    };
    let dir = std::env::temp_dir().join(format!("hearth-status-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["relay.example".into()]).unwrap();
    params.not_after = time::OffsetDateTime::now_utc() + Duration::from_hours(24);
    let certificate = params.self_signed(&key).unwrap();
    std::fs::write(dir.join("cert.pem"), certificate.pem()).unwrap();
    std::fs::write(dir.join("key.pem"), key.serialize_pem()).unwrap();
    let mut config = hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    config.connections.max = 2;
    config.browsers.certificate = Some(dir.join("cert.pem"));
    config.browsers.key = Some(dir.join("key.pem"));
    config.browsers.hosts = vec!["relay.example".into()];
    let server = hearth_server::start(config).await.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let peer = Peer::new(server.addr).await;
    let other = Peer::new(server.addr).await;

    // the relay's clock, an hour and more later
    tokio::time::pause();
    for _ in 0..241 {
        tokio::time::advance(Duration::from_secs(15)).await;
        tokio::task::yield_now().await;
    }
    tokio::time::resume();

    let limit = lines("nearly at the limit of");
    assert_eq!(limit.len(), 1, "{limit:?}");
    assert!(limit[0].contains("connections.max") && limit[0].contains("(2 of 2)"));
    assert_eq!(lines("browsers.certificate expires").len(), 1);
    let status = lines("status");
    assert_eq!(status.len(), 1, "{status:?}");
    assert!(status[0].contains("queued_messages=0"), "{status:?}");

    // others' problems are not the relay's
    tracing::error!(target: "another", "not counted");
    tracing::error!(target: "hearth_server", "counted");
    assert_eq!(
        metrics.now("hearth.relay.logged"),
        [("level=error".into(), 1), ("level=warn".into(), 2)]
    );
    for p in [peer, other] {
        p.session.close(0, b"");
    }
    server.shutdown().await;

    // the disk has no room for what the settings allow
    if cfg!(unix) {
        let mut config = hearth_server::Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            data: Some(dir.clone()),
            ..Default::default()
        };
        config.files.storage = u64::MAX;
        let server = hearth_server::start(config).await.unwrap();
        let start = std::time::Instant::now();
        while lines("but the disk has room for").is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        server.shutdown().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
