//! Several relays that make one service.
//!
//! Clients connect to any of them. Every relay keeps a link to each of the
//! others ([`link`]), and what one of them alone would keep is spread: each
//! identity, device list, file and upload token has two *owners*, chosen by hashing among
//! the relays that can be reached ([`View::owners`]), so that every relay finds
//! them without asking.
//!
//! * The owners of an identity hold its queue and its prekey bundle. The relay
//!   a client signs in to tells them ([`Request::Attach`]), and they push what
//!   arrives to it. Both do: the client gets a message once, but losing one of
//!   them loses nothing. ([`front`] is the client's side, [`owner`] the other.)
//! * Device lists ([`Request::PutRecord`]) are asked of both, and the latest
//!   counts: one that comes back may still have an old one.
//! * One-time prekeys are with the first owner only: nobody can hand the same
//!   one out twice.
//! * A call's media goes straight from the relay of who talks to those of who
//!   listens (`rooms`).
//!
//! When a relay stops or comes back, owners change. Each relay then copies what
//! the new owners miss ([`repair`]). A message may reach a client again
//! that way, as after any lost acknowledgement: clients recognise it.

pub mod front;
pub mod link;
pub mod owner;
pub mod repair;
mod secret;

use crate::Shared;
use crate::config;
use crate::members::Member;
use crate::rooms::Elsewhere;
use crate::store::{Published, Queued, StoredBundle, StoredRecord};
use anyhow::{Context, Result};
use bytes::Bytes;
use clos_crypto::prims::sha256;
use clos_proto::{
    BlobId, ErrorCode, IdentityKey, MemberId, OneTimePrekey, PrekeyBundle, Recipient, RecordSlot,
    RoomId,
};
use link::Link;
use parking_lot::{Mutex, RwLock};
pub use secret::Secret;
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

/// Protocol name of the links, on the port clients use.
pub const ALPN: &[u8] = b"link/1";
/// Relays that hold each queue, bundle and file.
const COPIES: usize = 2;
/// How long a relay that starts waits for the others before it takes clients:
/// it would not find what they hold.
const START: Duration = Duration::from_secs(5);

/// A relay as we reach it: its number in `cluster.nodes`, and which link to
/// it, as one that comes back may have missed something. Ours is
/// [`Cluster::here`].
pub type Node = (usize, u64);

/// The relays that can be reached at some time, this one included.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    nodes: Vec<(Node, [u8; 32])>,
    /// How many there were before. The same relays again are another view:
    /// some messages may have gone where the one in between said.
    number: u64,
}

impl View {
    /// All relays, those to ask first for `key` first.
    ///
    /// Each relay has a rank for each key, whoever else is there (rendezvous
    /// hashing): one that comes or goes only changes the owners of its keys.
    pub fn ranking(&self, key: &[u8]) -> Vec<Node> {
        if let [(only, _)] = self.nodes[..] {
            return vec![only];
        }
        let ranks = self
            .nodes
            .iter()
            .map(|(n, name)| (sha256(&[name, key]), *n));
        let mut ranks: Vec<_> = ranks.collect();
        ranks.sort_unstable();
        ranks.into_iter().map(|(_, n)| n).collect()
    }

    /// The relays that hold what `key` names, the first one first.
    pub fn owners(&self, key: &[u8]) -> Vec<Node> {
        let mut nodes = self.ranking(key);
        nodes.truncate(COPIES);
        nodes
    }
}

/// Another relay of the cluster.
struct Peer {
    link: RwLock<Option<Arc<Link>>>,
    /// Its addresses when last looked up.
    ips: Mutex<Vec<IpAddr>>,
    /// It linked to us: it is up.
    heard: tokio::sync::Notify,
}

pub struct Cluster {
    nodes: Vec<String>,
    me: usize,
    secret: Option<Secret>,
    /// By number; ours is never linked.
    peers: Vec<Peer>,
    view: RwLock<Arc<View>>,
    /// The view changed.
    changed: tokio::sync::Notify,
    /// Held from looking at a room to telling the others, so that they hear
    /// of its changes in order.
    telling: Mutex<()>,
    started: tokio::time::Instant,
    copy_files_after: Duration,
}

impl Cluster {
    pub fn new(config: &config::Cluster) -> Result<Self> {
        let (nodes, secret) = if config.nodes.is_empty() {
            (vec![String::new()], None)
        } else {
            let path = config.secret.as_deref().context("cluster.secret")?;
            (config.nodes.clone(), Some(Secret::read(path)?))
        };
        let me = nodes.iter().position(|n| *n == config.node);
        let peers = nodes.iter().map(|_| Peer {
            link: RwLock::default(),
            ips: Mutex::default(),
            heard: Default::default(),
        });
        let cluster = Self {
            me: me.unwrap_or(0),
            secret,
            peers: peers.collect(),
            nodes,
            view: RwLock::default(),
            changed: Default::default(),
            telling: Mutex::default(),
            started: tokio::time::Instant::now(),
            copy_files_after: config.copy_files_after,
        };
        cluster.update_view();
        Ok(cluster)
    }

    pub fn secret(&self) -> Option<&Secret> {
        self.secret.as_ref()
    }

    /// Whether there are other relays.
    pub fn alone(&self) -> bool {
        self.nodes.len() == 1
    }

    /// Relays there should be, and those that can be reached.
    pub fn counts(&self) -> (usize, usize) {
        (self.nodes.len(), self.view().nodes.len())
    }

    pub fn here(&self) -> Node {
        (self.me, 0)
    }

    fn others(&self) -> impl Iterator<Item = usize> {
        let me = self.me;
        (0..self.nodes.len()).filter(move |&n| n != me)
    }

    pub fn view(&self) -> Arc<View> {
        self.view.read().clone()
    }

    fn update_view(&self) {
        // held while looking at the links: the last change wins
        let mut view = self.view.write();
        let nodes = self.nodes.iter().enumerate().filter_map(|(n, name)| {
            let link = match n == self.me {
                true => 0,
                false => self.peers[n].link.read().as_ref()?.id,
            };
            Some(((n, link), sha256(&[name.as_bytes()])))
        });
        *view = Arc::new(View {
            nodes: nodes.collect(),
            number: view.number + 1,
        });
        drop(view);
        self.changed.notify_one();
    }

    fn set_link(&self, node: usize, link: Option<Arc<Link>>) {
        *self.peers[node].link.write() = link;
        self.update_view();
    }

    /// The link to relay `node`, whichever it is now.
    fn link(&self, node: usize) -> Option<Arc<Link>> {
        self.peers[node].link.read().clone()
    }

    fn number(&self, node: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n == node)
    }

    /// Whether `ip` is that of another relay, whose link the limits on
    /// connections must not keep out.
    pub fn is_peer(&self, ip: IpAddr) -> bool {
        self.peers.iter().any(|p| p.ips.lock().contains(&ip))
    }

    /// Waits, just after the start, until the other relays are linked.
    pub async fn ready(&self) {
        let linked = async {
            loop {
                let (all, reached) = self.counts();
                if all == reached {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let _ = tokio::time::timeout_at(self.started + START, linked).await;
    }

    /// Tell every other relay.
    pub fn tell_all(&self, event: &Event) {
        for n in self.others() {
            self.tell(n, event.clone());
        }
    }

    pub fn tell(&self, node: usize, event: Event) {
        if let Some(l) = self.link(node) {
            l.push(event);
        }
    }

    /// Send a media datagram of a call to a relay with members in it.
    pub fn send_media(&self, node: usize, room: &RoomId, from: &MemberId, data: &[u8]) {
        if let Some(l) = self.link(node) {
            l.send_media(room, from, data);
        }
    }
}

/// Ask `node`, which may be this relay. `None`: it did not answer.
pub async fn ask(shared: &Arc<Shared>, node: Node, request: Request) -> Option<Reply> {
    if node == shared.cluster.here() {
        return Some(owner::serve(shared, None, request).await);
    }
    let link = shared.cluster.link(node.0).filter(|l| l.id == node.1)?;
    link.request(&request).await
}

/// Where a message ended up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Delivery {
    /// The queue has no room.
    Full,
    /// Nor has the part of it for strangers.
    FullForStrangers,
    Queued,
    /// Queued, and pushed to its recipient.
    Online,
}

/// Messages that found no room in a mailbox, until its owner is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Refused {
    pub strangers: u32,
    pub others: u32,
}

impl Refused {
    pub fn add(&mut self, more: Self) {
        self.strangers = self.strangers.saturating_add(more.strangers);
        self.others = self.others.saturating_add(more.others);
    }
}

/// What an owner holds for a client that signs in.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Mailbox {
    pub pending: Vec<Queued>,
    pub one_time: u32,
    pub bundle: Option<Published>,
}

/// What a relay has in a mailbox, for another to say what it lacks.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Holds {
    /// When the bundle was, if there is one.
    pub published: Option<u64>,
    /// Their ids.
    pub messages: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Lacks {
    pub bundle: bool,
    pub messages: Vec<u64>,
}

/// Asked by one relay of another, each on a stream of its own.
#[derive(Clone, Serialize, Deserialize)]
pub enum Request {
    /// Queue a payload for these identities, each with the message's id.
    Enqueue {
        ts: u64,
        payload: Bytes,
        to: Vec<(Recipient, u64)>,
    },
    /// Connection `conn` of the relay that asks is where `identity` is.
    Attach {
        identity: IdentityKey,
        conn: u64,
        /// When it signed in, ms.
        since: u64,
        /// It just did: it takes the place of any other.
        fresh: bool,
    },
    Publish {
        identity: IdentityKey,
        bundle: Box<StoredBundle>,
    },
    UploadOneTime {
        identity: IdentityKey,
        keys: Vec<OneTimePrekey>,
    },
    FetchBundle {
        identity: IdentityKey,
    },
    /// Upload tokens for `identity`, or `entries` to a private relay.
    Grant {
        identity: IdentityKey,
        blinded: Vec<[u8; 32]>,
        entries: bool,
    },
    /// Spend upload tokens, or `entries`, already checked.
    Spend {
        nonces: Vec<[u8; 32]>,
        entries: bool,
    },
    /// Keep what another owner of `identity` holds.
    Keep {
        identity: IdentityKey,
        bundle: Option<Box<StoredBundle>>,
        one_time: Vec<OneTimePrekey>,
        messages: Vec<Queued>,
    },
    /// What is not here of these mailboxes, whose identities start with the
    /// same byte.
    MailMissing {
        mailboxes: Vec<(IdentityKey, Holds)>,
    },
    /// Which of these device lists are not here, or older. Their slots start
    /// with the same byte.
    RecordsMissing {
        slots: Vec<(RecordSlot, u64)>,
    },
    /// Keep a device list. A slot that is empty must be paid, and the answer
    /// is [`ErrorCode::BadToken`] if it was not.
    PutRecord {
        slot: RecordSlot,
        record: StoredRecord,
        paid: bool,
    },
    GetRecord {
        slot: RecordSlot,
    },
    BlobCreate {
        blob: BlobId,
        size: u64,
        /// How long ago it was, ms.
        age: u64,
    },
    BlobCancel {
        blob: BlobId,
    },
    BlobPut {
        blob: BlobId,
        index: u32,
        /// Shared, not copied, by the requests to each owner.
        data: Bytes,
    },
    BlobGet {
        blob: BlobId,
        index: u32,
    },
    /// Which of these are not here.
    BlobsMissing {
        blobs: Vec<BlobId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Done,
    /// In the order of the recipients.
    Enqueued(Vec<Delivery>),
    /// `None`: the identity signed in elsewhere since.
    Attached(Option<Mailbox>),
    Bundle(Option<Box<PrekeyBundle>>),
    /// In the order of the mailboxes.
    MailMissing(Vec<Lacks>),
    RecordsMissing(Vec<(RecordSlot, u64)>),
    Record(Option<StoredRecord>),
    Granted {
        evaluated: Vec<[u8; 32]>,
        #[serde(with = "BigArray")]
        proof: [u8; 64],
    },
    /// Whether none was spent before.
    Spent(bool),
    Chunk(Vec<u8>),
    Missing(Vec<BlobId>),
    Refused(ErrorCode),
}

/// Told by one relay to another, in order and without an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// To an owner: connection `conn` is gone.
    Detach { identity: IdentityKey, conn: u64 },
    /// To an owner: the client has these messages.
    Ack {
        identity: IdentityKey,
        ids: Vec<u64>,
    },
    /// Our members of a room.
    Room {
        room: RoomId,
        members: Vec<Elsewhere>,
    },
    /// From an owner, for the client at connection `conn`.
    Deliver {
        identity: IdentityKey,
        conn: u64,
        message: Queued,
    },
    /// From an owner: `identity` signed in elsewhere.
    Replaced { identity: IdentityKey, conn: u64 },
    /// From an owner: few one-time prekeys are left.
    OneTimeLow {
        identity: IdentityKey,
        conn: u64,
        remaining: u32,
    },
    /// To an owner: these messages, of strangers or not, found no room.
    Full(Vec<(IdentityKey, bool)>),
    /// From an owner: so many did.
    Refused {
        identity: IdentityKey,
        conn: u64,
        count: Refused,
    },
    /// To an owner: something for those of `to` who are connected, not kept
    /// for the others.
    Signal { to: Vec<Recipient>, payload: Bytes },
    /// From an owner: the same, for the client at connection `conn`.
    Signaled {
        identity: IdentityKey,
        conn: u64,
        payload: Bytes,
    },
    /// Who may use the relays, if they are private.
    Members(Vec<(IdentityKey, Member)>),
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ServerHandle;
    use crate::store::Queued;
    use clos_crypto::prims::random;

    /// `count` relays in one process, linked.
    pub async fn relays(count: usize) -> Vec<ServerHandle> {
        loop {
            if let Ok(relays) = start(count).await {
                return relays;
            }
            // another process took one of the ports
        }
    }

    async fn start(count: usize) -> Result<Vec<ServerHandle>> {
        let path = std::env::temp_dir().join(format!("clos-{}", crate::hex(&random::<16>())));
        std::fs::write(&path, crate::hex(&random::<32>())).unwrap();
        // free for both protocols, and below those the system gives to the
        // connections of the other tests
        let mut addrs: Vec<std::net::SocketAddr> = Vec::new();
        while addrs.len() < count {
            let port = 10_000 + u16::from_be_bytes(random()) % 20_000;
            let addr = ([127, 0, 0, 1], port).into();
            let free = std::net::TcpListener::bind(addr).is_ok()
                && std::net::UdpSocket::bind(addr).is_ok();
            if free && !addrs.contains(&addr) {
                addrs.push(addr);
            }
        }
        let mut relays = Vec::new();
        for addr in &addrs {
            let mut c = crate::Config {
                listen: *addr,
                data: None,
                ..Default::default()
            };
            c.cluster.nodes = addrs.iter().map(ToString::to_string).collect();
            c.cluster.node = addr.to_string();
            c.wake.services = vec!["127.0.0.1".into()];
            c.cluster.secret = Some(path.clone());
            relays.push(crate::start(c).await?);
        }
        std::fs::remove_file(&path).unwrap();
        for r in &relays {
            until(|| r.relays() == (count, count)).await;
        }
        Ok(relays)
    }

    pub async fn until(done: impl Fn() -> bool) {
        let done = async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let soon = Duration::from_secs(10);
        tokio::time::timeout(soon, done).await.expect("in vain");
    }

    /// Someone whose owners are these relays, in this order.
    pub fn owned_by(relay: &ServerHandle, owners: [usize; 2]) -> [u8; 32] {
        let view = relay.shared.cluster.view();
        let numbers = |k: &[u8; 32]| view.owners(k).iter().map(|n| n.0).collect::<Vec<_>>();
        std::iter::repeat_with(random)
            .find(|k| numbers(k) == owners)
            .unwrap()
    }

    pub fn message(id: u64) -> Queued {
        Queued {
            id,
            ts: 0,
            tag: [0; 16],
            payload: vec![1].into(),
            stranger: false,
            wake: false,
        }
    }

    /// `view`, with links that are gone.
    pub fn unreachable(view: &View) -> View {
        let mut view = view.clone();
        for (node, _) in &mut view.nodes {
            node.1 = u64::MAX;
        }
        view
    }

    #[tokio::test(start_paused = true)]
    async fn clients_wait_for_the_links_but_not_for_long() {
        let alone = Cluster::new(&crate::Config::default().cluster).unwrap();
        let start = tokio::time::Instant::now();
        alone.ready().await;
        assert!(alone.alone() && start.elapsed().is_zero());

        let path = std::env::temp_dir().join(format!("clos-{}", crate::hex(&random::<16>())));
        std::fs::write(&path, crate::hex(&random::<32>())).unwrap();
        let config = config::Cluster {
            nodes: vec!["a:1".into(), "b:1".into()],
            node: "b:1".into(),
            secret: Some(path.clone()),
            copy_files_after: Duration::ZERO,
        };
        let c = Cluster::new(&config).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(!c.alone());
        let (before, _) = (c.view(), c.set_link(0, None));
        assert_eq!(c.view().number, before.number + 1);
        c.ready().await;
        let waited = start.elapsed();
        assert!(waited >= START && waited < START * 2, "{waited:?}");
    }

    fn view(nodes: &[usize]) -> View {
        let nodes = nodes.iter().map(|&n| ((n, 0), sha256(&[&[n as u8]])));
        View {
            nodes: nodes.collect(),
            number: 0,
        }
    }

    #[test]
    fn keys_are_spread_evenly_over_the_relays() {
        let v = view(&[0, 1, 2, 3]);
        let mut first = [0; 4];
        let mut second = [0; 4];
        for _ in 0..4000 {
            let owners = v.owners(&random::<32>());
            assert_eq!(owners.len(), 2);
            assert_ne!(owners[0], owners[1]);
            first[owners[0].0] += 1;
            second[owners[1].0] += 1;
        }
        for n in first.iter().chain(&second) {
            assert!((800..1200).contains(n), "{first:?} {second:?}");
        }
    }

    #[test]
    fn a_relay_that_goes_only_changes_the_owners_of_its_keys() {
        let (before, after) = (view(&[0, 1, 2, 3]), view(&[0, 1, 3]));
        for _ in 0..1000 {
            let key = random::<16>();
            let (old, new) = (before.owners(&key), after.owners(&key));
            let left: Vec<_> = old.iter().filter(|n| n.0 != 2).collect();
            assert!(left.iter().all(|n| new.contains(n)));
            if left.len() == 2 {
                assert_eq!(old, new);
            }
            assert_eq!(after.ranking(&key).len(), 3);
        }
        assert_eq!(view(&[1]).owners(&[1]), [(1, 0)]);
    }
}
