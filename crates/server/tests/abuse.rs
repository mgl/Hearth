//! What someone who means harm may try with a client of their own, against
//! the relay or the people on it.

mod common;

use clos_crypto::identity::Identity;
use clos_proto::MAX_ROOM_SIZE;
use clos_proto::{
    BLOB_CHUNK, ClientMsg, ErrorCode, OneTimePrekey, Recipient, ServerMsg, TOKEN_BATCH,
    TOKEN_BYTES, blob_tokens,
    media::{MAX_MEDIA_PACKET, MediaKind, STAMP_LEN},
};
use clos_server::{Config, ServerHandle};
use common::{PASS, Peer, known};
use std::time::Duration;

async fn relay(change: impl FnOnce(&mut Config)) -> ServerHandle {
    let mut config = Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    change(&mut config);
    clos_server::start(config).await.unwrap()
}

/// What the relay says to a message of `len` bytes.
async fn send(from: &mut Peer, to: Vec<Recipient>, len: usize) -> Result<(), ErrorCode> {
    let payload = vec![7; len];
    from.send(&ClientMsg::Send {
        req: 1,
        to,
        payload,
    })
    .await;
    match from.next().await {
        ServerMsg::Sent { req: 1, .. } => Ok(()),
        ServerMsg::Error { req: 1, code } => Err(code),
        m => panic!("{m:?}"),
    }
}

/// Someone with a bundle, who then left.
async fn left(server: &ServerHandle) -> Identity {
    let mut p = Peer::new(server.addr).await;
    p.publish().await;
    p.into_identity()
}

async fn away(server: &ServerHandle) -> clos_proto::IdentityKey {
    left(server).await.public
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strangers_do_not_fill_a_mailbox() {
    let server = relay(|_| ()).await;
    let bob = away(&server).await;
    let mut mallory = Peer::anonymous(server.addr).await;
    // 8 MiB for all strangers; the wrong pass is none
    let wrong = Recipient {
        pass: Some([1; 16]),
        ..bob.into()
    };
    let mut stored = 0;
    for i in 0..400 {
        let to = if i % 2 == 0 { bob.into() } else { wrong };
        // the connection is slowed down before that
        match send(&mut mallory, vec![to], 100_000).await {
            Ok(()) => stored += 1,
            Err(ErrorCode::RateLimited) => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(ErrorCode::QueueFull) => break,
            Err(e) => panic!("{e:?}"),
        }
    }
    assert_eq!(stored, 8 * 1024 * 1024 / 100_000);
    // those Bob knows still reach him
    let mut alice = Peer::anonymous(server.addr).await;
    assert_eq!(send(&mut alice, vec![known(bob)], 100_000).await, Ok(()));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_member_whose_queue_is_full_does_not_silence_the_group() {
    let server = relay(|_| ()).await;
    let left = left(&server).await;
    let bob = left.public;
    let mut mallory = Peer::anonymous(server.addr).await;
    // the most messages of strangers at once
    let mut refused = None;
    for _ in 0..1010 {
        if let Err(e) = send(&mut mallory, vec![bob.into()], 1).await {
            refused = Some(e);
            break;
        }
    }
    assert_eq!(refused, Some(ErrorCode::QueueFull));
    let mut alice = Peer::anonymous(server.addr).await;
    let carol = Peer::new(server.addr).await;
    let send = ClientMsg::Send {
        req: 2,
        to: vec![bob.into(), carol.id.public.into()],
        payload: vec![7; 10],
    };
    alice.send(&send).await;
    // she learns who has no room for it
    let full = vec![bob];
    assert_eq!(alice.next().await, ServerMsg::Sent { req: 2, full });
    assert_eq!(server.queued_for(&carol.id.public).await, 1);
    // and he how many there were, once he is back
    let mut bob = Peer::with(server.addr, left).await;
    let mut told = None;
    for _ in 0..30 {
        told = bob.sync().await.into_iter().find_map(|m| match m {
            ServerMsg::Refused { strangers, others } => Some((strangers, others)),
            _ => None,
        });
        if told.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(told, Some((2, 0)));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_network_does_not_fill_the_storage() {
    // it may fill 1 MiB of 8
    let server = relay(|c| c.messages.storage = 8 << 20).await;
    let mut mallory = Peer::anonymous(server.addr).await;
    let mut stored = 0;
    let mut refused = None;
    while refused.is_none() && stored < 100 {
        // people she makes up
        let to = [(); 2].map(|()| Recipient::from(clos_crypto::prims::random::<32>()));
        match send(&mut mallory, to.into(), 100_000).await {
            Ok(()) => stored += 1,
            Err(e) => refused = Some(e),
        }
    }
    assert_eq!((stored, refused), (5, Some(ErrorCode::NetworkLimit)));
    // nor with another connection
    let mut again = Peer::anonymous(server.addr).await;
    let to = Recipient::from([1; 32]);
    let refused = Err(ErrorCode::NetworkLimit);
    assert_eq!(send(&mut again, vec![to], 100_000).await, refused);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn identities_are_not_made_without_end() {
    let server = relay(|c| c.connections.new_per_ip = 2).await;
    let bob = Peer::new(server.addr).await;
    let quota = ServerMsg::Error {
        req: 0,
        code: ErrorCode::NetworkLimit,
    };
    let mut first = Peer::new(server.addr).await;
    first.publish().await;
    // again: it is the same one
    first.publish().await;
    let first = first.into_identity();
    Peer::new(server.addr).await.publish().await;
    let mut third = bob;
    let prekeys = clos_crypto::x3dh::PrekeyStore::new(clos_proto::now_millis());
    let publish = ClientMsg::PublishBundle {
        key: Box::new(third.id.key().clone()),
        signed_prekey: Box::new(prekeys.signed_prekey(&third.id)),
        pass: PASS,
        wake: None,
    };
    third.send(&publish).await;
    assert_eq!(third.sync().await, [quota]);
    // the relay keeps nothing for it
    let one = OneTimePrekey {
        id: 1,
        key: [1; 32],
    };
    let keys = vec![one];
    third.send(&ClientMsg::UploadOneTime { keys }).await;
    let bad = ServerMsg::Error {
        req: 0,
        code: ErrorCode::BadRequest,
    };
    assert_eq!(third.sync().await, [bad]);
    // who was there before comes back
    let mut first = Peer::with(server.addr, first).await;
    let there = matches!(
        first.welcome,
        ServerMsg::Welcome {
            pass: Some(PASS),
            signed_prekey: Some(_),
            ..
        }
    );
    assert!(there, "{:?}", first.welcome);
    first.publish().await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_uploads_its_share_whatever_its_identities() {
    let server = relay(|c| c.files.daily_upload_per_ip = 5 * TOKEN_BYTES).await;
    let mut anon = Peer::anonymous(server.addr).await;
    let mut a = Peer::new(server.addr).await;
    let mut b = Peer::new(server.addr).await;
    assert_eq!(common::tokens(&mut a, &mut anon, 3).await.len(), 3);
    assert_eq!(common::tokens(&mut b, &mut anon, 3).await.len(), 2);
    let blinded = clos_crypto::token::Request::new(1).unwrap().blinded;
    b.send(&ClientMsg::GetTokens { req: 1, blinded }).await;
    let quota = ServerMsg::Error {
        req: 1,
        code: ErrorCode::NetworkLimit,
    };
    assert_eq!(b.sync().await, std::slice::from_ref(&quota));
    let bad = ServerMsg::Error {
        req: 1,
        code: ErrorCode::BadRequest,
    };
    for (count, answer) in [(0, &bad), (TOKEN_BATCH, &quota), (TOKEN_BATCH + 1, &bad)] {
        let blinded = vec![[1; 32]; count];
        b.send(&ClientMsg::GetTokens { req: 1, blinded }).await;
        assert_eq!(b.sync().await, std::slice::from_ref(answer), "{count}");
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_do_not_go_for_one_that_is_not_paid() {
    let server = relay(|c| {
        c.files.storage = 2 * TOKEN_BYTES;
        c.files.keep_at_least = Duration::ZERO;
    })
    .await;
    let mut a = Peer::new(server.addr).await;
    let mut anon = Peer::anonymous(server.addr).await;
    let mut tokens = common::tokens(&mut a, &mut anon, 4).await;
    let size = 2 * TOKEN_BYTES;
    let mut create = async |tokens: Vec<_>| {
        let req = 1;
        anon.send(&ClientMsg::BlobCreate { req, size, tokens })
            .await;
        match anon.next().await {
            ServerMsg::BlobCreated { blob, .. } => Ok(blob),
            ServerMsg::Error { code, .. } => Err(code),
            m => panic!("{m:?}"),
        }
    };
    let blob = create(tokens.split_off(2)).await.unwrap();
    let mut other = Peer::anonymous(server.addr).await;
    for index in 0..(size / BLOB_CHUNK as u64) as u32 {
        let data = vec![1; BLOB_CHUNK];
        let put = ClientMsg::BlobPut {
            req: 2,
            blob,
            index,
            data,
        };
        other.send(&put).await;
        assert_eq!(other.next().await, ServerMsg::BlobStored { req: 2 });
    }
    // later than the file, whose age is in milliseconds
    tokio::time::sleep(Duration::from_millis(20)).await;
    let forged = clos_proto::Token {
        nonce: [1; 32],
        mac: [2; 32],
    };
    let unpaid = create(vec![forged; blob_tokens(size)]).await;
    assert_eq!(unpaid, Err(ErrorCode::BadToken));
    assert_eq!(create(vec![]).await, Err(ErrorCode::BadRequest));
    assert_eq!(server.files(), (1, size), "it is still there");
    // paid, it goes with the first chunk of the new one
    let new = create(tokens).await.unwrap();
    assert_eq!(server.files(), (1, size));
    let put = ClientMsg::BlobPut {
        req: 2,
        blob: new,
        index: 0,
        data: vec![1; BLOB_CHUNK],
    };
    other.send(&put).await;
    assert_eq!(other.next().await, ServerMsg::BlobStored { req: 2 });
    assert_eq!(server.files(), (0, 0));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_network_does_not_connect_without_end() {
    let server = relay(|c| c.connections.per_ip = 4).await;
    // each leaves at once: never more than one is open
    let mut admitted = 0;
    for _ in 0..40 {
        let mut stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        // the relay closes at once those it does not take
        let mut buf = [0u8; 1];
        let read = tokio::io::AsyncReadExt::read(&mut stream, &mut buf);
        if tokio::time::timeout(Duration::from_millis(50), read)
            .await
            .is_err()
        {
            admitted += 1;
        }
    }
    // 16 at once, then 4 in 10 s
    assert!((16..=20).contains(&admitted), "{admitted}");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_must_show_its_address_gets_in() {
    let server = relay(|c| c.connections.per_ip = 4).await;
    // from the third on, the relay asks for the proof
    let mut open = Vec::new();
    for _ in 0..4 {
        open.push(common::quic(server.addr).await.expect("refused"));
    }
    assert!(common::quic(server.addr).await.is_err(), "over the limit");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_time_prekeys_are_not_used_up_by_asking() {
    let server = relay(|_| ()).await;
    let mut bob = Peer::new(server.addr).await;
    bob.publish().await;
    let key = |id| OneTimePrekey { id, key: [1; 32] };
    let keys = (0..150).map(key).collect();
    bob.send(&ClientMsg::UploadOneTime { keys }).await;
    assert_eq!(bob.sync().await, []);
    let mut mallory = Peer::anonymous(server.addr).await;
    let mut given = 0;
    for _ in 0..150 {
        let identity = bob.id.public;
        mallory
            .send(&ClientMsg::FetchBundle { req: 1, identity })
            .await;
        match mallory.next().await {
            ServerMsg::Bundle { bundle, .. } => {
                given += usize::from(bundle.expect("always one").one_time.is_some());
            }
            m => panic!("{m:?}"),
        }
    }
    assert!((100..=101).contains(&given), "{given}");
    assert_eq!(bob.sync().await, [], "50 are left: no need for others");
    server.shutdown().await;
}

/// What no app asks for, each in its way.
fn nonsense(i: usize) -> ClientMsg {
    match i % 4 {
        0 => ClientMsg::Ack { ids: vec![] },
        1 => ClientMsg::Send {
            req: 1,
            to: vec![],
            payload: vec![],
        },
        2 => ClientMsg::GetTokens {
            req: 1,
            blinded: vec![],
        },
        _ => ClientMsg::Signal {
            to: vec![],
            payload: vec![0; 2000],
        },
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_keeps_asking_for_what_no_app_asks_for_is_cut_off() {
    for check in [true, false] {
        let server = relay(|c| c.connections.check_clients = check).await;
        let mut mallory = Peer::anonymous(server.addr).await;
        for i in 0..10 {
            mallory.send(&nonsense(i)).await;
            let answer = mallory.next().await;
            assert!(matches!(answer, ServerMsg::Error { .. }), "{answer:?}");
        }
        // she was answered so far
        assert_eq!(mallory.sync().await, []);
        mallory.send(&nonsense(0)).await;
        if check {
            assert!(mallory.closed().await);
        } else {
            assert_eq!(mallory.sync().await.len(), 1);
        }
        // others, at the same address, notice nothing
        let mut alice = Peer::anonymous(server.addr).await;
        for i in 0..12 {
            alice.send(&ClientMsg::WatchVideos(i % 2 == 0)).await;
        }
        assert_eq!(alice.sync().await, []);
        // nor does who says how large they show everyone of a full call; no
        // app names more
        let sizes = |n: usize| {
            let all = (0..n).map(|i| ([i as u8; 32], 96));
            ClientMsg::VideoSizes(all.collect())
        };
        let mut bob = Peer::anonymous(server.addr).await;
        let mut eve = Peer::anonymous(server.addr).await;
        for _ in 0..11 {
            bob.send(&sizes(MAX_ROOM_SIZE)).await;
            eve.send(&sizes(MAX_ROOM_SIZE + 1)).await;
        }
        assert_eq!(bob.sync().await, []);
        if check {
            assert!(eve.closed().await);
        } else {
            assert_eq!(eve.sync().await, []);
        }
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_drowns_a_call_with_what_they_call_voice() {
    let server = relay(|_| ()).await;
    let mut call = Vec::new();
    for i in 0..3 {
        let mut p = Peer::anonymous(server.addr).await;
        let (room, member, seat) = ([7; 16], [i; 32], [i; 16]);
        p.send(&ClientMsg::JoinRoom { room, member, seat }).await;
        p.sync().await;
        call.push(p);
    }
    let [mallory, alice, bob] = &call[..] else {
        unreachable!()
    };
    let flood = vec![MediaKind::Voice as u8; MAX_MEDIA_PACKET];
    // one a millisecond, also where a sleep lasts for fifteen of them (Windows)
    let (started, mut sent) = (std::time::Instant::now(), 0);
    while sent < 600 {
        while sent < started.elapsed().as_millis().min(600) {
            mallory.session.send_datagram(flood.clone().into());
            sent += 1;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    alice
        .session
        .send_datagram(vec![MediaKind::Voice as u8; 200].into());
    let mut flooded = 0;
    loop {
        let heard = tokio::time::timeout(Duration::from_secs(5), bob.session.recv_datagram());
        let heard = heard.await.expect("Alice is not heard").unwrap();
        if heard.len() == STAMP_LEN + 200 {
            break;
        }
        flooded += 1;
    }
    // 120 kB at once, then 40 kB a second
    let most = 120_000.0 + 40_000.0 * started.elapsed().as_secs_f64();
    let most = most / MAX_MEDIA_PACKET as f64;
    assert!(f64::from(flooded) <= most, "{flooded}, more than {most}");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_comes_and_goes_in_a_call_without_end() {
    let server = relay(|_| ()).await;
    let mut mallory = Peer::anonymous(server.addr).await;
    let started = std::time::Instant::now();
    for _ in 0..68 {
        let (room, member, seat) = ([7; 16], [1; 32], [1; 16]);
        let join = ClientMsg::JoinRoom { room, member, seat };
        mallory.send(&join).await;
    }
    mallory.sync().await;
    // sixty at once, then four a second
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(1800), "{took:?}");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pieces_of_files_larger_than_any_are_what_no_app_sends() {
    let server = relay(|_| ()).await;
    let mut mallory = Peer::anonymous(server.addr).await;
    let put = |len| ClientMsg::BlobPut {
        req: 1,
        blob: [1; 16],
        index: 0,
        data: vec![0; len],
    };
    // for a file that is gone, which happens to anyone
    for len in [BLOB_CHUNK, 1] {
        for _ in 0..12 {
            mallory.send(&put(len)).await;
            let answer = mallory.next().await;
            assert!(matches!(answer, ServerMsg::Error { .. }), "{answer:?}");
        }
    }
    for _ in 0..11 {
        mallory.send(&put(BLOB_CHUNK + 1)).await;
    }
    assert!(mallory.closed().await);
    server.shutdown().await;
}
