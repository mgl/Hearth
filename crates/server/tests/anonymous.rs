//! Anonymous connections: they send, fetch bundles and download blobs
//! without an identity, and may do nothing that would act as one. A
//! signed-in connection may do none of those three.

mod common;

use common::Peer;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::{ClientMsg, ErrorCode, PROTOCOL_VERSION, ServerMsg};

async fn relay() -> hearth_server::ServerHandle {
    hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_anonymous_connection_sends_fetches_and_downloads() {
    let server = relay().await;
    let mut a = Peer::new(server.addr).await;
    let mut anon = Peer::anonymous(server.addr).await;
    assert_eq!(
        anon.welcome,
        ServerMsg::Welcome {
            one_time_remaining: 0,
            has_bundle: false
        }
    );

    // a message, delivered to its signed-in recipient
    anon.send(&ClientMsg::Send {
        req: 1,
        to: vec![a.id.public],
        payload: b"from nobody".to_vec(),
    })
    .await;
    assert_eq!(anon.next().await, ServerMsg::Sent { req: 1 });
    match a.next().await {
        ServerMsg::Deliver { payload, .. } => assert_eq!(payload, b"from nobody"),
        m => panic!("{m:?}"),
    }

    // a's prekey bundle
    let prekeys = PrekeyStore::new(hearth_proto::now_millis());
    a.send(&ClientMsg::PublishBundle {
        identity_x: a.id.x.public,
        identity_x_sig: a.id.x_sig,
        signed_prekey: Box::new(prekeys.signed_prekey(&a.id)),
    })
    .await;
    assert_eq!(a.sync().await, vec![]);
    anon.send(&ClientMsg::FetchBundle {
        req: 2,
        identity: a.id.public,
    })
    .await;
    match anon.next().await {
        ServerMsg::Bundle { req: 2, bundle } => {
            assert_eq!(bundle.expect("no bundle").identity, a.id.public)
        }
        m => panic!("{m:?}"),
    }
    // its owner, who uploaded no one-time prekey, hears of the fetch
    assert_eq!(a.sync().await, vec![ServerMsg::OneTimeLow { remaining: 0 }]);

    // a blob a uploaded
    a.send(&ClientMsg::BlobCreate { req: 3, size: 100 }).await;
    let blob = match a.next().await {
        ServerMsg::BlobCreated { req: 3, blob } => blob,
        m => panic!("{m:?}"),
    };
    a.send(&ClientMsg::BlobPut {
        req: 4,
        blob,
        index: 0,
        data: vec![9; 100],
    })
    .await;
    assert_eq!(a.next().await, ServerMsg::BlobStored { req: 4 });
    anon.send(&ClientMsg::BlobGet {
        req: 5,
        blob,
        index: 0,
    })
    .await;
    assert_eq!(
        anon.next().await,
        ServerMsg::BlobData {
            req: 5,
            data: vec![9; 100]
        }
    );
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_anonymous_connection_cannot_act_as_an_identity() {
    let server = relay().await;
    let mut anon = Peer::anonymous(server.addr).await;
    let prekeys = PrekeyStore::new(hearth_proto::now_millis());
    let refused = [
        ClientMsg::PublishBundle {
            identity_x: anon.id.x.public,
            identity_x_sig: anon.id.x_sig,
            signed_prekey: Box::new(prekeys.signed_prekey(&anon.id)),
        },
        ClientMsg::UploadOneTime { keys: vec![] },
        ClientMsg::Ack { ids: vec![1] },
        ClientMsg::JoinRoom { room: [1; 16] },
        ClientMsg::LeaveRoom,
        ClientMsg::DownlinkBudget { bps: 1000 },
        ClientMsg::BlobCreate { req: 1, size: 100 },
        ClientMsg::BlobPut {
            req: 2,
            blob: [1; 16],
            index: 0,
            data: vec![0; 100],
        },
    ];
    for m in refused {
        anon.send(&m).await;
        assert_eq!(
            anon.sync().await,
            vec![ServerMsg::Error {
                req: 0,
                code: ErrorCode::BadRequest
            }],
            "{m:?}"
        );
    }
    // nothing was stored for the identity it could have claimed
    let identity = anon.id.public;
    anon.send(&ClientMsg::FetchBundle { req: 3, identity })
        .await;
    assert_eq!(
        anon.next().await,
        ServerMsg::Bundle {
            req: 3,
            bundle: None
        }
    );
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_anonymous_connection_cannot_sign_in_later() {
    let server = relay().await;
    let mut anon = Peer::anonymous(server.addr).await;
    let identity = anon.id.public;
    anon.send(&ClientMsg::Hello {
        version: PROTOCOL_VERSION,
        identity,
        sig: [0; 64],
    })
    .await;
    assert!(anon.closed().await, "a second hello was accepted");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_in_connection_cannot_send_fetch_or_download() {
    let server = relay().await;
    let mut a = Peer::new(server.addr).await;
    let b = Peer::new(server.addr).await.id.public;
    let refused = [
        ClientMsg::Send {
            req: 1,
            to: vec![b],
            payload: b"signed".to_vec(),
        },
        ClientMsg::FetchBundle {
            req: 2,
            identity: b,
        },
        ClientMsg::BlobGet {
            req: 3,
            blob: [1; 16],
            index: 0,
        },
    ];
    for m in refused {
        a.send(&m).await;
        assert_eq!(
            a.sync().await,
            vec![ServerMsg::Error {
                req: 0,
                code: ErrorCode::BadRequest
            }],
            "{m:?}"
        );
    }
    server.shutdown().await;
}
