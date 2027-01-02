//! Several relays that make one service: clients on different relays reach
//! each other, and nothing is lost when a relay stops.

mod common;

use common::Peer;
use hearth_crypto::devices::{Device, Root, open_record, record_slot};
use hearth_crypto::identity::Identity;
use hearth_crypto::prims::random;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::*;
use hearth_server::{Config, ServerHandle};
use std::collections::BTreeSet;
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tokio::runtime::Runtime;

/// The relays of a cluster, each on threads of its own.
struct Cluster {
    configs: Vec<Config>,
    relays: Vec<Option<(Runtime, ServerHandle)>>,
    dir: PathBuf,
}

/// A port free for both protocols, and that stays so: drawn below those the
/// system gives to the connections of the other tests, and never twice, since
/// a relay may take its port long after this looked at it.
fn free_port() -> u16 {
    static GIVEN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());
    loop {
        let port = 10_000 + u16::from_be_bytes(random()) % 20_000;
        if !GIVEN.lock().unwrap().insert(port) {
            continue;
        }
        let addr = ("127.0.0.1", port);
        if TcpListener::bind(addr).is_ok() && UdpSocket::bind(addr).is_ok() {
            return port;
        }
    }
}

fn hex() -> String {
    hearth_server::hex(&random::<32>())
}

impl Cluster {
    async fn new(count: usize) -> Self {
        Self::with(count, |_| {}).await
    }

    async fn with(count: usize, set: impl Fn(&mut Config)) -> Self {
        let dir = std::env::temp_dir().join(format!("hearth-cluster-{}", hex()));
        std::fs::create_dir_all(&dir).unwrap();
        let secret = dir.join("secret");
        std::fs::write(&secret, hex()).unwrap();
        let nodes: Vec<String> = (0..count)
            .map(|_| format!("127.0.0.1:{}", free_port()))
            .collect();
        let configs = nodes.iter().enumerate().map(|(i, node)| {
            let mut c = Config {
                listen: node.parse().unwrap(),
                data: Some(dir.join(i.to_string())),
                ..Default::default()
            };
            c.connections.per_ip = 1000;
            c.cluster.nodes = nodes.clone();
            c.cluster.node = node.clone();
            c.cluster.secret = Some(secret.clone());
            set(&mut c);
            c
        });
        let mut cluster = Self {
            configs: configs.collect(),
            relays: (0..count).map(|_| None).collect(),
            dir,
        };
        for i in 0..count {
            cluster.start(i).await;
        }
        cluster.linked(count).await;
        cluster
    }

    async fn start(&mut self, i: usize) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        // after a crash, the port takes a moment to be free
        let start = std::time::Instant::now();
        let handle = loop {
            let relay = hearth_server::start(self.configs[i].clone());
            match runtime.spawn(relay).await.unwrap() {
                Ok(handle) => break handle,
                Err(e) if start.elapsed() > Duration::from_secs(20) => panic!("{e:#}"),
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        };
        self.relays[i] = Some((runtime, handle));
    }

    /// Stops at once, without a word to anyone or anything saved.
    fn crash(&mut self, i: usize) {
        let (runtime, handle) = self.relays[i].take().unwrap();
        runtime.shutdown_background();
        drop(handle);
    }

    async fn stop(&mut self, i: usize) {
        let (runtime, handle) = self.relays[i].take().unwrap();
        runtime.spawn(handle.shutdown()).await.unwrap();
        runtime.shutdown_background();
    }

    fn running(&self) -> impl Iterator<Item = &ServerHandle> {
        self.relays.iter().flatten().map(|(_, h)| h)
    }

    /// Waits until each running relay reaches `count` of them.
    async fn linked(&self, count: usize) {
        let all = self.relays.len();
        until("linked", || {
            self.running().all(|h| h.relays() == (all, count))
        })
        .await;
    }

    fn addr(&self, i: usize) -> SocketAddr {
        self.configs[i].listen
    }

    /// Messages held by the running relays, all together.
    fn queued(&self) -> usize {
        self.running().map(ServerHandle::queued_messages).sum()
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        for (runtime, handle) in self.relays.iter_mut().filter_map(Option::take) {
            runtime.shutdown_background();
            drop(handle);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..1500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("still not {what} after 30 s");
}

async fn send(from: &mut Peer, to: &[IdentityKey], text: &str) {
    let payload = text.as_bytes().to_vec();
    let m = ClientMsg::Send {
        req: 9,
        to: to.iter().map(|who| (*who).into()).collect(),
        payload,
    };
    from.send(&m).await;
    assert_eq!(
        from.next().await,
        ServerMsg::Sent {
            req: 9,
            full: vec![]
        }
    );
}

/// The next `count` messages for `to`, acknowledged.
async fn receive(to: &mut Peer, count: usize) -> Vec<String> {
    let mut got = Vec::new();
    while got.len() < count {
        if let ServerMsg::Deliver { id, payload, .. } = to.next().await {
            got.push(String::from_utf8(payload.into()).unwrap());
            to.send(&ClientMsg::Ack { ids: vec![id] }).await;
        }
    }
    got
}

async fn nothing_more(to: &mut Peer) {
    // a second copy would come from another relay
    tokio::time::sleep(Duration::from_millis(300)).await;
    let more = to.sync().await;
    let deliver = |m: &ServerMsg| matches!(m, ServerMsg::Deliver { .. });
    assert!(!more.iter().any(deliver), "{more:?}");
}

fn texts(n: std::ops::Range<usize>) -> Vec<String> {
    n.map(|i| format!("message {i}")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_of_different_relays_reach_each_other() {
    let c = Cluster::new(3).await;
    let certificates: Vec<_> = c.running().map(|h| h.cert_der.clone()).collect();
    assert!(certificates.iter().all(|d| *d == certificates[0]));
    let hashes: Vec<_> = c.running().map(ServerHandle::web_hashes).collect();
    assert!(hashes.iter().all(|h| *h == hashes[0]));

    let mut anon = Peer::anonymous(c.addr(2)).await;
    let mut people = Vec::new();
    for i in 0..6 {
        people.push(Peer::new(c.addr(i % 3)).await);
    }
    let everyone: Vec<_> = people.iter().map(|p| p.id.public).collect();
    for text in texts(0..5) {
        send(&mut anon, &everyone, &text).await;
    }
    for p in &mut people {
        assert_eq!(receive(p, 5).await, texts(0..5));
        nothing_more(p).await;
    }
    until("acknowledged everywhere", || c.queued() == 0).await;
    // someone offline: held by two relays, until they come to any
    let bob = Identity::generate();
    send(&mut anon, &[bob.public], "for later").await;
    assert_eq!(c.queued(), 2);
    let mut bob = Peer::with(c.addr(1), bob).await;
    assert_eq!(receive(&mut bob, 1).await, ["for later"]);
    nothing_more(&mut bob).await;
    until("acknowledged everywhere", || c.queued() == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signal_reaches_clients_of_every_relay_once() {
    let c = Cluster::new(3).await;
    let mut people = Vec::new();
    for i in 0..9 {
        people.push(Peer::new(c.addr(i % 3)).await);
    }
    for p in &mut people {
        p.publish().await;
    }
    let gone = Identity::generate().public;
    let to = people.iter().map(|p| p.id.public).chain([gone]);
    let to = to.map(common::known).collect();
    let mut anon = Peer::anonymous(c.addr(0)).await;
    let payload = b"online".to_vec();
    anon.send(&ClientMsg::Signal { to, payload }).await;
    for p in &mut people {
        let payload = b"online"[..].into();
        assert_eq!(p.next().await, ServerMsg::Signal { payload });
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for p in &mut people {
        assert_eq!(p.sync().await, []);
    }
    assert_eq!(c.queued(), 0, "nothing is kept");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_identity_is_at_one_relay_at_a_time() {
    let c = Cluster::new(3).await;
    for _ in 0..4 {
        let secret = Identity::generate().to_secret();
        let id = || Identity::from_secret(&secret).unwrap();
        let mut old = Peer::with(c.addr(0), id()).await;
        let mut new = Peer::with(c.addr(1), id()).await;
        assert_eq!(old.next().await, ServerMsg::Replaced);
        assert!(old.closed().await);
        let mut anon = Peer::anonymous(c.addr(2)).await;
        send(&mut anon, &[new.id.public], "here").await;
        assert_eq!(receive(&mut new, 1).await, ["here"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_time_prekey_is_handed_out_once_whoever_is_asked() {
    let mut c = Cluster::new(3).await;
    let mut alice = Peer::new(c.addr(0)).await;
    let mut store = PrekeyStore::new(0);
    let signed_prekey = Box::new(store.signed_prekey(&alice.id));
    let published = signed_prekey.key;
    let publish = ClientMsg::PublishBundle {
        key: Box::new(alice.id.key().clone()),
        signed_prekey,
        pass: common::PASS,
        wake: None,
    };
    alice.send(&publish).await;
    let keys = store.generate_one_time(30);
    alice.send(&ClientMsg::UploadOneTime { keys }).await;
    alice.sync().await;
    let identity = alice.id.public;
    let fetch = async |addr| {
        let mut anon = Peer::anonymous(addr).await;
        anon.send(&ClientMsg::FetchBundle { req: 1, identity })
            .await;
        match anon.next().await {
            ServerMsg::Bundle { bundle, .. } => bundle.expect("no bundle").one_time.map(|k| k.id),
            m => panic!("{m:?}"),
        }
    };
    let mut ids = std::collections::HashSet::new();
    for i in 0..12 {
        let id = fetch(c.addr(i % 3)).await;
        assert!(ids.insert(id.expect("one left")), "twice: {id:?}");
    }
    // 18 are left: she is told
    while alice.next().await != (ServerMsg::OneTimeLow { remaining: 18 }) {}
    // and also when she signs in, at another relay
    let wake_key = common::wake_key(&alice);
    assert!(wake_key.is_some(), "the same at each relay");
    let alice = Peer::with(c.addr(2), alice.into_identity()).await;
    let welcome = ServerMsg::Welcome {
        one_time_remaining: 18,
        signed_prekey: Some(published),
        pass: Some(common::PASS),
        max_file: Config::default().files.max_size,
        keep_messages: 30 * 86_400,
        keep_files: 2_592_000,
        name: String::new(),
        wake_key,
        wake: None,
        standing: None,
    };
    assert_eq!(alice.welcome, welcome);
    // whichever relay stops, the bundle is there; and none comes back
    c.crash(1);
    c.linked(2).await;
    for i in [0, 2, 0] {
        if let Some(id) = fetch(c.addr(i)).await {
            assert!(ids.insert(id), "twice: {id}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_loses_no_message() {
    let mut c = Cluster::new(3).await;
    let mut anon = Peer::anonymous(c.addr(0)).await;
    // several: whichever relays own each
    let offline: Vec<_> = (0..8).map(|_| Identity::generate()).collect();
    let mut online = Vec::new();
    for _ in 0..8 {
        online.push(Peer::new(c.addr(0)).await);
    }
    let everyone: Vec<_> = offline.iter().map(|i| i.public).collect();
    let everyone: Vec<_> = everyone
        .into_iter()
        .chain(online.iter().map(|p| p.id.public))
        .collect();
    for text in texts(0..10) {
        send(&mut anon, &everyone, &text).await;
    }
    c.crash(2);
    // before the others notice, and after
    for text in texts(10..20) {
        send(&mut anon, &everyone, &text).await;
    }
    c.linked(2).await;
    for text in texts(20..30) {
        send(&mut anon, &everyone, &text).await;
    }
    for p in &mut online {
        assert_eq!(receive(p, 30).await, texts(0..30));
        nothing_more(p).await;
    }
    // the two that are left hold everything, also what the third had
    until("copied", || c.queued() == 2 * 8 * 30).await;

    // it comes back with nothing, and is brought up to date
    std::fs::remove_dir_all(c.configs[2].data.as_ref().unwrap()).unwrap();
    c.start(2).await;
    c.linked(3).await;
    until("handed over", || c.queued() == 2 * 8 * 30).await;
    c.crash(0);
    c.linked(2).await;
    for id in offline {
        let mut p = Peer::with(c.addr(2), id).await;
        let mut got = receive(&mut p, 30).await;
        got.sort_by_key(|t| t[8..].parse::<u32>().unwrap());
        assert_eq!(got, texts(0..30));
        nothing_more(&mut p).await;
    }
    until("acknowledged everywhere", || c.queued() == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_restarts_does_not_bring_messages_back() {
    let mut c = Cluster::new(2).await;
    let mut anon = Peer::anonymous(c.addr(0)).await;
    let mut bob = Peer::new(c.addr(0)).await;
    send(&mut anon, &[bob.id.public], "one").await;
    let ServerMsg::Deliver { id, .. } = bob.next().await else {
        panic!("nothing");
    };
    c.stop(1).await;
    c.linked(1).await;
    // relay 1 has it on its disk and does not hear of this
    bob.send(&ClientMsg::Ack { ids: vec![id] }).await;
    c.start(1).await;
    c.linked(2).await;
    until("acknowledged everywhere", || c.queued() == 0).await;
    nothing_more(&mut bob).await;
    // and both serve him again
    let mut anon = Peer::anonymous(c.addr(1)).await;
    send(&mut anon, &[bob.id.public], "two").await;
    assert_eq!(receive(&mut bob, 1).await, ["two"]);
    until("acknowledged everywhere", || c.queued() == 0).await;
}

async fn join(addr: SocketAddr, room: RoomId, name: u8, seat: u8) -> Peer {
    let mut p = Peer::anonymous(addr).await;
    let m = ClientMsg::JoinRoom {
        room,
        member: [name; 32],
        seat: [seat; 16],
    };
    p.send(&m).await;
    p
}

/// Waits until the relay says that `names` are in the room.
async fn sees(p: &mut Peer, names: &[u8]) {
    loop {
        if let ServerMsg::RoomPeers { peers, .. } = p.next().await
            && peers.iter().map(|m| m[0]).collect::<Vec<_>>() == names
        {
            return;
        }
    }
}

async fn hears(p: &Peer) -> Vec<u8> {
    let d = tokio::time::timeout(Duration::from_secs(5), p.session.recv_datagram());
    let d = d.await.expect("nothing heard").unwrap();
    media::unstamp(&d).unwrap().1.to_vec()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_spans_relays() {
    let mut c = Cluster::new(3).await;
    let room = random();
    let mut a = join(c.addr(0), room, 1, 1).await;
    let mut b = join(c.addr(1), room, 2, 2).await;
    let mut d = join(c.addr(2), room, 3, 3).await;
    let mut e = join(c.addr(2), room, 4, 4).await;
    for p in [&mut a, &mut b, &mut d, &mut e] {
        sees(p, &[1, 2, 3, 4]).await;
    }
    // the largest packet there is
    let packet = vec![media::MediaKind::Voice as u8; media::MAX_MEDIA_PACKET];
    assert!(a.session.send_datagram(packet.clone().into()));
    for p in [&b, &d, &e] {
        assert_eq!(hears(p).await, packet);
    }
    assert!(e.session.send_datagram(vec![4; 50].into()));
    for p in [&a, &b, &d] {
        assert_eq!(hears(p).await, [4; 50], "once, and not one's own");
    }
    // what one can take caps those who talk to it, wherever they are. Those
    // who talk at once share it too, which alone caps them less than this
    b.send(&ClientMsg::DownlinkBudget { bps: 30_000 }).await;
    loop {
        if let ServerMsg::RateCap { light, .. } = a.next().await
            && light.is_some_and(|l| l.bps <= 30_000)
        {
            break;
        }
    }
    // of two versions, each gets the one it has room for
    let version = |v, len| vec![media::kind_byte(media::MediaKind::Voice, v); len];
    let full = version(media::Version::Full, 200);
    let light = version(media::Version::Light, 50);
    for p in [&light, &full] {
        assert!(a.session.send_datagram(p.clone().into()));
    }
    assert_eq!(hears(&b).await, light);
    for p in [&d, &e] {
        assert_eq!(hears(p).await, full);
    }
    // videos only go where there is room
    let video = vec![media::MediaKind::Video as u8; 900];
    assert!(a.session.send_datagram(video.clone().into()));
    for p in [&d, &e] {
        assert_eq!(hears(p).await, video);
    }
    d.send(&ClientMsg::DownlinkBudget {
        bps: rate::MAX_WIRE + 500_000,
    })
    .await;
    loop {
        if let ServerMsg::RateCap {
            light_video_bps, ..
        } = a.next().await
            && light_video_bps.is_some_and(|bps| bps <= 500_000)
        {
            break;
        }
    }
    // one of them moves to another relay
    let mut again = join(c.addr(0), room, 5, 3).await;
    for p in [&mut a, &mut b, &mut e, &mut again] {
        sees(p, &[1, 2, 4, 5]).await;
    }
    e.send(&ClientMsg::LeaveRoom).await;
    sees(&mut a, &[1, 2, 5]).await;
    // a relay goes with its members
    c.crash(1);
    sees(&mut a, &[1, 5]).await;
}

fn content(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}

async fn upload(anon: &mut Peer, tokens: Vec<Token>, data: &[u8]) -> Result<BlobId, ErrorCode> {
    let size = data.len() as u64;
    let create = ClientMsg::BlobCreate {
        req: 2,
        size,
        tokens,
    };
    anon.send(&create).await;
    let blob = match anon.next().await {
        ServerMsg::BlobCreated { blob, .. } => blob,
        ServerMsg::Error { code, .. } => return Err(code),
        m => panic!("{m:?}"),
    };
    for (i, c) in data.chunks(BLOB_CHUNK).enumerate() {
        let put = ClientMsg::BlobPut {
            req: 3,
            blob,
            index: i as u32,
            data: c.to_vec(),
        };
        anon.send(&put).await;
        assert_eq!(anon.next().await, ServerMsg::BlobStored { req: 3 });
    }
    Ok(blob)
}

async fn download(addr: SocketAddr, blob: BlobId, size: usize) -> Result<Vec<u8>, ErrorCode> {
    let mut anon = Peer::anonymous(addr).await;
    let mut data = Vec::new();
    for index in 0..blob_chunks(size as u64) {
        let get = ClientMsg::BlobGet {
            req: 4,
            blob,
            index,
        };
        anon.send(&get).await;
        match anon.next().await {
            ServerMsg::BlobData { data: d, .. } => data.extend(d),
            ServerMsg::Error { code, .. } => return Err(code),
            m => panic!("{m:?}"),
        }
    }
    Ok(data)
}

#[tokio::test(flavor = "multi_thread")]
async fn relays_with_a_bucket_keep_no_file() {
    let fake = common::s3::Fake::start().await;
    let day = now_millis() / (24 * 3600 * 1000);
    let old = |d: u64| format!("{}/{:032x}", day - d, d);
    for d in [29, 30, 32, 40, 50] {
        fake.objects.lock().insert(old(d), vec![1]);
    }
    let (endpoint, secret) = fake.access();
    let mut c = Cluster::with(2, |c| {
        c.bucket = hearth_server::config::Bucket {
            endpoint: endpoint.clone(),
            name: "files".into(),
            region: "here".into(),
            key: "id".into(),
            secret: Some(secret.clone()),
        };
    })
    .await;
    let mut a = Peer::new(c.addr(0)).await;
    let mut anon = Peer::anonymous(c.addr(0)).await;
    let data = content(3 * BLOB_CHUNK + 5);
    let tokens = common::tokens(&mut a, &mut anon, 1).await;
    let paid = upload(&mut anon, tokens.clone(), &data).await;
    let blob = paid.unwrap();
    let again = upload(&mut anon, tokens, &data).await;
    assert_eq!(again, Err(ErrorCode::BadToken));
    assert_eq!(c.relays[0].as_ref().unwrap().1.files(), (0, 0));
    let gone = download(c.addr(1), [0; 16], 1).await;
    assert_eq!(gone, Err(ErrorCode::NotFound));
    // the sender's relay is not needed any more
    c.crash(0);
    assert_eq!(download(c.addr(1), blob, data.len()).await, Ok(data));
    // each day is deleted by one of the two, at its start or an hour later
    let names = fake.objects.lock().keys().cloned().collect::<Vec<_>>();
    assert!(names.contains(&old(29)), "{names:?}");
    c.start(0).await;
    drop(c);
    fake.objects.lock().insert(old(60), vec![1]);
    let alone = hearth_server::start(Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        data: Some(std::env::temp_dir().join(format!("hearth-alone-{}", std::process::id()))),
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
    let left = async {
        while fake.objects.lock().len() > 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let left = tokio::time::timeout(Duration::from_secs(10), left).await;
    left.expect("old files stay");
    tokio::time::sleep(Duration::from_millis(300)).await;
    for d in [29, 30] {
        assert!(fake.objects.lock().contains_key(&old(d)), "{d}");
    }
    alone.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_and_tokens_are_good_at_every_relay() {
    let mut c = Cluster::with(3, |c| {
        c.cluster.copy_files_after = Duration::from_secs(1);
        c.files.daily_upload = 4 * TOKEN_BYTES;
    })
    .await;
    let mut alice = Peer::new(c.addr(0)).await;
    let mut anon = Peer::anonymous(c.addr(1)).await;
    let mine = common::tokens(&mut alice, &mut anon, 3).await;
    let data = content(3 * BLOB_CHUNK + 5);
    let mut blobs = Vec::new();
    for t in &mine {
        blobs.push(upload(&mut anon, vec![t.clone()], &data).await.unwrap());
    }
    // a spent one, at another relay
    let mut other = Peer::anonymous(c.addr(2)).await;
    let twice = upload(&mut other, vec![mine[0].clone()], &data).await;
    assert_eq!(twice, Err(ErrorCode::BadToken));
    // what is left of the day, at another relay
    let alice = alice.into_identity();
    let mut alice = Peer::with(c.addr(1), alice).await;
    assert_eq!(common::tokens(&mut alice, &mut anon, 3).await.len(), 1);

    for i in 0..3 {
        assert_eq!(
            download(c.addr(i), blobs[0], data.len()).await.unwrap(),
            data
        );
        let none = download(c.addr(i), random(), 1).await;
        assert_eq!(none, Err(ErrorCode::NotFound));
    }
    let stored = |c: &Cluster| c.running().map(|h| h.files().0).sum::<u64>();
    assert_eq!(stored(&c), 6, "two copies of each");
    let second = |c: &Cluster| c.relays[1].as_ref().unwrap().1.files().0;
    let had = second(&c);
    c.crash(1);
    c.linked(2).await;
    for b in &blobs {
        assert_eq!(download(c.addr(0), *b, data.len()).await.unwrap(), data);
    }
    until("copied", || stored(&c) == 6).await;
    // it comes back empty, and gets its files again; the others drop them
    std::fs::remove_dir_all(c.configs[1].data.as_ref().unwrap()).unwrap();
    c.start(1).await;
    c.linked(3).await;
    until("given back", || stored(&c) == 6 && second(&c) == had).await;
    c.crash(0);
    c.linked(2).await;
    for b in &blobs {
        assert_eq!(download(c.addr(1), *b, data.len()).await.unwrap(), data);
    }
}

async fn put_list(anon: &mut Peer, root: &Root, version: u64, token: Option<Token>) -> ServerMsg {
    let device = Device::of(&Identity::generate());
    let list = root.sign(version, vec![device]).unwrap();
    let record = Box::new(root.record(&list).unwrap());
    let req = 5;
    anon.send(&ClientMsg::PutRecord { req, record, token })
        .await;
    anon.next().await
}

/// The version of the device list of `root` that a relay gives.
async fn list_version(addr: SocketAddr, root: &Root) -> Option<u64> {
    let mut anon = Peer::anonymous(addr).await;
    let slot = record_slot(&root.public()).unwrap();
    anon.send(&ClientMsg::GetRecord { req: 6, slot }).await;
    let ServerMsg::Record { req: 6, data } = anon.next().await else {
        panic!("no answer");
    };
    let (_, list) = open_record(&root.public(), &data?).unwrap();
    Some(list.version())
}

#[tokio::test(flavor = "multi_thread")]
async fn device_lists_outlive_a_relay() {
    let mut c = Cluster::new(3).await;
    let mut alice = Peer::new(c.addr(0)).await;
    let mut anon = Peer::anonymous(c.addr(0)).await;
    // several: whichever relays own each
    let roots: Vec<_> = (0..6).map(|_| Root::generate()).collect();
    let mut tokens = common::tokens(&mut alice, &mut anon, roots.len()).await;
    let stored = ServerMsg::RecordStored { req: 5 };
    for root in &roots {
        let token = tokens.pop();
        assert_eq!(put_list(&mut anon, root, 1, token).await, stored);
    }
    let held = |c: &Cluster| c.running().map(ServerHandle::records).sum::<usize>();
    let twice = 2 * roots.len();
    assert_eq!(held(&c), twice, "two copies of each");

    // it has version 1 on its disk, and does not hear of the next one
    c.stop(2).await;
    c.linked(2).await;
    until("copied", || held(&c) == twice).await;
    for root in &roots {
        assert_eq!(put_list(&mut anon, root, 2, None).await, stored);
    }
    c.start(2).await;
    c.linked(3).await;
    for root in &roots {
        assert_eq!(list_version(c.addr(2), root).await, Some(2));
    }
    until("handed over", || held(&c) == twice).await;
    // long enough to bring what it had up to date
    tokio::time::sleep(Duration::from_secs(1)).await;
    c.crash(0);
    c.linked(2).await;
    for root in &roots {
        for i in [1, 2] {
            assert_eq!(list_version(c.addr(i), root).await, Some(2));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn relays_with_no_room_for_clients_still_link() {
    let c = Cluster::with(2, |c| c.connections.max = 0).await;
    // from the address of a relay, but no relay
    if let Ok(client) = common::quic(c.addr(0)).await {
        let closed = tokio::time::timeout(Duration::from_secs(2), client.closed()).await;
        assert!(matches!(
            closed,
            Ok(quinn::ConnectionError::ApplicationClosed(_))
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_with_another_secret_is_kept_out() {
    let mut c = Cluster::new(2).await;
    c.stop(1).await;
    c.linked(1).await;
    let secret = c.dir.join("another");
    std::fs::write(&secret, hex()).unwrap();
    c.configs[1].cluster.secret = Some(secret);
    c.start(1).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(c.running().all(|h| h.relays() == (2, 1)));
    // a client of the first one is served all the same
    let mut anon = Peer::anonymous(c.addr(0)).await;
    let mut bob = Peer::new(c.addr(0)).await;
    send(&mut anon, &[bob.id.public], "alone").await;
    assert_eq!(receive(&mut bob, 1).await, ["alone"]);
}
