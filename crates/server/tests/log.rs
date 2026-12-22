//! What the relay logs for its operator. Its own test binary: tracing decides once per
//! log statement, for the whole process, whether anyone listens, so a test
//! running alongside could hide these lines.

/// Log output, kept for the test to read.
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

/// scripts/web-e2e.sh and the deployment docs read the hashes to pin from
/// this line.
#[tokio::test]
async fn the_hashes_to_pin_and_needed_restarts_are_logged() {
    let log = Capture::default();
    let writer = log.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let mut config = hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    let server = hearth_server::start(config.clone()).await.unwrap();
    let hashes: Vec<String> = server
        .web_hashes()
        .iter()
        .map(|h| hearth_server::hex(h))
        .collect();
    let out = || String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    config.connections.max = 5;
    server.reload(&config).unwrap();
    assert!(!out().contains("restarts"), "{}", out());
    config.data = Some("elsewhere".into());
    server.reload(&config).unwrap();
    assert!(out().contains("only change when the relay restarts"));
    let out = out();
    assert!(
        out.contains(&format!("browser certificate hashes: {}", hashes.join(","))),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            "certificate SHA-256 {}",
            hearth_server::cert_fingerprint(&server.cert_der)
        )),
        "{out}"
    );
    server.shutdown().await;
}
