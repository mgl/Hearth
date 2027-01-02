//! Anonymous connections: they send, fetch bundles, upload and download blobs
//! and call without an identity, and may do nothing that would act as one. A
//! signed-in connection may do none of those.

mod common;

use clos_crypto::devices::{Device, Root, open_record, record_slot};
use clos_crypto::identity::Identity;
use clos_crypto::x3dh::PrekeyStore;
use clos_proto::{
    ClientMsg, ErrorCode, MAX_RECIPIENTS, MAX_SIGNAL, PROTOCOL_VERSION, Recipient, Record,
    ServerMsg, TOKEN_BYTES,
};
use common::Peer;

async fn relay() -> clos_server::ServerHandle {
    clos_server::start(clos_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap()
}

/// Whether they are there or not when it is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_recipient_gets_their_own_tag_with_a_message() {
    let server = relay().await;
    let mut anon = Peer::anonymous(server.addr).await;
    let mut there = Peer::new(server.addr).await;
    let away = Identity::generate();
    let to = [(there.id.public, 1), (away.public, 2)].map(|(who, n)| Recipient {
        tag: [n; 16],
        ..who.into()
    });
    anon.send(&ClientMsg::Send {
        req: 1,
        to: to.to_vec(),
        payload: b"to both".to_vec(),
    })
    .await;
    let full = vec![];
    assert_eq!(anon.next().await, ServerMsg::Sent { req: 1, full });
    let mut back = Peer::with(server.addr, away).await;
    for (peer, n) in [(&mut there, 1), (&mut back, 2)] {
        let m = peer.next().await;
        let ServerMsg::Deliver { tag, payload, .. } = m else {
            panic!("{m:?}");
        };
        assert_eq!((tag, &payload[..]), ([n; 16], &b"to both"[..]));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_anonymous_connection_sends_fetches_and_transfers_files() {
    let server = relay().await;
    let mut a = Peer::new(server.addr).await;
    let mut anon = Peer::anonymous(server.addr).await;
    let key = common::wake_key(&a);
    assert!(key.is_some());
    assert_eq!(
        anon.welcome,
        ServerMsg::Welcome {
            one_time_remaining: 0,
            signed_prekey: None,
            pass: None,
            max_file: clos_server::config::Config::default().files.max_size,
            keep_messages: 30 * 86_400,
            keep_files: 2_592_000,
            name: String::new(),
            wake_key: key,
            wake: None,
            standing: None,
        }
    );

    // a message, delivered to its signed-in recipient
    anon.send(&ClientMsg::Send {
        req: 1,
        to: vec![a.id.public.into()],
        payload: b"from nobody".to_vec(),
    })
    .await;
    assert_eq!(
        anon.next().await,
        ServerMsg::Sent {
            req: 1,
            full: vec![]
        }
    );
    match a.next().await {
        ServerMsg::Deliver { payload, .. } => assert_eq!(payload, "from nobody"),
        m => panic!("{m:?}"),
    }

    // a's prekey bundle
    let prekeys = PrekeyStore::new(clos_proto::now_millis());
    a.send(&ClientMsg::PublishBundle {
        key: Box::new(a.id.key().clone()),
        signed_prekey: Box::new(prekeys.signed_prekey(&a.id)),
        pass: common::PASS,
        wake: None,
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
            assert_eq!(bundle.expect("no bundle").key, *a.id.key())
        }
        m => panic!("{m:?}"),
    }
    // its owner, who uploaded no one-time prekey, hears of the fetch
    assert_eq!(a.sync().await, vec![ServerMsg::OneTimeLow { remaining: 0 }]);

    // a blob, paid with a token granted to a
    let tokens = common::tokens(&mut a, &mut anon, 1).await;
    let create = ClientMsg::BlobCreate {
        req: 3,
        size: 100,
        tokens,
    };
    anon.send(&create).await;
    let blob = match anon.next().await {
        ServerMsg::BlobCreated { req: 3, blob } => blob,
        m => panic!("{m:?}"),
    };
    anon.send(&ClientMsg::BlobPut {
        req: 4,
        blob,
        index: 0,
        data: vec![9; 100],
    })
    .await;
    assert_eq!(anon.next().await, ServerMsg::BlobStored { req: 4 });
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
async fn a_signal_is_for_those_who_are_there() {
    let server = relay().await;
    let mut a = Peer::new(server.addr).await;
    let mut anon = Peer::anonymous(server.addr).await;
    let away = Identity::generate();
    let mut signal = async |to: Vec<_>, len: usize| {
        let payload = vec![7; len];
        anon.send(&ClientMsg::Signal { to, payload }).await;
        anon.sync().await
    };
    a.publish().await;
    let me = common::known(a.id.public);
    let away_id = common::known(away.public);
    assert_eq!(signal(vec![me, me, away_id], MAX_SIGNAL).await, []);
    let payload = vec![7; MAX_SIGNAL].into();
    assert_eq!(a.sync().await, [ServerMsg::Signal { payload }], "once");
    let too_large = ServerMsg::Error {
        req: 0,
        code: ErrorCode::TooLarge,
    };
    assert_eq!(
        signal(vec![me], MAX_SIGNAL + 1).await,
        std::slice::from_ref(&too_large)
    );
    assert_eq!(signal(vec![me; MAX_RECIPIENTS], 1).await, []);
    let payload = vec![7].into();
    assert_eq!(a.sync().await, [ServerMsg::Signal { payload }]);
    let many = vec![me; MAX_RECIPIENTS + 1];
    assert_eq!(signal(many, 1).await, [too_large]);
    assert_eq!(a.sync().await, []);
    // nor do strangers get anything to them
    let wrong = Recipient {
        pass: Some([1; 16]),
        ..me
    };
    assert_eq!(signal(vec![me.who.into()], 1).await, []);
    assert_eq!(signal(vec![wrong], 1).await, []);
    assert_eq!(a.sync().await, []);
    // nothing waits for who was not
    let mut away = Peer::with(server.addr, away).await;
    assert_eq!(away.sync().await, []);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signal_counts_for_each_recipient() {
    let server = relay().await;
    let mut anon = Peer::anonymous(server.addr).await;
    // 320 KiB each: the burst of 8 MiB lets 25 through, then 6 a second
    let signal = ClientMsg::Signal {
        to: vec![Recipient::from(Identity::generate().public); MAX_RECIPIENTS],
        payload: vec![7; MAX_SIGNAL],
    };
    for _ in 0..150 {
        anon.send(&signal).await;
    }
    let refused = anon.sync().await;
    let limited = ServerMsg::Error {
        req: 0,
        code: ErrorCode::RateLimited,
    };
    assert!(refused.iter().all(|m| *m == limited), "{refused:?}");
    assert!((1..=150 - 25).contains(&refused.len()), "{}", refused.len());
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_is_paid_once_and_in_full() {
    let server = clos_server::start(clos_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        files: clos_server::config::Files {
            storage: 2 * TOKEN_BYTES,
            daily_upload: 5 * TOKEN_BYTES,
            ..clos_server::Config::default().files
        },
        ..Default::default()
    })
    .await
    .unwrap();
    let mut a = Peer::new(server.addr).await;
    let mut anon = Peer::anonymous(server.addr).await;
    let mut tokens = common::tokens(&mut a, &mut anon, 9).await;
    assert_eq!(tokens.len(), 5, "its share of the day");
    let mut last = tokens.split_off(4);
    let two = tokens.split_off(2);
    let size = TOKEN_BYTES + 1;
    for (size, tokens, refusal) in [
        (size, &two[..1], Some(ErrorCode::BadRequest)),
        (1, &two[..], Some(ErrorCode::BadRequest)),
        (size, &two[..], None),
        (1, &two[..1], Some(ErrorCode::BadToken)),
        // no room for it: its tokens stay good
        (size, &tokens[..], Some(ErrorCode::QuotaExceeded)),
        (1, &tokens[..1], None),
    ] {
        let tokens = tokens.to_vec();
        let create = ClientMsg::BlobCreate {
            req: 1,
            size,
            tokens,
        };
        anon.send(&create).await;
        let code = match anon.next().await {
            ServerMsg::BlobCreated { req: 1, .. } => None,
            ServerMsg::Error { req: 1, code } => Some(code),
            m => panic!("{m:?}"),
        };
        assert_eq!(code, refusal, "{size} bytes");
    }
    last[0].mac[0] ^= 1;
    let forged = ClientMsg::BlobCreate {
        req: 2,
        size: 1,
        tokens: last,
    };
    anon.send(&forged).await;
    let code = ErrorCode::BadToken;
    assert_eq!(anon.next().await, ServerMsg::Error { req: 2, code });
    let blinded = vec![[0; 32]];
    a.send(&ClientMsg::GetTokens { req: 3, blinded }).await;
    let code = ErrorCode::QuotaExceeded;
    assert_eq!(a.next().await, ServerMsg::Error { req: 3, code });
    server.shutdown().await;
}

fn record(root: &Root, version: u64) -> Record {
    let device = Device::of(&Identity::generate());
    root.record(&root.sign(version, vec![device]).unwrap())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_list_is_kept_for_who_has_the_id() {
    let server = relay().await;
    let mut a = Peer::new(server.addr).await;
    assert_eq!(server.records(), 0);
    let mut anon = Peer::anonymous(server.addr).await;
    let root = Root::generate();
    let (first, second) = (record(&root, 1), record(&root, 2));
    let slot = record_slot(&root.public()).unwrap();
    let mut forged = second.clone();
    forged.version = 3;
    // signed by another, under the key that writes there
    let mut stolen = record(&Root::generate(), 9);
    stolen.writer = first.writer;

    let paid = common::tokens(&mut a, &mut anon, 1).await.pop();
    let bad = |code| ServerMsg::Error { req: 2, code };
    let stored = ServerMsg::RecordStored { req: 2 };
    for (record, token, answer) in [
        (&first, None, bad(ErrorCode::BadToken)),
        (&first, paid.clone(), stored.clone()),
        (&second, None, stored.clone()), // a slot is paid once
        (&first, None, bad(ErrorCode::BadRequest)),
        (&forged, None, bad(ErrorCode::BadRequest)),
        (&stolen, None, bad(ErrorCode::BadRequest)),
        (
            &record(&Root::generate(), 1),
            paid,
            bad(ErrorCode::BadToken),
        ),
    ] {
        let record = Box::new(record.clone());
        let req = 2;
        anon.send(&ClientMsg::PutRecord { req, record, token })
            .await;
        assert_eq!(anon.next().await, answer);
    }
    anon.send(&ClientMsg::GetRecord { req: 3, slot }).await;
    let ServerMsg::Record { req: 3, data } = anon.next().await else {
        panic!("no answer");
    };
    let (_, devices) = open_record(&root.public(), &data.unwrap()).unwrap();
    assert_eq!(devices.version(), 2);
    assert_eq!(server.records(), 1);
    let slot = [0; 32];
    anon.send(&ClientMsg::GetRecord { req: 4, slot }).await;
    let none = ServerMsg::Record { req: 4, data: None };
    assert_eq!(anon.next().await, none);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_anonymous_connection_cannot_act_as_an_identity() {
    let server = relay().await;
    let mut anon = Peer::anonymous(server.addr).await;
    let prekeys = PrekeyStore::new(clos_proto::now_millis());
    let refused = [
        ClientMsg::PublishBundle {
            key: Box::new(anon.id.key().clone()),
            signed_prekey: Box::new(prekeys.signed_prekey(&anon.id)),
            pass: common::PASS,
            wake: None,
        },
        ClientMsg::UploadOneTime { keys: vec![] },
        ClientMsg::Ack { ids: vec![1] },
        ClientMsg::GetTokens {
            req: 1,
            blinded: vec![[0; 32]],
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
    anon.send(&ClientMsg::FetchBundle {
        req: 3,
        identity: anon.id.public,
    })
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
    let (key, sig) = (anon.id.key().clone(), anon.id.sign(b""));
    anon.send(&ClientMsg::Hello {
        version: PROTOCOL_VERSION,
        key: Box::new(key),
        sig: Box::new(sig),
    })
    .await;
    assert!(anon.closed().await, "a second hello was accepted");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_in_connection_cannot_send_fetch_transfer_files_or_call() {
    let mut config = clos_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    // all of them on one connection
    config.connections.check_clients = false;
    let server = clos_server::start(config).await.unwrap();
    let mut a = Peer::new(server.addr).await;
    let b = Peer::new(server.addr).await.id.public;
    let refused = [
        ClientMsg::Send {
            req: 1,
            to: vec![b.into()],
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
        ClientMsg::GetTokenKey { req: 4 },
        ClientMsg::BlobCreate {
            req: 5,
            size: 100,
            tokens: vec![],
        },
        ClientMsg::BlobPut {
            req: 6,
            blob: [1; 16],
            index: 0,
            data: vec![0; 100],
        },
        ClientMsg::JoinRoom {
            room: [1; 16],
            member: [2; 32],
            seat: [3; 16],
        },
        ClientMsg::LeaveRoom,
        ClientMsg::GetRecord {
            req: 7,
            slot: [1; 32],
        },
        ClientMsg::PutRecord {
            req: 8,
            record: Box::new(record(&Root::generate(), 1)),
            token: None,
        },
        ClientMsg::DownlinkBudget { bps: 1000 },
        ClientMsg::WatchVideos(false),
        ClientMsg::VideoSizes(vec![([2; 32], 96)]),
        ClientMsg::Signal {
            to: vec![b.into()],
            payload: b"signed".to_vec(),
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
