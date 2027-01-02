//! The metrics of a relay that turns every connection away.

mod common;

use common::metrics::Exported;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusals_and_gauges_are_exported() {
    let metrics = Exported::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        let server = hearth_server::start(hearth_server::Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            // every connection from this address is turned away
            connections: hearth_server::config::Connections {
                max: 77,
                per_ip: 0,
                new_per_ip: 0,
                check_clients: true,
                requests: 500,
                requests_per_ip: 10,
            },
            ..Default::default()
        })
        .await
        .unwrap();
        let mut tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        // the relay closes it without a word
        let mut buf = [0u8; 1];
        let n = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::io::AsyncReadExt::read(&mut tcp, &mut buf),
        )
        .await
        .expect("still open");
        assert!(matches!(n, Ok(0) | Err(_)), "{n:?}");
        assert!(common::quic(server.addr).await.is_err());

        let rejected = metrics.now("hearth.relay.connections.rejected");
        // a QUIC client may send its first packet again before the refusal
        // reaches it, and be refused again: at least once
        assert!(
            matches!(&rejected[..], [(quic, 1..), (tcp, 1)]
                if quic == "reason=ip_limit transport=quic"
                    && tcp == "reason=ip_limit transport=tcp"),
            "{rejected:?}"
        );
        for (gauge, value) in [
            ("rooms", 0),
            ("room_members", 0),
            ("connection_limit", 77),
            ("queued_messages", 0),
            ("blobs", 0),
            ("storage.failing", 0),
            ("cluster.relays", 1),
            ("cluster.reachable", 1),
            ("blob.stored_bytes", 0),
            (
                "blob.storage_limit_bytes",
                hearth_server::Config::default().files.storage as i64,
            ),
        ] {
            let now = metrics.now(&format!("hearth.relay.{gauge}"));
            assert_eq!(now, [(String::new(), value)], "{gauge}");
        }
        assert_eq!(metrics.now("hearth.relay.certificate.expires"), []);
        let uptime = metrics.now("process.uptime")[0].1;
        assert!((0..30).contains(&uptime), "{uptime}");
        #[cfg(target_os = "linux")]
        for (gauge, least) in [
            ("process.memory.usage", 1 << 20),
            ("process.open_file_descriptor.count", 3),
        ] {
            let now = metrics.now(gauge);
            assert!(now[0].1 > least, "{gauge}: {now:?}");
        }
        server.shutdown().await;
    })
    .await
    .expect("timed out");
}
