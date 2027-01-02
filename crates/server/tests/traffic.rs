//! The metrics of what goes through a relay.

mod common;

use bytes::Bytes;
use common::Peer;
use common::metrics::Exported;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::media::{MAX_MEDIA_PACKET, MediaKind, STAMP_LEN};
use hearth_proto::{ClientMsg, Recipient, ServerMsg, WakeAddress, WakeKey};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_calls_and_connections_are_counted() {
    let metrics = Exported::new();
    let count = |name: &str| metrics.now(&format!("hearth.relay.{name}"));
    let fake = common::s3::Fake::start().await;
    let (endpoint, secret) = fake.access();
    let dir = std::env::temp_dir().join(format!("hearth-traffic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        data: Some(dir.clone()),
        bucket: hearth_server::config::Bucket {
            endpoint,
            name: "files".into(),
            region: "here".into(),
            key: "id".into(),
            secret: Some(secret),
        },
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
        to: [
            a.id.public,
            b.id.public,
            a.id.public,
            [1; 32],
            [2; 32],
            [3; 32],
        ]
        .map(Into::into)
        .to_vec(),
        payload: vec![0; 100],
    })
    .await;
    assert_eq!(
        anon.next().await,
        ServerMsg::Sent {
            req: 1,
            full: vec![]
        }
    );
    assert_eq!(count("message.bytes"), [(String::new(), 500)]);
    assert_eq!(
        count("messages"),
        [("delivery=online".into(), 2), ("delivery=queued".into(), 3)]
    );
    for p in [&mut a, &mut b] {
        let got = p.sync().await;
        assert!(matches!(got[..], [ServerMsg::Deliver { .. }]), "{got:?}");
    }

    // a file, there and back
    let tokens = common::tokens(&mut a, &mut anon, 1).await;
    let (size, data) = (100, vec![9; 100]);
    let create = ClientMsg::BlobCreate {
        req: 2,
        size,
        tokens,
    };
    anon.send(&create).await;
    let blob = match anon.next().await {
        ServerMsg::BlobCreated { blob, .. } => blob,
        m => panic!("{m:?}"),
    };
    let (req, index) = (3, 0);
    let put = ClientMsg::BlobPut {
        req,
        blob,
        index,
        data: data.clone(),
    };
    anon.send(&put).await;
    assert_eq!(anon.next().await, ServerMsg::BlobStored { req });
    anon.send(&ClientMsg::BlobGet { req, blob, index }).await;
    assert_eq!(anon.next().await, ServerMsg::BlobData { req, data });
    assert_eq!(
        count("blob.bytes"),
        [
            ("direction=download".into(), 100),
            ("direction=upload".into(), 100)
        ]
    );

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
    let packet = |len| vec![MediaKind::Voice as u8; len];
    for len in [MAX_MEDIA_PACKET + 1, MAX_MEDIA_PACKET, 50] {
        assert!(anon.session.send_datagram(Bytes::from(packet(len))));
    }
    for len in [MAX_MEDIA_PACKET, 50] {
        let got = tokio::time::timeout(Duration::from_secs(5), c.session.recv_datagram());
        let got = got.await.expect("not forwarded").unwrap();
        assert_eq!(got[STAMP_LEN..], packet(len));
    }
    assert_eq!(
        count("datagrams.dropped"),
        [("reason=oversize".into(), 1), ("reason=pacing".into(), 0)]
    );

    // the file went through the disk and the bucket
    let stored = count("storage.duration");
    let times = |operation: &str| {
        let of = format!("operation={operation} result=ok");
        stored.iter().find(|(a, _)| *a == of).map_or(0, |(_, n)| *n)
    };
    assert_eq!((times("bucket_write"), times("bucket_read")), (1, 1));
    assert!(times("sync") > 0 && times("file") > 0, "{stored:?}");

    // how long it took, by kind
    let requests = ["create_file", "get_tokens", "join_call", "send"];
    let requests = requests.map(|r| format!("request={r}")).into_iter();
    let expected: Vec<_> = requests.zip([1, 1, 2, 1]).collect();
    assert_eq!(count("request.duration"), expected);

    // one who is away is woken, or not: nobody can seal for this key
    let prekeys = PrekeyStore::new(hearth_proto::now_millis());
    let publish = ClientMsg::PublishBundle {
        key: Box::new(b.id.key().clone()),
        signed_prekey: Box::new(prekeys.signed_prekey(&b.id)),
        pass: common::PASS,
        wake: Some(Box::new(WakeAddress {
            url: "https://fcm.googleapis.com/fcm/send/x".into(),
            key: WakeKey([4; 65]),
            auth: [1; 16],
        })),
    };
    b.send(&publish).await;
    assert_eq!(b.sync().await, []);
    let who = b.id.public;
    b.session.close(0, b"");
    let mut woken = Vec::new();
    for req in 10..110 {
        let to = Recipient {
            pass: Some(common::PASS),
            wake: true,
            ..who.into()
        };
        let (to, payload) = (vec![to], vec![0]);
        anon.send(&ClientMsg::Send { req, to, payload }).await;
        anon.sync().await;
        woken = count("wakes");
        if !woken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        matches!(&woken[..], [(result, 1..)] if result == "result=failed"),
        "{woken:?}"
    );

    for p in [a, c, anon] {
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
    std::fs::remove_dir_all(&dir).unwrap();
}
