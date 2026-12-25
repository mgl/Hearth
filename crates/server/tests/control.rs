//! What the relay accepts on an authenticated control stream, and what it
//! turns away: prekey bundles, one-time prekeys, message fan-out and its
//! limits, acknowledgements, and the per-connection rate limit.

mod common;

use common::Peer;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::{
    ClientMsg, ErrorCode, MAX_ONE_TIME_PREKEYS, MAX_PAYLOAD, MAX_RECIPIENTS, ServerMsg,
};

async fn relay() -> hearth_server::ServerHandle {
    hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap()
}

fn error(code: ErrorCode) -> impl Fn(&ServerMsg) -> bool {
    move |m| matches!(m, ServerMsg::Error { code: c, .. } if *c == code)
}

async fn publish(p: &mut Peer, spoil_x: bool, spoil_spk: bool) {
    let prekeys = PrekeyStore::new(hearth_proto::now_millis());
    let mut signed_prekey = prekeys.signed_prekey(&p.id);
    let mut identity_x_sig = p.id.x_sig;
    if spoil_x {
        identity_x_sig[0] ^= 1;
    }
    if spoil_spk {
        signed_prekey.sig[0] ^= 1;
    }
    p.send(&ClientMsg::PublishBundle {
        identity_x: p.id.x.public,
        identity_x_sig,
        signed_prekey: Box::new(signed_prekey),
    })
    .await;
}

async fn upload(p: &mut Peer, n: usize) {
    let mut prekeys = PrekeyStore::new(hearth_proto::now_millis());
    p.send(&ClientMsg::UploadOneTime {
        keys: prekeys.generate_one_time(n),
    })
    .await;
}

async fn fetch(p: &mut Peer, of: [u8; 32]) -> bool {
    p.send(&ClientMsg::FetchBundle {
        req: 9,
        identity: of,
    })
    .await;
    match p.next().await {
        ServerMsg::Bundle { req: 9, bundle } => bundle.is_some(),
        m => panic!("{m:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bundles_need_both_signatures() {
    let server = relay().await;
    let mut a = Peer::new(server.addr).await;
    let mut b = Peer::anonymous(server.addr).await;
    for (spoil_x, spoil_spk) in [(true, false), (false, true)] {
        publish(&mut a, spoil_x, spoil_spk).await;
        let before = a.sync().await;
        assert!(
            before.iter().any(error(ErrorCode::BadRequest)),
            "{before:?}"
        );
        assert!(
            !fetch(&mut b, a.id.public).await,
            "a spoilt bundle was kept"
        );
    }
    publish(&mut a, false, false).await;
    assert_eq!(a.sync().await, vec![]);
    assert!(fetch(&mut b, a.id.public).await);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_time_prekeys_are_capped_and_their_owner_told_when_low() {
    let server = relay().await;
    let mut a = Peer::new(server.addr).await;
    let mut b = Peer::anonymous(server.addr).await;
    publish(&mut a, false, false).await;
    upload(&mut a, MAX_ONE_TIME_PREKEYS + 1).await;
    let before = a.sync().await;
    assert!(before.iter().any(error(ErrorCode::TooLarge)), "{before:?}");
    upload(&mut a, MAX_ONE_TIME_PREKEYS).await;
    assert_eq!(a.sync().await, vec![]);

    // a fresh identity with 21: 20 left after a fetch is not low, 19 is
    let mut c = Peer::new(server.addr).await;
    publish(&mut c, false, false).await;
    upload(&mut c, 21).await;
    assert_eq!(c.sync().await, vec![]);
    assert!(fetch(&mut b, c.id.public).await);
    assert_eq!(c.sync().await, vec![], "20 left is not low");
    assert!(fetch(&mut b, c.id.public).await);
    assert_eq!(
        c.sync().await,
        vec![ServerMsg::OneTimeLow { remaining: 19 }]
    );
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_are_checked_before_they_fan_out() {
    let server = relay().await;
    let mut a = Peer::anonymous(server.addr).await;
    let b = Peer::new(server.addr).await.id.public;
    let someone = |i: usize| {
        let mut k = [7u8; 32];
        k[..8].copy_from_slice(&(i as u64).to_be_bytes());
        k
    };
    let mut send = async |to: Vec<[u8; 32]>, len: usize| {
        a.send(&ClientMsg::Send {
            req: 5,
            to,
            payload: vec![1; len],
        })
        .await;
        match a.next().await {
            ServerMsg::Sent { req: 5 } => None,
            ServerMsg::Error { req: 5, code } => Some(code),
            m => panic!("{m:?}"),
        }
    };
    assert_eq!(send(vec![b], MAX_PAYLOAD).await, None);
    assert_eq!(
        send(vec![b], MAX_PAYLOAD + 1).await,
        Some(ErrorCode::TooLarge)
    );
    assert_eq!(send(vec![], 10).await, Some(ErrorCode::TooLarge));
    let many = |n| (0..n).map(someone).collect::<Vec<_>>();
    assert_eq!(send(many(MAX_RECIPIENTS), 10).await, None);
    assert_eq!(
        send(many(MAX_RECIPIENTS + 1), 10).await,
        Some(ErrorCode::TooLarge)
    );
    // the byte budget counts every copy: 64 KiB to 256 recipients is 16 MiB,
    // over the 8 MiB burst
    assert_eq!(
        send(many(MAX_RECIPIENTS), 64 * 1024).await,
        Some(ErrorCode::RateLimited)
    );
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acknowledged_messages_are_not_delivered_again() {
    let server = relay().await;
    let mut a = Peer::anonymous(server.addr).await;
    let mut b = Peer::new(server.addr).await;
    for (req, text) in [(1, b"first".to_vec()), (2, b"second".to_vec())] {
        a.send(&ClientMsg::Send {
            req,
            to: vec![b.id.public],
            payload: text,
        })
        .await;
        assert_eq!(a.next().await, ServerMsg::Sent { req });
    }
    assert_eq!(server.queued_for(&b.id.public).await, 2);
    assert_eq!(server.queued_for(&[1; 32]).await, 0);
    let mut ids = Vec::new();
    for _ in 0..2 {
        match b.next().await {
            ServerMsg::Deliver { id, .. } => ids.push(id),
            m => panic!("{m:?}"),
        }
    }
    // acknowledge the first only, then sign in again
    b.send(&ClientMsg::Ack { ids: vec![ids[0]] }).await;
    assert_eq!(b.sync().await, vec![]);
    let id = b.into_identity();
    let mut b = Peer::with(server.addr, id).await;
    let again = b.sync().await;
    let delivered: Vec<u64> = again
        .iter()
        .filter_map(|m| match m {
            ServerMsg::Deliver { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(delivered, vec![ids[1]], "{again:?}");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_burst_of_requests_is_rate_limited() {
    let server = relay().await;
    let mut a = Peer::new(server.addr).await;
    // 300 requests at once, then 60 a second: 400 pings cannot all pass
    for t in 0..400 {
        a.send(&ClientMsg::Ping { t }).await;
    }
    let (mut pongs, mut limited) = (0, 0);
    while pongs + limited < 400 {
        match a.next().await {
            ServerMsg::Pong { .. } => pongs += 1,
            m if error(ErrorCode::RateLimited)(&m) => limited += 1,
            m => panic!("{m:?}"),
        }
    }
    assert!(
        limited > 0 && pongs >= 300,
        "{pongs} pongs, {limited} limited"
    );
    server.shutdown().await;
}
