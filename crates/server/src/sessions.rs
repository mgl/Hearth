//! The clients signed in at this relay, and what reaches them from the owners
//! of their identity (`cluster`).

use crate::cluster::{Node, Refused};
use crate::outbox::Outbox;
use crate::store::{MAX_QUEUE_MSGS, Queued};
use crate::wire::Wire;
use bytes::Bytes;
use hearth_proto::{Health, IdentityKey, ServerMsg, Standing};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

/// Messages remembered per client, to tell the copies of its two owners apart:
/// more than both queues hold.
const REMEMBERED: usize = 3 * MAX_QUEUE_MSGS;
/// A client that signs in and then takes none of what waited for it for this
/// long is cut off: the relay holds its messages in memory meanwhile.
const STALLED: Duration = Duration::from_secs(60);

impl From<Queued> for ServerMsg {
    fn from(
        Queued {
            id,
            ts,
            tag,
            payload,
            ..
        }: Queued,
    ) -> Self {
        Self::Deliver {
            id,
            ts,
            tag,
            payload,
        }
    }
}

/// What became of a message for a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivered {
    Sent,
    /// It has it already.
    Again,
    /// And it said so.
    Acknowledged,
}

#[derive(Default)]
struct Inbox {
    /// The client was welcomed: it takes nothing else first.
    greeted: bool,
    /// What it has to know then of its one-time prekeys.
    low: Option<u32>,
    /// And of the messages that found no room.
    refused: Refused,
    /// Messages that arrive while those of the queue are being sent, which
    /// go first. `None`: they are sent at once.
    held: Option<Vec<Queued>>,
    /// Messages sent, and whether they were acknowledged. Empty in a relay
    /// that is alone, whose store sends each one once.
    seen: HashMap<u64, bool>,
    order: VecDeque<u64>,
    /// The owners that know where the client is.
    attached: Vec<Node>,
}

pub struct Session {
    pub identity: IdentityKey,
    pub conn_id: u64,
    /// When it signed in, ms.
    pub since: u64,
    tx: Outbox,
    conn: Wire,
    /// Whether two owners send each message.
    twice: bool,
    /// At a private relay, as the client is told when it is welcomed.
    standing: Option<Standing>,
    inbox: Mutex<Inbox>,
}

impl Session {
    pub fn new(
        identity: IdentityKey,
        conn_id: u64,
        since: u64,
        tx: Outbox,
        conn: Wire,
        twice: bool,
        standing: Option<Standing>,
    ) -> Arc<Self> {
        let inbox = Inbox {
            held: Some(Vec::new()),
            ..Default::default()
        };
        Arc::new(Self {
            identity,
            conn_id,
            since,
            tx,
            conn,
            twice,
            standing,
            inbox: Mutex::new(inbox),
        })
    }

    /// Note that `id` is being sent, unless it was.
    fn see(&self, inbox: &mut Inbox, id: u64) -> Delivered {
        if !self.twice {
            return Delivered::Sent;
        }
        match inbox.seen.get(&id) {
            Some(true) => return Delivered::Acknowledged,
            Some(false) => return Delivered::Again,
            None => {}
        }
        inbox.seen.insert(id, false);
        inbox.order.push_back(id);
        if inbox.order.len() > REMEMBERED
            && let Some(old) = inbox.order.pop_front()
        {
            inbox.seen.remove(&old);
        }
        Delivered::Sent
    }

    /// Send a message, if the client has not got it. `None`: it does not
    /// read, and is cut off.
    pub fn deliver(&self, message: Queued) -> Option<Delivered> {
        let mut inbox = self.inbox.lock();
        let r = self.see(&mut inbox, message.id);
        if r == Delivered::Sent {
            match &mut inbox.held {
                Some(held) if held.len() < MAX_QUEUE_MSGS => held.push(message),
                None if self.tx.try_send(message.into()).is_ok() => {}
                // stuck reader: the message stays queued
                _ => {
                    self.conn.close(3, b"backpressure");
                    return None;
                }
            }
        }
        Some(r)
    }

    /// Once the client is welcomed: send what the queue held at sign-in, then
    /// what came meanwhile.
    pub async fn catch_up(&self, mut pending: Vec<Queued>) -> anyhow::Result<()> {
        {
            // what arrived meanwhile may be in the queue too
            let mut inbox = self.inbox.lock();
            inbox.greeted = true;
            if let Some(remaining) = inbox.low.take() {
                let _ = self.tx.try_send(ServerMsg::OneTimeLow { remaining });
            }
            self.tell_refused(&mut inbox);
            let held = inbox.held.replace(Vec::new()).unwrap_or_default();
            let early: HashSet<u64> = held.iter().map(|m| m.id).collect();
            let mut queued = HashSet::new();
            pending.retain(|m| {
                let new = self.see(&mut inbox, m.id) == Delivered::Sent;
                queued.insert(m.id) && (new || early.contains(&m.id))
            });
            let rest = held.into_iter().filter(|m| !queued.contains(&m.id));
            inbox.held = Some(rest.collect());
        }
        loop {
            for m in pending {
                tokio::time::timeout(STALLED, self.tx.send(m.into())).await??;
            }
            let mut inbox = self.inbox.lock();
            pending = inbox.held.take().unwrap_or_default();
            if pending.is_empty() {
                return Ok(());
            }
            inbox.held = Some(Vec::new());
        }
    }

    /// The client has these messages.
    pub fn acknowledged(&self, ids: &[u64]) {
        let mut inbox = self.inbox.lock();
        for id in ids {
            if let Some(acknowledged) = inbox.seen.get_mut(id) {
                *acknowledged = true;
            }
        }
    }

    pub fn attached(&self) -> Vec<Node> {
        self.inbox.lock().attached.clone()
    }

    /// These owners know where the client is.
    pub fn attach(&self, owners: Vec<Node>) {
        let mut inbox = self.inbox.lock();
        inbox.attached.retain(|n| !owners.contains(n));
        inbox.attached.extend(owners);
    }

    /// Those that `owned` rejects no longer do.
    pub fn detach(&self, owned: impl Fn(&Node) -> bool) {
        self.inbox.lock().attached.retain(owned);
    }

    /// The identity signed in elsewhere: say so, and close.
    pub fn replaced(&self) {
        let _ = self.tx.try_send(ServerMsg::Replaced);
        let conn = self.conn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            conn.close(2, b"replaced");
        });
    }

    pub fn standing(&self) -> Option<Standing> {
        self.standing
    }

    /// The client stands so at a private relay, where so many ask to join. It
    /// must come back to hear that this changed.
    pub fn stands(&self, standing: Option<Standing>, outside: bool, waiting: u32) {
        if outside || standing != self.standing {
            self.conn.close(4, b"standing");
        } else if standing == Some(Standing::Operator) && self.inbox.lock().greeted {
            let _ = self.tx.try_send(ServerMsg::Asking { waiting });
        }
    }

    pub fn one_time_low(&self, remaining: u32) {
        let mut inbox = self.inbox.lock();
        if inbox.greeted {
            let _ = self.tx.try_send(ServerMsg::OneTimeLow { remaining });
        } else {
            inbox.low = Some(remaining);
        }
    }

    /// So many more messages found no room.
    pub fn refused(&self, count: Refused) {
        let mut inbox = self.inbox.lock();
        inbox.refused.add(count);
        if inbox.greeted {
            self.tell_refused(&mut inbox);
        }
    }

    fn tell_refused(&self, inbox: &mut Inbox) {
        let count = std::mem::take(&mut inbox.refused);
        if count != Refused::default() {
            let Refused { strangers, others } = count;
            let _ = self.tx.try_send(ServerMsg::Refused { strangers, others });
        }
    }

    /// How the relay does: the last one counts, and it is told again at the
    /// next connection.
    pub fn tell_health(&self, health: &Health) {
        if self.inbox.lock().greeted {
            let _ = self.tx.try_send(ServerMsg::Health(health.clone()));
        }
    }

    /// Send what is not kept: lost if the client is not welcomed yet, or does
    /// not read.
    pub fn signal(&self, payload: Bytes) {
        if self.inbox.lock().greeted {
            let _ = self.tx.try_send(ServerMsg::Signal { payload });
        }
    }
}

#[derive(Default)]
pub struct Sessions(Mutex<HashMap<IdentityKey, Arc<Session>>>);

impl Sessions {
    /// Add `session`, in place of any other of the same identity.
    pub fn open(&self, session: &Arc<Session>) {
        let old = self.0.lock().insert(session.identity, session.clone());
        if let Some(old) = old {
            old.replaced();
        }
    }

    pub fn close(&self, session: &Session) {
        let mut all = self.0.lock();
        let current = all.get(&session.identity);
        if current.is_some_and(|s| s.conn_id == session.conn_id) {
            all.remove(&session.identity);
        }
    }

    pub fn all(&self) -> Vec<Arc<Session>> {
        self.0.lock().values().cloned().collect()
    }

    /// The session of `identity`, if it is still connection `conn`.
    fn get(&self, identity: &IdentityKey, conn: u64) -> Option<Arc<Session>> {
        let s = self.0.lock().get(identity).cloned();
        s.filter(|s| s.conn_id == conn)
    }

    /// `None` if it is gone, or was cut off.
    pub fn deliver(&self, who: &IdentityKey, conn: u64, m: Queued) -> Option<Delivered> {
        self.get(who, conn)?.deliver(m)
    }

    /// Tell everyone how the relay does.
    pub fn tell_health(&self, health: &Health) {
        let all: Vec<_> = self.0.lock().values().cloned().collect();
        all.iter().for_each(|s| s.tell_health(health));
    }

    pub fn replaced(&self, identity: &IdentityKey, conn: u64) {
        if let Some(s) = self.get(identity, conn) {
            s.replaced();
        }
    }

    pub fn one_time_low(&self, identity: &IdentityKey, conn: u64, remaining: u32) {
        if let Some(s) = self.get(identity, conn) {
            s.one_time_low(remaining);
        }
    }

    pub fn refused(&self, identity: &IdentityKey, conn: u64, count: Refused) {
        if let Some(s) = self.get(identity, conn) {
            s.refused(count);
        }
    }

    pub fn signal(&self, identity: &IdentityKey, conn: u64, payload: Bytes) {
        if let Some(s) = self.get(identity, conn) {
            s.signal(payload);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::limits::OUTBOX_BYTES;
    use crate::outbox::{self, Waiting};

    fn message(id: u64) -> Queued {
        Queued {
            id,
            ts: 0,
            tag: [0; 16],
            payload: vec![].into(),
            stranger: false,
            wake: false,
        }
    }

    pub fn session(room: usize, twice: bool) -> (Arc<Session>, Waiting) {
        let (tx, rx) = outbox::sized(room, OUTBOX_BYTES);
        let (end, _) = tokio::io::duplex(64);
        let (conn, ..) = hearth_proto::tcp::start(end, 64, Duration::from_secs(60));
        let who = hearth_crypto::prims::random();
        (
            Session::new(who, 1, 1, tx, Wire::Tcp(conn), twice, None),
            rx,
        )
    }

    impl Session {
        /// The same for `identity`.
        pub fn of(&self, identity: IdentityKey) -> Arc<Self> {
            let (tx, conn) = (self.tx.clone(), self.conn.clone());
            Self::new(identity, 1, 1, tx, conn, self.twice, None)
        }

        /// Another connection of the same identity, from before.
        pub fn earlier(&self, conn_id: u64, tx: Outbox) -> Arc<Self> {
            let conn = self.conn.clone();
            Self::new(self.identity, conn_id, 0, tx, conn, self.twice, None)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_takes_nothing_of_its_queue_is_given_up() {
        let (s, _rx) = session(1, false);
        let started = tokio::time::Instant::now();
        let caught = s.catch_up(vec![message(1), message(2)]);
        let caught = tokio::time::timeout(10 * STALLED, caught).await;
        assert!(caught.expect("it waits for ever").is_err());
        assert_eq!(started.elapsed(), STALLED);
    }

    fn got(rx: &mut Waiting) -> Vec<u64> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|m| match m {
                ServerMsg::Deliver { id, .. } => id,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[tokio::test]
    async fn the_queue_goes_before_what_arrives_meanwhile() {
        let (s, mut rx) = session(10, true);
        assert_eq!(s.deliver(message(3)), Some(Delivered::Sent));
        assert_eq!(s.deliver(message(4)), Some(Delivered::Sent));
        assert!(got(&mut rx).is_empty(), "held back");
        // the queues of both owners, one of which has 3 already
        let pending = [1, 2, 3, 1, 2, 3].map(message).to_vec();
        s.catch_up(pending).await.unwrap();
        assert_eq!(got(&mut rx), [1, 2, 3, 4]);
        assert_eq!(s.deliver(message(5)), Some(Delivered::Sent));
        assert_eq!(got(&mut rx), [5], "at once");
    }

    #[tokio::test]
    async fn nothing_comes_before_the_welcome() {
        let (s, mut rx) = session(10, false);
        let signal = |n| ServerMsg::Signal {
            payload: vec![n].into(),
        };
        s.signal(vec![1].into());
        s.one_time_low(5);
        s.one_time_low(4);
        assert!(rx.try_recv().is_err());
        s.catch_up(vec![]).await.unwrap();
        let low = ServerMsg::OneTimeLow { remaining: 4 };
        assert_eq!(rx.try_recv(), Ok(low), "the last count");
        assert!(rx.try_recv().is_err(), "the signal is lost");
        s.signal(vec![2].into());
        assert_eq!(rx.try_recv(), Ok(signal(2)));
    }

    #[tokio::test]
    async fn a_message_from_both_owners_is_sent_once() {
        let (s, mut rx) = session(10, true);
        s.catch_up(vec![]).await.unwrap();
        assert_eq!(s.deliver(message(1)), Some(Delivered::Sent));
        assert_eq!(s.deliver(message(1)), Some(Delivered::Again));
        s.acknowledged(&[1, 2]);
        assert_eq!(s.deliver(message(1)), Some(Delivered::Acknowledged));
        assert_eq!(got(&mut rx), [1]);
        for id in 2..=REMEMBERED as u64 {
            s.see(&mut s.inbox.lock(), id);
        }
        assert_eq!(s.deliver(message(1)), Some(Delivered::Acknowledged));
        s.see(&mut s.inbox.lock(), 0);
        assert_eq!(s.inbox.lock().seen.len(), REMEMBERED);
        assert_eq!(s.deliver(message(1)), Some(Delivered::Sent), "forgotten");
    }

    #[tokio::test]
    async fn what_found_no_room_adds_up_until_the_welcome() {
        let (s, mut rx) = session(10, true);
        let count = |strangers, others| Refused { strangers, others };
        s.refused(count(1, 0));
        s.refused(count(2, u32::MAX));
        s.refused(count(0, 1));
        assert!(rx.try_recv().is_err(), "nothing before the welcome");
        s.catch_up(vec![]).await.unwrap();
        s.refused(count(4, 5));
        for (strangers, others) in [(3, u32::MAX), (4, 5)] {
            let told = ServerMsg::Refused { strangers, others };
            assert_eq!(rx.try_recv(), Ok(told));
        }
        assert!(rx.try_recv().is_err(), "once");
    }

    #[tokio::test]
    async fn a_relay_alone_remembers_nothing() {
        let (s, mut rx) = session(10, false);
        s.deliver(message(2));
        s.catch_up(vec![message(1)]).await.unwrap();
        assert_eq!(got(&mut rx), [1, 2]);
        assert!(s.inbox.lock().seen.is_empty());
    }

    #[tokio::test]
    async fn a_client_that_does_not_read_is_cut_off() {
        let (s, mut rx) = session(1, true);
        s.catch_up(vec![]).await.unwrap();
        assert!(s.deliver(message(1)).is_some());
        assert_eq!(s.deliver(message(2)), None);
        assert_eq!(s.conn.read_datagram().await, None, "closed");
        assert_eq!(got(&mut rx), [1]);
    }

    #[tokio::test]
    async fn so_many_wait_while_the_queue_is_sent() {
        let (s, _rx) = session(1, true);
        for id in 0..MAX_QUEUE_MSGS as u64 {
            assert_eq!(s.deliver(message(id)), Some(Delivered::Sent));
        }
        assert_eq!(s.deliver(message(u64::MAX)), None);
        const { assert!(REMEMBERED > 2 * MAX_QUEUE_MSGS) };
    }

    #[tokio::test]
    async fn the_owners_that_know_the_client_are_listed_once() {
        let (s, _rx) = session(1, true);
        let [a, b, c]: [Node; 3] = [(0, 1), (1, 1), (2, 1)];
        s.attach(vec![a, b]);
        s.attach(vec![b, c]);
        assert_eq!(s.attached(), [a, b, c]);
        s.detach(|n| *n != b);
        assert_eq!(s.attached(), [a, c]);
    }

    #[tokio::test]
    async fn only_the_present_connection_is_reached() {
        let all = Sessions::default();
        let (old, mut old_rx) = session(10, false);
        all.open(&old);
        let who = old.identity;
        let (tx, mut rx) = outbox::sized(10, OUTBOX_BYTES);
        let new = Session::new(who, 2, 0, tx, old.conn.clone(), false, None);
        all.open(&new);
        assert_eq!(old_rx.try_recv(), Ok(ServerMsg::Replaced));
        assert_eq!(all.deliver(&who, 1, message(1)), None);
        all.close(&old);
        new.catch_up(vec![]).await.unwrap();
        all.one_time_low(&who, 1, 4);
        all.one_time_low(&who, 2, 5);
        let low = ServerMsg::OneTimeLow { remaining: 5 };
        assert_eq!(rx.try_recv(), Ok(low));
        for (conn, strangers) in [(1, 4), (2, 5)] {
            let count = Refused {
                strangers,
                others: 0,
            };
            all.refused(&who, conn, count);
        }
        let refused = ServerMsg::Refused {
            strangers: 5,
            others: 0,
        };
        assert_eq!(rx.try_recv(), Ok(refused));
        all.replaced(&who, 1);
        assert!(rx.try_recv().is_err());
        assert_eq!(all.all().len(), 1);
        all.close(&new);
        assert!(all.all().is_empty());
    }
}
