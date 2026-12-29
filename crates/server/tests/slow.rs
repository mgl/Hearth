//! What a slow storage of files holds back: files, and nothing else.

mod common;

use common::{Peer, known};
use hearth_proto::*;
use hearth_server::{Config, ServerHandle, config::Bucket};
use std::time::{Duration, Instant};

/// A relay whose files go to the bucket `fake`.
async fn relay(fake: &common::s3::Fake, name: &str) -> ServerHandle {
    let (endpoint, secret) = fake.access();
    let dir = format!("hearth-slow-{name}-{}", std::process::id());
    hearth_server::start(Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        data: Some(std::env::temp_dir().join(dir)),
        bucket: Bucket {
            endpoint,
            name: "files".into(),
            region: "here".into(),
            key: "id".into(),
            secret: Some(secret),
        },
        ..Default::default()
    })
    .await
    .unwrap()
}

fn put(blob: BlobId, index: u32) -> ClientMsg {
    ClientMsg::BlobPut {
        req: 100 + index,
        blob,
        index,
        data: vec![index as u8; BLOB_CHUNK],
    }
}

fn get(blob: BlobId, index: u32) -> ClientMsg {
    ClientMsg::BlobGet {
        req: 200 + index,
        blob,
        index,
    }
}

async fn create(peer: &mut Peer, anon: &mut Peer, chunks: u64) -> BlobId {
    let tokens = common::tokens(peer, anon, 1).await;
    let size = chunks * BLOB_CHUNK as u64;
    let create = ClientMsg::BlobCreate {
        req: 2,
        size,
        tokens,
    };
    anon.send(&create).await;
    match anon.next().await {
        ServerMsg::BlobCreated { blob, .. } => blob,
        m => panic!("{m:?}"),
    }
}

/// Send a message to `to`, enter a call and ping: all of it is answered
/// before any file is, and at once.
async fn others_pass(anon: &mut Peer, to: IdentityKey) {
    let start = Instant::now();
    anon.send(&ClientMsg::Send {
        req: 3,
        to: vec![known(to)],
        payload: b"hello".to_vec(),
    })
    .await;
    anon.send(&ClientMsg::JoinRoom {
        room: [1; 16],
        member: [2; 32],
        seat: [3; 16],
    })
    .await;
    let answers = anon.sync().await;
    let sent = |m: &ServerMsg| matches!(m, ServerMsg::Sent { req: 3, .. });
    let sent = answers.iter().any(sent);
    assert!(sent && answers.len() > 1, "{answers:?}");
    let file =
        |m: &ServerMsg| matches!(m, ServerMsg::BlobData { .. } | ServerMsg::BlobStored { .. });
    assert!(!answers.iter().any(file), "the bucket is not that fast");
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_bucket_holds_back_files_only() {
    let fake = common::s3::Fake::start().await;
    let server = relay(&fake, "bucket").await;
    let mut peer = Peer::new(server.addr).await;
    peer.publish().await;
    let to = peer.id.public;
    let mut anon = Peer::anonymous(server.addr).await;
    let blob = create(&mut peer, &mut anon, 2).await;
    *fake.delay.lock() = Duration::from_secs(2);
    // the last chunk waits for the bucket to have it all
    anon.send(&put(blob, 0)).await;
    assert_eq!(anon.next().await, ServerMsg::BlobStored { req: 100 });
    anon.send(&put(blob, 1)).await;
    others_pass(&mut anon, to).await;
    assert_eq!(anon.next().await, ServerMsg::BlobStored { req: 101 });
    // files keep their order
    for index in 0..2 {
        anon.send(&get(blob, index)).await;
    }
    others_pass(&mut anon, to).await;
    for index in 0..2 {
        let data = vec![index as u8; BLOB_CHUNK];
        let req = 200 + index;
        assert_eq!(anon.next().await, ServerMsg::BlobData { req, data });
    }
    server.shutdown().await;
}

/// One who leaves during the last chunk finds the file whole.
#[tokio::test(flavor = "multi_thread")]
async fn a_chunk_is_stored_though_its_sender_leaves() {
    let fake = common::s3::Fake::start().await;
    let server = relay(&fake, "leaves").await;
    let mut peer = Peer::new(server.addr).await;
    let mut anon = Peer::anonymous(server.addr).await;
    let blob = create(&mut peer, &mut anon, 1).await;
    *fake.delay.lock() = Duration::from_millis(500);
    anon.send(&put(blob, 0)).await;
    anon.sync().await;
    drop(anon);
    let mut again = Peer::anonymous(server.addr).await;
    let start = Instant::now();
    loop {
        again.send(&put(blob, 0)).await;
        match again.next().await {
            ServerMsg::BlobStored { .. } => break,
            // it is being written
            ServerMsg::Error { code, .. } => assert_eq!(code, ErrorCode::RateLimited),
            m => panic!("{m:?}"),
        }
        assert!(start.elapsed() < Duration::from_secs(8));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(fake.names().len(), 1);
    server.shutdown().await;
}
