//! The metrics of what goes through a relay.

mod common;

use bytes::Bytes;
use common::Peer;
use common::metrics::Exported;
use hearth_proto::media::{MAX_MEDIA_PACKET, STAMP_LEN};
use hearth_proto::{ClientMsg, ServerMsg};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_calls_and_connections_are_counted() {
    let metrics = Exported::new();
    let count = |name: &str| metrics.now(&format!("hearth.relay.{name}"));
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let mut a = Peer::new(server.addr).await;
    let mut b = Peer::new(server.addr).await;
    let mut anon = Peer::anonymous(server.addr).await;
    assert_eq!(count("connections"), [("transport=tcp".into(), 3)]);

    // to two connected recipients (one of them named twice) and three others
    anon.send(&ClientMsg::Send {
        req: 1,
        to: vec![
            a.id.public,
            b.id.public,
            a.id.public,
            [1; 32],
            [2; 32],
            [3; 32],
        ],
        payload: vec![0; 100],
    })
    .await;
    assert_eq!(anon.next().await, ServerMsg::Sent { req: 1 });
    assert_eq!(count("message.bytes"), [(String::new(), 500)]);
    assert_eq!(
        count("messages"),
        [("delivery=online".into(), 2), ("delivery=queued".into(), 3)]
    );
    for p in [&mut a, &mut b] {
        let got = p.sync().await;
        assert!(matches!(got[..], [ServerMsg::Deliver { .. }]), "{got:?}");
    }

    // a call: the largest packet goes through, one byte more does not
    let mut c = Peer::anonymous(server.addr).await;
    for (i, p) in [&mut anon, &mut c].into_iter().enumerate() {
        p.send(&ClientMsg::JoinRoom {
            room: [7; 16],
            member: [i as u8; 32],
            seat: [i as u8; 16],
        })
        .await;
        p.sync().await;
    }
    for len in [MAX_MEDIA_PACKET + 1, MAX_MEDIA_PACKET, 50] {
        assert!(
            anon.session
                .send_datagram(Bytes::from(vec![len as u8; len]))
        );
    }
    for len in [MAX_MEDIA_PACKET, 50] {
        let got = tokio::time::timeout(Duration::from_secs(5), c.session.recv_datagram());
        let got = got.await.expect("not forwarded").unwrap();
        assert_eq!(got[STAMP_LEN..], vec![len as u8; len]);
    }
    assert_eq!(
        count("datagrams.dropped"),
        [("reason=oversize".into(), 1), ("reason=pacing".into(), 0)]
    );

    for p in [a, b, c, anon] {
        p.session.close(0, b"");
    }
    let mut left = Vec::new();
    for _ in 0..100 {
        left = count("connections");
        if left == [("transport=tcp".into(), 0)] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(left, [("transport=tcp".into(), 0)]);
    server.shutdown().await;
}
