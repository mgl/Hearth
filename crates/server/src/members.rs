//! Who may use a private relay (`private` in the settings).
//!
//! Someone who is not a member signs in, hears that the relay is private, and
//! asks to join; an operator lets them in or not ([`crate::conn`] has the
//! door). A member vouches for their own other devices, which come and go with
//! them.
//!
//! An anonymous connection must be a member's too, without saying whose: it
//! shows an *entry*, a token ([`crate::tokens`]) that members get signed in.
//! A stranger gets little of the relay: a few of its connections
//! ([`Members::at_the_door`]), one request, and short frames. Nothing else that
//! they send is looked at.
//!
//! When someone is removed, all entries are void, and every anonymous
//! connection has a moment to show a new one.
//!
//! Every relay of a cluster knows all the members. Each tells the others what
//! changes, and of two versions of someone the later one counts.

use crate::cluster::{Event, Secret};
use crate::config::Connections;
use crate::networks::Network;
use crate::outbox::Outbox;
use crate::sessions::Session;
use crate::store::{SHARES, Share};
use crate::tokens::Tokens;
use crate::wire::Wire;
use crate::{Shared, alerts};
use clos_crypto::prims::sha256;
use clos_crypto::token::Grant;
use clos_proto::*;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::time::Duration;
use tokio::sync::watch;

/// The part of the connections, of a network and of all, that those who are
/// not let in may have: the others are there for the members.
const DOOR_PER_IP: usize = 2;
const DOOR: usize = 4;
/// The operator is not alerted again sooner that people ask to join.
const ALERT_AGAIN: u64 = 3600 * 1000;
/// How long someone who asked, or was refused, is remembered. They may ask
/// again then.
const REMEMBERED: u64 = 30 * 24 * 3600 * 1000;
/// How long a ticket lets a new device in, as long as the code it comes from.
const TICKET: u64 = 10 * 60 * 1000;
/// How long that device stays before its owner names it: it copies a profile
/// meanwhile.
const GUEST: u64 = 3600 * 1000;
/// How long after its time a guest is seen to be over, at most: twice what
/// `tasks::maintain` waits between two looks.
const EXPIRY_SEEN: u64 = 30_000;
/// Devices, tickets and guests that one member vouches for.
const MAX_VOUCHED: usize = 2 * MAX_OWN_DEVICES;
/// Anonymous connections that one identity opens in a day: one a minute.
const ENTRIES_A_DAY: u64 = 1440;
/// Members told to another relay at once.
const TOLD: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub standing: Standing,
    pub name: String,
    pub note: String,
    /// When they came first, ms.
    pub since: u64,
    /// Of two versions, the later one counts.
    pub changed: u64,
    /// When they were last removed.
    pub left: u64,
    /// The member who vouches for it: this is a device of theirs, and has
    /// their standing.
    pub of: Option<IdentityKey>,
    /// It is forgotten then: a guest, or a ticket.
    pub until: Option<u64>,
    /// Whoever shows what hashes to its key is a guest.
    pub ticket: bool,
}

impl Member {
    fn new(standing: Standing, now: u64) -> Self {
        Self {
            standing,
            name: String::new(),
            note: String::new(),
            since: now,
            changed: now,
            left: 0,
            of: None,
            until: None,
            ticket: false,
        }
    }

    fn there(&self, now: u64) -> bool {
        self.until.is_none_or(|t| now < t)
    }

    fn set(&mut self, standing: Standing, now: u64) {
        self.standing = standing;
        self.changed = now.max(self.changed + 1);
    }
}

/// All of them, by identity. Nothing here waits for anything.
#[derive(Default)]
struct List(BTreeMap<IdentityKey, Member>);

impl List {
    /// The member that `id` is, or is a device of.
    fn person(&self, id: &IdentityKey, now: u64) -> Option<(IdentityKey, &Member)> {
        let m = self.0.get(id).filter(|m| m.there(now) && !m.ticket)?;
        match m.of {
            None => Some((*id, m)),
            Some(of) if m.standing.is_in() => {
                let person = self.0.get(&of).filter(|m| m.of.is_none())?;
                Some((of, person))
            }
            Some(_) => None,
        }
    }

    fn standing(&self, id: &IdentityKey, now: u64) -> Option<Standing> {
        self.person(id, now).map(|(_, m)| m.standing)
    }

    fn waiting(&self) -> usize {
        let waits = |m: &&Member| m.standing == Standing::Waiting;
        self.0.values().filter(waits).count()
    }

    /// `id` asks to join, if they are not among the `most` who may wait.
    /// Whether that is new: nobody asks twice, so that a stranger has the
    /// relay write, and tell the others, once.
    fn ask(&mut self, id: IdentityKey, name: &str, note: &str, most: usize, now: u64) -> bool {
        // once refused, or removed, they wait to be forgotten
        let known = self.0.get(&id).is_some_and(|m| m.there(now));
        if known || self.waiting() >= most {
            return false;
        }
        let (name, note) = (name.into(), note.into());
        let m = Member {
            name,
            note,
            ..Member::new(Standing::Waiting, now)
        };
        self.0.insert(id, m);
        true
    }

    /// Refuse all those who wait. Who they are.
    fn refuse_all(&mut self, now: u64) -> Vec<IdentityKey> {
        let waits = |(_, m): &(&IdentityKey, &mut Member)| m.standing == Standing::Waiting;
        let refuse = |(id, m): (&IdentityKey, &mut Member)| {
            m.set(Standing::Refused, now);
            *id
        };
        self.0.iter_mut().filter(waits).map(refuse).collect()
    }

    /// `by`, or whoever runs the relay, decides about `who`.
    fn decide(
        &mut self,
        by: Option<&IdentityKey>,
        who: &IdentityKey,
        what: Decision,
        now: u64,
    ) -> Result<(), ErrorCode> {
        if let Some(by) = by {
            match self.person(by, now) {
                // nobody is left without an operator by mistake
                Some((me, _)) if me == *who => return Err(ErrorCode::BadRequest),
                Some((_, m)) if m.standing == Standing::Operator => {}
                _ => return Err(ErrorCode::NotOperator),
            }
        }
        let m = self.0.get_mut(who).filter(|m| m.of.is_none());
        let m = m.ok_or(ErrorCode::NotFound)?;
        let was_in = m.standing.is_in();
        m.set(
            match what {
                Decision::Accept => Standing::Member,
                Decision::Operator => Standing::Operator,
                Decision::Refuse => Standing::Refused,
            },
            now,
        );
        if was_in && !m.standing.is_in() {
            m.left = m.changed;
        }
        Ok(())
    }

    /// `of` has these devices, and no other, and a ticket for one to come.
    /// Those who changed.
    fn vouch(
        &mut self,
        of: &IdentityKey,
        devices: &[IdentityKey],
        ticket: Option<[u8; 32]>,
        now: u64,
    ) -> Result<Vec<IdentityKey>, ErrorCode> {
        let person = self.0.get(of).filter(|m| m.of.is_none());
        if !person.is_some_and(|m| m.standing.is_in()) || devices.len() > MAX_OWN_DEVICES {
            return Err(ErrorCode::BadRequest);
        }
        let mut changed = Vec::new();
        for (id, m) in &mut self.0 {
            let gone = match m.ticket {
                true => ticket != Some(*id),
                false => m.until.is_none() && !devices.contains(id),
            };
            if m.of == Some(*of) && m.standing.is_in() && gone {
                m.set(Standing::Refused, now);
                // a device had entries, a ticket had none
                if !m.ticket {
                    m.left = m.changed;
                }
                changed.push(*id);
            }
        }
        let new = devices.iter().map(|d| (*d, None));
        let new = new.chain(ticket.map(|t| (t, Some(now + TICKET))));
        for (id, until) in new {
            // neither another member, nor another's
            let old = self.0.get(&id);
            let theirs = old.is_none_or(|m| m.of == Some(*of) || m.standing == Standing::Waiting);
            let same =
                old.is_some_and(|m| m.standing.is_in() && m.until.is_some() == until.is_some());
            if id == *of || !theirs || same {
                continue;
            }
            let (after, left) = old.map_or((0, 0), |m| (m.changed + 1, m.left));
            let m = Member {
                of: Some(*of),
                until,
                ticket: until.is_some(),
                changed: now.max(after),
                // the entries from before it left stay void
                left,
                ..Member::new(Standing::Member, now)
            };
            self.0.insert(id, m);
            changed.push(id);
        }
        Ok(changed)
    }

    /// `id` has the ticket whose hash is `ticket`. Whether it is good.
    fn guest(&mut self, id: IdentityKey, ticket: &[u8; 32], now: u64) -> bool {
        let good = |m: &&Member| m.ticket && m.there(now) && m.standing.is_in();
        let Some(of) = self.0.get(ticket).filter(good).and_then(|m| m.of) else {
            return false;
        };
        let vouched = self
            .0
            .values()
            .filter(|m| m.of == Some(of) && m.standing.is_in());
        if vouched.count() >= MAX_VOUCHED {
            return false;
        }
        let old = self.0.get(&id);
        if old.is_some_and(|m| m.standing != Standing::Waiting && m.of != Some(of)) {
            return false;
        }
        let (after, left) = old.map_or((0, 0), |m| (m.changed + 1, m.left));
        let m = Member {
            of: Some(of),
            until: Some(now + GUEST),
            changed: now.max(after),
            left,
            ..Member::new(Standing::Member, now)
        };
        self.0.insert(id, m);
        true
    }

    /// The guests whose time is over leave, as a device that its owner takes
    /// off: as of the end of their time, which every relay of a cluster
    /// knows. Who they are.
    fn expire(&mut self, now: u64) -> Vec<IdentityKey> {
        let over = |m: &Member| !m.ticket && m.of.is_some() && m.standing.is_in() && !m.there(now);
        let mut gone = Vec::new();
        for (id, m) in self.0.iter_mut().filter(|(_, m)| over(m)) {
            // a little after: what entered until this is seen enters again
            let until = m.until.take().unwrap_or(now) + EXPIRY_SEEN;
            m.set(Standing::Refused, until);
            m.left = m.changed;
            gone.push(*id);
        }
        gone
    }

    /// Take what another relay knows. Whether it was newer.
    fn learn(&mut self, id: IdentityKey, m: Member) -> bool {
        let rank = |m: &Member| (m.changed, encode(m).ok());
        let newer = self.0.get(&id).is_none_or(|old| rank(old) < rank(&m));
        if newer {
            self.0.insert(id, m);
        }
        newer
    }

    /// Those to forget.
    fn forget(&mut self, now: u64) -> Vec<IdentityKey> {
        let old = |m: &Member| !m.there(now) || !m.standing.is_in() && m.changed + REMEMBERED < now;
        let old = self.0.iter().filter(|(_, m)| old(m));
        let old: Vec<_> = old.map(|(id, _)| *id).collect();
        for id in &old {
            self.0.remove(id);
        }
        old
    }

    /// The people after `after`, by identity, and whether there are more.
    fn page(&self, after: Option<&IdentityKey>) -> (Vec<MemberInfo>, bool) {
        let mut devices: HashMap<IdentityKey, u32> = HashMap::new();
        for m in self.0.values().filter(|m| m.standing.is_in() && !m.ticket) {
            if let Some(of) = m.of {
                *devices.entry(of).or_default() += 1;
            }
        }
        let from = after.map_or(Bound::Unbounded, Bound::Excluded);
        let people = self.0.range::<IdentityKey, _>((from, Bound::Unbounded));
        let mut people = people.filter(|(_, m)| m.of.is_none());
        let page = people
            .by_ref()
            .take(MEMBERS_PAGE)
            .map(|(id, m)| MemberInfo {
                id: *id,
                name: m.name.clone(),
                note: m.note.clone(),
                since: m.since,
                standing: m.standing,
                devices: devices.get(id).copied().unwrap_or(0),
            });
        (page.collect(), people.next().is_some())
    }
}

/// An anonymous connection.
struct Guest {
    tx: Outbox,
    conn: Wire,
    /// As of when it showed that it is a member's. `None`: nobody asked it to.
    entered: Option<u64>,
}

pub struct Members {
    /// Everyone may use the relay otherwise.
    private: AtomicBool,
    list: RwLock<List>,
    /// Something changed: those who wait outside look again.
    changed: watch::Sender<()>,
    entries: Tokens,
    guests: Mutex<HashMap<u64, Guest>>,
    /// Those who wait, as of the last change, and how many may: it is asked
    /// for each stranger who comes.
    waiting: AtomicUsize,
    most: AtomicUsize,
    /// Connections of those who are not let in, by network.
    door: Mutex<HashMap<Network, usize>>,
    /// The last connection of each of them, by its number.
    callers: Mutex<HashMap<IdentityKey, u64>>,
    /// When the operator was last alerted that people ask.
    alerted: Mutex<Option<u64>>,
}

/// The last connection of someone who waits outside: once they are let in, an
/// older one, whose end was not seen yet, must not take its place.
pub struct Caller<'a>(&'a Members, IdentityKey, u64);

impl Caller<'_> {
    pub fn is_last(&self) -> bool {
        self.0.callers.lock().get(&self.1) == Some(&self.2)
    }
}

impl Drop for Caller<'_> {
    fn drop(&mut self) {
        let mut callers = self.0.callers.lock();
        if callers.get(&self.1) == Some(&self.2) {
            callers.remove(&self.1);
        }
    }
}

/// A connection of someone who is not let in, as long as they are not.
pub struct AtTheDoor<'a>(&'a Members, Network);

impl Drop for AtTheDoor<'_> {
    fn drop(&mut self) {
        let mut door = self.0.door.lock();
        if let Some(n) = door.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                door.remove(&self.1);
            }
        }
    }
}

impl Members {
    pub fn new(known: Vec<(IdentityKey, Member)>, now: u64, secret: Option<Secret>) -> Self {
        let left = known.iter().map(|(_, m)| m.left).max();
        let entries = Tokens::for_entries(now, secret);
        entries.renew(left.unwrap_or(0));
        let list = List(known.into_iter().collect());
        Self {
            private: false.into(),
            waiting: list.waiting().into(),
            most: usize::MAX.into(),
            door: Mutex::default(),
            alerted: Mutex::default(),
            callers: Mutex::default(),
            list: RwLock::new(list),
            changed: watch::Sender::new(()),
            entries,
            guests: Mutex::default(),
        }
    }

    pub fn private(&self) -> bool {
        self.private.load(Acquire)
    }

    /// How many may wait for an answer.
    pub fn set_most(&self, most: usize) {
        self.most.store(most, Relaxed);
    }

    /// Someone who is not let in may stay connected, to give back with the
    /// returned value, or `None`: so many others are there.
    pub fn at_the_door(&self, of: Network, config: &Connections) -> Option<AtTheDoor<'_>> {
        let share = |n: usize, part: usize| (n / part).max(1);
        let mut door = self.door.lock();
        let (here, all) = (door.get(&of).copied().unwrap_or(0), door.values().sum());
        if here >= share(config.per_ip, DOOR_PER_IP) || share(config.max, DOOR) <= all {
            return None;
        }
        *door.entry(of).or_default() += 1;
        Some(AtTheDoor(self, of))
    }

    /// `id` waits on the connection `conn_id`.
    pub fn caller(&self, id: IdentityKey, conn_id: u64) -> Caller<'_> {
        self.callers.lock().insert(id, conn_id);
        Caller(self, id, conn_id)
    }

    pub fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// Where `id` stands, if the relay is private and knows it.
    pub fn standing(&self, id: &IdentityKey) -> Option<Standing> {
        self.list.read().standing(id, now_millis())
    }

    /// What someone who is not let in is told. `None`: they are.
    pub fn outside(&self, id: &IdentityKey) -> Option<Outside> {
        if !self.private() {
            return None;
        }
        let list = self.list.read();
        let now = now_millis();
        match list.standing(id, now) {
            Some(s) if s.is_in() => None,
            Some(Standing::Waiting) => Some(Outside::Waiting),
            Some(_) => Some(Outside::Refused),
            // a device that its owner removed
            None if list.0.get(id).is_some_and(|m| m.there(now)) => Some(Outside::Refused),
            None if self.waiting.load(Relaxed) >= self.most.load(Relaxed) => Some(Outside::Crowded),
            None => Some(Outside::Unknown),
        }
    }

    /// What someone who is let in is told: nothing at a relay that is not
    /// private.
    pub fn welcome(&self, id: &IdentityKey) -> Option<Standing> {
        self.standing(id).filter(|_| self.private())
    }

    /// Have a client come back if it stands elsewhere than it was told.
    pub fn tell(&self, s: &Session, waiting: u32) {
        let now = self.welcome(&s.identity);
        s.stands(now, self.outside(&s.identity).is_some(), waiting);
    }

    /// Those of `who` who are known, as they are.
    fn versions(&self, who: &[IdentityKey]) -> Vec<(IdentityKey, Member)> {
        let list = self.list.read();
        let of = |id: &IdentityKey| Some((*id, list.0.get(id)?.clone()));
        who.iter().filter_map(of).collect()
    }

    pub fn waiting(&self) -> u32 {
        self.waiting.load(Relaxed) as u32
    }

    /// The members, devices left out, and those who wait.
    pub fn page(&self, after: Option<&IdentityKey>) -> (Vec<MemberInfo>, bool) {
        self.list.read().page(after)
    }

    /// All of them.
    pub fn everyone(&self) -> Vec<MemberInfo> {
        let mut all = Vec::new();
        loop {
            let after = all.last().map(|m: &MemberInfo| m.id);
            let (page, more) = self.page(after.as_ref());
            all.extend(page);
            if !more {
                return all;
            }
        }
    }

    /// What entries are made with now.
    pub fn entry_key(&self) -> [u8; 32] {
        self.entries.key(now_millis())
    }

    /// Entry tokens for `id`, who is a member. Takes milliseconds. In a
    /// cluster, one relay counts those of an identity (`cluster::owner`).
    pub fn grant(&self, id: &IdentityKey, blinded: &[[u8; 32]]) -> Result<Grant, ErrorCode> {
        let daily = ENTRIES_A_DAY * TOKEN_BYTES;
        let grant = self.entries.grant(*id, blinded, daily, now_millis());
        // after: if they were removed since, the key changes, and these are
        // void
        match self.outside(id) {
            None => grant,
            Some(_) => Err(ErrorCode::BadRequest),
        }
    }

    /// Whether to alert the operator now that someone asks: thousands may.
    fn alerts(&self, now: u64) -> bool {
        let mut last = self.alerted.lock();
        let due = last.is_none_or(|last| now >= last + ALERT_AGAIN);
        if due {
            *last = Some(now);
        }
        due
    }

    fn stale(&self, g: &Guest) -> bool {
        g.entered.is_none_or(|at| at < self.entries.renewed())
    }

    /// Whether `token` is an entry of now: as of when it is good, and what to
    /// [`Self::spend`]. Takes milliseconds.
    pub fn check(&self, token: Token) -> Option<(u64, [u8; 32])> {
        let as_of = self.entries.renewed();
        let good = self.entries.check(&[token], now_millis());
        good.first().map(|nonce| (as_of, *nonce))
    }

    /// Spend entries that were checked; false if one was spent before. In a
    /// cluster, one relay remembers each (`cluster::owner`).
    pub fn spend(&self, nonces: &[[u8; 32]]) -> bool {
        self.entries.spend(nonces, now_millis())
    }

    /// An anonymous connection that entered so, until [`Self::gone`].
    pub fn came(&self, conn_id: u64, tx: &Outbox, conn: &Wire, entered: Option<u64>) {
        let (tx, conn) = (tx.clone(), conn.clone());
        let guest = Guest { tx, conn, entered };
        self.guests.lock().insert(conn_id, guest);
        // after it is there: a change meanwhile finds it, or is seen here
        if self.private()
            && let Some(g) = self.guests.lock().get(&conn_id).filter(|g| self.stale(g))
        {
            let key = self.entry_key();
            let _ = g.tx.try_send(ServerMsg::Entry { key });
        }
    }

    /// Whether that connection has yet to enter again.
    pub fn asked(&self, conn_id: u64) -> bool {
        let guests = self.guests.lock();
        self.private() && guests.get(&conn_id).is_some_and(|g| self.stale(g))
    }

    pub fn came_again(&self, conn_id: u64, entered: u64) {
        if let Some(g) = self.guests.lock().get_mut(&conn_id) {
            g.entered = g.entered.max(Some(entered));
        }
    }

    pub fn gone(&self, conn_id: u64) {
        self.guests.lock().remove(&conn_id);
    }

    /// Ask those who did not enter since the last change to do it.
    fn ask_again(&self) {
        let key = self.entry_key();
        for g in self.guests.lock().values().filter(|g| self.stale(g)) {
            let _ = g.tx.try_send(ServerMsg::Entry { key });
        }
    }

    /// The entries from before `at` are void. Returns whether that is new.
    fn renew(&self, at: u64) -> bool {
        let new = self.entries.renew(at);
        if new && self.private() {
            self.ask_again();
        }
        new
    }

    /// Cut off those who did not.
    fn close_stale(&self) {
        for g in self.guests.lock().values().filter(|g| self.stale(g)) {
            g.conn.close(4, b"not a member");
        }
    }
}

/// After the members `who` changed: keep it, and tell all those concerned.
/// Returns once it would outlive a crash.
async fn changed(shared: &Arc<Shared>, who: Vec<IdentityKey>) -> Result<(), ErrorCode> {
    if !shared.cluster.alone() {
        for some in shared.members.versions(&who).chunks(TOLD) {
            shared.cluster.tell_all(&Event::Members(some.to_vec()));
        }
    }
    apply(shared, &who);
    save(shared, who).await
}

/// What `who` may do here changed.
fn apply(shared: &Arc<Shared>, who: &[IdentityKey]) {
    let members = &shared.members;
    let left = members.versions(who).iter().map(|(_, m)| m.left).max();
    if members.renew(left.unwrap_or(0)) {
        close_stale_later(shared);
    }
    look_again(shared);
}

fn close_stale_later(shared: &Arc<Shared>) {
    let shared = shared.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(ENTRY_GRACE_SECS)).await;
        if shared.members.private() {
            shared.members.close_stale();
        }
    });
}

/// Cut off those whose standing is not what they were told, who come back and
/// hear it, and tell the operators how many wait.
fn look_again(shared: &Arc<Shared>) {
    let members = &shared.members;
    let waiting = members.list.read().waiting();
    members.waiting.store(waiting, Relaxed);
    let waiting = waiting as u32;
    for s in shared.sessions.all() {
        members.tell(&s, waiting);
    }
    members.changed.send_replace(());
}

/// As they are when it is written: two changes of the same one may cross.
async fn save(shared: &Arc<Shared>, who: Vec<IdentityKey>) -> Result<(), ErrorCode> {
    for id in who {
        let members = shared.clone();
        let keep = move |s: &mut Share| {
            let m = members.members.list.read().0.get(&id).cloned();
            s.keep_member(&id, m.as_ref())
        };
        shared.store.with(&id, keep).await?;
    }
    shared.store.synced().await
}

/// `id`, who comes from `network`, asks to join.
pub async fn ask(
    shared: &Arc<Shared>,
    network: Network,
    id: IdentityKey,
    name: &str,
    note: &str,
) -> Result<(), ErrorCode> {
    let (name, note) = (clean(name, MAX_ASKER_NAME), clean(note, MAX_ASKER_NOTE));
    if name.is_empty() {
        return Err(ErrorCode::BadRequest);
    }
    let now = now_millis();
    // whoever asked already is not counted
    if shared.members.outside(&id) != Some(Outside::Unknown) {
        return Ok(());
    }
    let most = {
        let config = shared.config.read();
        shared.networks.new_request(network, &config, now)?;
        config.connections.requests
    };
    let new = {
        let mut list = shared.members.list.write();
        list.ask(id, &name, &note, most, now)
    };
    if !new {
        return Ok(());
    }
    // nobody is named in the log
    tracing::info!("someone asks to join: `clos-server requests` says who");
    if shared.members.alerts(now) {
        alerts::tell(
            shared,
            "someone asks to join. Answer in the app, or with `clos-server requests`. \
             There is no other alert about it for an hour.",
        );
    }
    changed(shared, vec![id]).await
}

/// Refuse all those who wait. How many.
pub async fn refuse_all(shared: &Arc<Shared>) -> Result<usize, ErrorCode> {
    let who = shared.members.list.write().refuse_all(now_millis());
    let count = who.len();
    if count > 0 {
        changed(shared, who).await?;
    }
    Ok(count)
}

/// `by`, or whoever runs the relay, decides about `who`.
pub async fn decide(
    shared: &Arc<Shared>,
    by: Option<&IdentityKey>,
    who: IdentityKey,
    what: Decision,
) -> Result<(), ErrorCode> {
    let now = now_millis();
    shared.members.list.write().decide(by, &who, what, now)?;
    changed(shared, vec![who]).await
}

/// `of` has these other devices.
pub async fn vouch(
    shared: &Arc<Shared>,
    of: &IdentityKey,
    devices: &[IdentityKey],
    ticket: Option<[u8; 32]>,
) -> Result<(), ErrorCode> {
    let now = now_millis();
    let who = {
        let mut list = shared.members.list.write();
        list.vouch(of, devices, ticket, now)?
    };
    match who.is_empty() {
        true => Ok(()),
        false => changed(shared, who).await,
    }
}

/// A member gave `ticket` to `id`. Whether it is good.
pub async fn guest(shared: &Arc<Shared>, id: IdentityKey, ticket: &[u8; 32]) -> bool {
    let hash = sha256(&[ticket]);
    // most of those who try have none: they hold nobody back
    if !shared.members.list.read().0.contains_key(&hash) {
        return false;
    }
    let good = {
        let mut list = shared.members.list.write();
        list.guest(id, &hash, now_millis())
    };
    good && changed(shared, vec![id]).await.is_ok()
}

/// What another relay knows.
pub fn learn(shared: &Arc<Shared>, members: Vec<(IdentityKey, Member)>) {
    let new: Vec<_> = {
        let mut list = shared.members.list.write();
        let new = members
            .into_iter()
            .filter_map(|(id, m)| list.learn(id, m).then_some(id));
        new.collect()
    };
    if !new.is_empty() {
        apply(shared, &new);
        let shared = shared.clone();
        tokio::spawn(async move { save(&shared, new).await });
    }
}

/// All there is to tell a relay that comes back.
pub fn all(shared: &Shared) -> Vec<Event> {
    let list = shared.members.list.read();
    let all: Vec<_> = list.0.iter().map(|(id, m)| (*id, m.clone())).collect();
    all.chunks(TOLD)
        .map(|c| Event::Members(c.to_vec()))
        .collect()
}

/// Forget those who were refused long ago, and the devices that did not stay:
/// a guest who had entries loses them first.
pub async fn forget(shared: &Arc<Shared>) {
    let gone = shared.members.list.write().expire(now_millis());
    if !gone.is_empty() {
        let _ = changed(shared, gone).await;
    }
    let old = shared.members.list.write().forget(now_millis());
    if !old.is_empty() {
        look_again(shared);
        // those that the disk did not forget are forgotten again at the start
        let _ = save(shared, old).await;
    }
}

/// Whether the relay is private from now on. When it becomes so, those who use
/// it already are members.
pub async fn set_private(shared: &Arc<Shared>, on: bool) -> Result<(), ErrorCode> {
    let first = [0; 32];
    let was = shared.store.with(&first, |s| s.private()).await?;
    if on && !was {
        for first in SHARES {
            let known = move |s: &mut Share| s.published_ids(first);
            let known = shared.store.with_share(first, known).await?;
            let new: Vec<_> = {
                let mut list = shared.members.list.write();
                let known = known.into_iter().filter(|id| !list.0.contains_key(id));
                let new: Vec<_> = known.collect();
                let now = now_millis();
                let member = |id: &IdentityKey| (*id, Member::new(Standing::Member, now));
                list.0.extend(new.iter().map(member));
                new
            };
            save(shared, new).await?;
        }
    }
    if on != was {
        shared
            .store
            .with(&first, move |s| s.set_private(on))
            .await?;
        shared.store.synced().await?;
    }
    if shared.members.private.swap(on, AcqRel) != on {
        if on {
            shared.members.ask_again();
            close_stale_later(shared);
        }
        for event in all(shared) {
            shared.cluster.tell_all(&event);
        }
        look_again(shared);
    }
    Ok(())
}

/// What a stranger wrote, on one line.
fn clean(text: &str, max: usize) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<_> = words.filter(|w| !w.is_empty()).collect();
    words.join(" ").chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::tests::{relays, until};
    use crate::outbox;
    use clos_crypto::token::Request;

    const ADA: IdentityKey = [1; 32];
    const BOB: IdentityKey = [2; 32];
    const PHONE: IdentityKey = [3; 32];
    const TABLET: IdentityKey = [4; 32];
    const CODE: [u8; 32] = [5; 32];

    /// Ada runs the relay, and Bob is a member.
    fn two() -> List {
        let mut list = List::default();
        for (who, what) in [(ADA, Decision::Operator), (BOB, Decision::Accept)] {
            assert!(list.ask(who, "a", "b", 9, 10));
            assert_eq!(list.decide(None, &who, what, 20), Ok(()));
        }
        list
    }

    #[test]
    fn what_the_documentation_says() {
        let minutes = |ms: u64| ms / 60_000;
        assert_eq!(minutes(REMEMBERED), 43_200, "30 days");
        assert_eq!((minutes(GUEST), minutes(ALERT_AGAIN)), (60, 60));
        assert_eq!(minutes(TICKET), 10);
        assert_eq!(MAX_VOUCHED, 32);
    }

    #[test]
    fn what_a_stranger_writes_is_cut_and_on_one_line() {
        assert_eq!(clean("  a\n\u{7}b \t c ", 9), "a b c");
        assert_eq!(clean("ééé", 2), "éé");
        assert_eq!(clean(" \n", 9), "");
    }

    #[test]
    fn nobody_asks_twice() {
        let mut list = List::default();
        assert!(list.ask(BOB, "a", "", 9, 10));
        let asked = list.0.clone();
        assert!(!list.ask(BOB, "b", "", 9, 11));
        assert_eq!((&list.0, list.waiting()), (&asked, 1));
        list.decide(None, &BOB, Decision::Accept, 20).unwrap();
        assert!(!list.ask(BOB, "c", "", 9, 30));
        assert_eq!(list.0[&BOB].name, "a");
        assert_eq!((list.waiting(), list.0[&BOB].left), (0, 0));
    }

    #[test]
    fn only_an_operator_decides() {
        let mut list = two();
        list.ask(PHONE, "a", "", 9, 30);
        for by in [BOB, PHONE, TABLET] {
            let refused = list.decide(Some(&by), &CODE, Decision::Accept, 40);
            assert_eq!(refused, Err(ErrorCode::NotOperator));
            let refused = list.decide(Some(&by), &ADA, Decision::Refuse, 40);
            assert_eq!(refused, Err(ErrorCode::NotOperator));
        }
        let by = Some(&ADA);
        // the entries of all stay good unless a member leaves
        list.decide(by, &PHONE, Decision::Refuse, 40).unwrap();
        list.decide(by, &BOB, Decision::Operator, 40).unwrap();
        assert_eq!((list.0[&PHONE].left, list.0[&BOB].left), (0, 0));
        list.decide(by, &BOB, Decision::Refuse, 50).unwrap();
        assert_eq!(list.0[&BOB].left, 50);
    }

    #[test]
    fn so_many_wait_at_most() {
        let mut list = List::default();
        let id = |i: usize| sha256(&[&i.to_be_bytes()]);
        let most = 3 * MEMBERS_PAGE;
        for i in 0..most {
            assert!(list.ask(id(i), "a", "", most, 0));
        }
        assert!(!list.ask(BOB, "a", "", most, 0));
        assert!(!list.0.contains_key(&BOB));
        // in pages, without one twice
        let (first, more) = list.page(None);
        assert_eq!((first.len(), more), (MEMBERS_PAGE, true));
        let (next, _) = list.page(first.last().map(|m| &m.id));
        assert!(next[0].id > first.last().unwrap().id);
        let last = list.0.keys().nth(most - MEMBERS_PAGE - 1).copied();
        assert!(!list.page(last.as_ref()).1);
        // all refused at once: there is room again
        assert_eq!(list.refuse_all(1).len(), most);
        assert!(list.refuse_all(1).is_empty());
        assert!(list.ask(BOB, "a", "", most, 2));
        assert!(!list.ask(id(0), "a", "", most, 2), "refused");
    }

    #[test]
    fn strangers_have_a_part_of_the_connections() {
        let members = Members::new(Vec::new(), 0, None);
        let net = |n: u8| Network::from(std::net::IpAddr::from([192, 0, 2, n]));
        let mut config = crate::Config::default().connections;
        (config.max, config.per_ip) = (12, 4);
        let come = |n| members.at_the_door(net(n), &config);
        let (a, b) = (come(1), come(1));
        assert!(a.is_some() && b.is_some() && come(1).is_none());
        let c = come(2);
        assert!(c.is_some() && come(3).is_none(), "three in all");
        drop((a, b));
        assert!(come(1).is_some());
        drop(c);
        assert!(members.door.lock().is_empty());
    }

    #[test]
    fn only_the_last_connection_of_someone_outside_comes_in() {
        let members = Members::new(Vec::new(), 0, None);
        let old = members.caller(BOB, 1);
        assert!(old.is_last());
        let new = members.caller(BOB, 2);
        assert!(!old.is_last() && new.is_last());
        drop(old);
        assert!(new.is_last());
        drop(new);
        assert!(members.callers.lock().is_empty());
    }

    #[test]
    fn an_operator_is_alerted_once_an_hour() {
        let members = Members::new(Vec::new(), 0, None);
        assert!(members.alerts(5) && !members.alerts(4 + ALERT_AGAIN));
        assert!(members.alerts(5 + ALERT_AGAIN));
    }

    #[test]
    fn devices_stand_as_their_owner() {
        let mut list = two();
        let changed = list.vouch(&ADA, &[PHONE], Some(CODE), 30).unwrap();
        assert_eq!(changed, [PHONE, CODE]);
        assert_eq!(list.standing(&PHONE, 30), Some(Standing::Operator));
        assert_eq!(list.standing(&CODE, 30), None, "nobody has that identity");
        assert_eq!(list.vouch(&ADA, &[PHONE], Some(CODE), 31), Ok(vec![]));
        // it may decide, but not about its owner, nor be decided about
        let by = Some(&PHONE);
        assert_eq!(list.decide(by, &BOB, Decision::Accept, 40), Ok(()));
        let own = list.decide(by, &ADA, Decision::Accept, 40);
        assert_eq!(own, Err(ErrorCode::BadRequest));
        let device = list.decide(None, &PHONE, Decision::Refuse, 40);
        assert_eq!(device, Err(ErrorCode::NotFound));
        // one that is no device of theirs
        for other in [ADA, BOB] {
            assert_eq!(
                list.vouch(&ADA, &[PHONE, other], Some(CODE), 41),
                Ok(vec![])
            );
        }
        assert_eq!(list.vouch(&BOB, &[PHONE], None, 42), Ok(vec![]));
        assert_eq!(list.0[&PHONE].of, Some(ADA));
        // a device vouches for nobody, nor does one who waits
        list.ask(TABLET, "a", "", 9, 42);
        for who in [PHONE, TABLET] {
            let refused = list.vouch(&who, &[[9; 32]], None, 43);
            assert_eq!(refused, Err(ErrorCode::BadRequest));
        }
        let many = [[9; 32]; MAX_OWN_DEVICES + 1];
        assert!(list.vouch(&ADA, &many, None, 43).is_err());
        assert!(list.vouch(&ADA, &many[1..], None, 43).is_ok());
        // taken off the list, then put back
        assert_eq!(list.standing(&PHONE, 44), None);
        assert!(!list.vouch(&ADA, &[PHONE], None, 45).unwrap().is_empty());
        assert_eq!(list.standing(&PHONE, 46), Some(Standing::Operator));
        list.decide(None, &ADA, Decision::Refuse, 50).unwrap();
        assert_eq!(list.standing(&PHONE, 51), Some(Standing::Refused));
        assert_eq!(list.0[&ADA].left, 50);
    }

    #[test]
    fn a_member_brings_in_nobody_who_was_refused() {
        let mut list = two();
        list.ask(TABLET, "a", "", 9, 30);
        list.decide(None, &BOB, Decision::Refuse, 30).unwrap();
        // one that asked by itself before is a device like the others
        let changed = list.vouch(&ADA, &[BOB, TABLET], Some(CODE), 30);
        assert_eq!(changed, Ok(vec![TABLET, CODE]));
        assert_eq!(list.standing(&BOB, 31), Some(Standing::Refused));
        assert_eq!(list.standing(&TABLET, 31), Some(Standing::Operator));
        assert!(!list.guest(BOB, &CODE, 31));
        assert_eq!(list.standing(&BOB, 31), Some(Standing::Refused));
        // later than what is known, whatever the clock says
        list.vouch(&ADA, &[], Some(CODE), 30).unwrap();
        let before = list.0[&TABLET].changed;
        list.vouch(&ADA, &[TABLET], Some(CODE), 1).unwrap();
        assert_eq!(list.0[&TABLET].changed, before + 1);
        list.ask(PHONE, "a", "", 9, 30);
        assert!(list.guest(PHONE, &CODE, 2));
        assert_eq!(list.0[&PHONE].changed, 31);
    }

    #[test]
    fn a_ticket_lets_guests_in_for_a_while() {
        let mut list = two();
        assert!(!list.guest(PHONE, &CODE, 30));
        list.vouch(&BOB, &[], Some(CODE), 30).unwrap();
        assert!(!list.guest(ADA, &CODE, 31), "she is a member herself");
        assert!(list.guest(PHONE, &CODE, 31));
        assert_eq!(list.standing(&PHONE, 30 + GUEST), Some(Standing::Member));
        assert_eq!(list.standing(&PHONE, 31 + GUEST), None);
        assert!(list.guest(PHONE, &CODE, 32), "the same again");
        assert_eq!(list.page(None).0[1].devices, 1);
        assert!(!list.guest(TABLET, &CODE, 30 + TICKET), "too late");
        // the others do not count
        for i in 100..200 {
            list.0.insert([i; 32], Member::new(Standing::Member, 30));
        }
        let came = (10..100).take_while(|i| list.guest([*i; 32], &CODE, 33));
        assert_eq!(came.count(), MAX_VOUCHED - 2, "the ticket and the phone");
        // the code is off the screen: who is in stays
        list.vouch(&BOB, &[], None, 34).unwrap();
        assert!(!list.guest(TABLET, &CODE, 35));
        assert!(list.standing(&PHONE, 35).is_some());
        // named by its owner, it stays for good
        list.vouch(&BOB, &[PHONE], None, 36).unwrap();
        assert!(list.standing(&PHONE, 36 + GUEST).is_some());
    }

    #[test]
    fn of_two_versions_the_later_one_counts() {
        let (mut a, mut b) = (two(), two());
        a.decide(None, &BOB, Decision::Refuse, 30).unwrap();
        b.decide(None, &BOB, Decision::Operator, 30).unwrap();
        let (of_a, of_b) = (a.0[&BOB].clone(), b.0[&BOB].clone());
        // at the same time: they agree all the same
        assert_ne!(a.learn(BOB, of_b), b.learn(BOB, of_a));
        assert_eq!(a.0, b.0);
        let same = a.0[&BOB].clone();
        assert!(!a.learn(BOB, same));
        let old = Member::new(Standing::Waiting, 5);
        assert!(!a.learn(BOB, old.clone()));
        assert!(a.learn(PHONE, old));
    }

    #[test]
    fn those_refused_long_ago_are_forgotten() {
        let mut list = two();
        list.decide(None, &BOB, Decision::Refuse, 30).unwrap();
        list.vouch(&ADA, &[], Some(CODE), 30).unwrap();
        assert!(list.forget(29 + TICKET).is_empty());
        assert_eq!(list.forget(30 + TICKET), [CODE]);
        assert!(list.forget(30 + REMEMBERED).is_empty());
        assert_eq!(list.forget(31 + REMEMBERED), [BOB]);
        assert_eq!(list.0.len(), 1, "a member stays");
    }

    #[test]
    fn a_device_that_is_taken_off_leaves_as_a_person_does() {
        let mut list = two();
        list.vouch(&ADA, &[PHONE], Some(CODE), 30).unwrap();
        assert_eq!((list.0[&PHONE].left, list.0[&CODE].left), (0, 0));
        // the device had entries; the ticket, that nobody signs in as, had none
        assert_eq!(list.vouch(&ADA, &[], None, 40), Ok(vec![PHONE, CODE]));
        assert_eq!((list.0[&PHONE].left, list.0[&CODE].left), (40, 0));
        // back on the list, those from before stay void
        list.vouch(&ADA, &[PHONE], None, 50).unwrap();
        assert_eq!(list.standing(&PHONE, 50), Some(Standing::Operator));
        assert_eq!(list.0[&PHONE].left, 40);
    }

    #[test]
    fn a_guest_whose_time_is_over_leaves_as_a_person_does() {
        let mut list = two();
        list.vouch(&BOB, &[TABLET], Some(CODE), 30).unwrap();
        assert!(list.guest(PHONE, &CODE, 31));
        assert!(list.expire(30 + GUEST).is_empty(), "it has a moment left");
        assert_eq!(list.expire(40 + GUEST), [PHONE]);
        let guest = &list.0[&PHONE];
        let left = 31 + GUEST + EXPIRY_SEEN;
        assert_eq!((guest.standing, guest.left), (Standing::Refused, left));
        assert_eq!((guest.changed, guest.until), (left, None));
        // once, and neither a device that stays nor a ticket
        assert!(list.expire(u64::MAX / 2).is_empty());
        assert_eq!((list.0[&TABLET].left, list.0[&CODE].left), (0, 0));
        // with a new ticket it comes back, and what it had stays void
        assert_eq!(list.forget(50 + GUEST), [CODE]);
        list.vouch(&BOB, &[TABLET], Some(CODE), 50 + GUEST).unwrap();
        assert!(list.guest(PHONE, &CODE, 51 + GUEST));
        assert_eq!(list.0[&PHONE].left, left);
    }

    #[tokio::test]
    async fn entries_are_void_once_a_device_or_a_guest_is_gone() {
        let relays = relays(1).await;
        let shared = &relays[0].shared;
        set_private(shared, true).await.unwrap();
        let network = std::net::IpAddr::from([192, 0, 2, 1]).into();
        ask(shared, network, BOB, "Bob", "").await.unwrap();
        decide(shared, None, BOB, Decision::Accept).await.unwrap();
        let entry = |id| {
            let request = Request::new(1).unwrap();
            let key = shared.members.entry_key();
            let grant = shared.members.grant(id, &request.blinded).ok()?;
            request.finish(&key, &grant).ok()?.pop()
        };
        vouch(shared, &BOB, &[PHONE], Some(CODE)).await.unwrap();
        let (key, held) = (shared.members.entry_key(), entry(&PHONE).unwrap());
        assert!(shared.members.check(held.clone()).is_some());
        // a ticket that goes changes nothing for the others
        vouch(shared, &BOB, &[PHONE], None).await.unwrap();
        assert_eq!(shared.members.entry_key(), key);
        vouch(shared, &BOB, &[], None).await.unwrap();
        assert_ne!(shared.members.entry_key(), key);
        assert!(entry(&PHONE).is_none() && shared.members.check(held).is_none());

        // a guest, whose hour ended a moment ago
        let (key, held) = (shared.members.entry_key(), entry(&BOB).unwrap());
        let guest = Member {
            of: Some(BOB),
            until: Some(now_millis() - 1),
            ..Member::new(Standing::Member, 0)
        };
        shared.members.list.write().0.insert(TABLET, guest);
        forget(shared).await;
        assert_ne!(shared.members.entry_key(), key);
        assert!(shared.members.check(held).is_none());
        assert_eq!(shared.members.outside(&TABLET), Some(Outside::Refused));
        // and nothing more the next time
        let key = shared.members.entry_key();
        forget(shared).await;
        assert_eq!(shared.members.entry_key(), key);
    }

    #[tokio::test]
    async fn an_entry_is_counted_and_spent_once_in_a_cluster() {
        use crate::cluster::front;
        let relays = relays(2).await;
        let [a, b] = [0, 1].map(|i| &relays[i].shared);
        for r in [a, b] {
            set_private(r, true).await.unwrap();
        }
        let network = std::net::IpAddr::from([192, 0, 2, 1]).into();
        ask(a, network, BOB, "Bob", "").await.unwrap();
        decide(a, None, BOB, Decision::Accept).await.unwrap();
        until(|| b.members.outside(&BOB).is_none()).await;
        let request = Request::new(2).unwrap();
        let blinded = request.blinded.clone();
        let grant = front::grant_tokens(a, BOB, blinded, true).await.unwrap();
        let mut mine = request.finish(&a.members.entry_key(), &grant).unwrap();
        // whichever relay it is shown to first
        let (first, second) = (mine.pop().unwrap(), mine.pop().unwrap());
        assert!(front::enter(a, first.clone()).await.is_some());
        assert!(front::enter(b, first.clone()).await.is_none());
        assert!(front::enter(a, first).await.is_none());
        assert!(front::enter(b, second.clone()).await.is_some());
        assert!(front::enter(a, second).await.is_none());
        // what a day gives, whichever relay is asked
        let mut left = ENTRIES_A_DAY as usize - 2;
        for relay in [a, b].into_iter().cycle() {
            let blinded = Request::new(TOKEN_BATCH).unwrap().blinded;
            match front::grant_tokens(relay, BOB, blinded, true).await {
                Ok(grant) => left -= grant.evaluated.len(),
                Err(code) => {
                    assert_eq!(code, ErrorCode::QuotaExceeded);
                    break;
                }
            }
        }
        assert_eq!(left, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_anonymous_connection_that_does_not_enter_again_is_cut_off() {
        let members = Members::new(Vec::new(), now_millis(), None);
        members.private.store(true, Release);
        let now = now_millis();
        let asked = |rx: &mut crate::outbox::Waiting| matches!(rx.try_recv(), Ok(ServerMsg::Entry { key }) if key == members.entry_key());
        let wire = || {
            let (near, far) = tokio::io::duplex(1 << 10);
            let (conn, send, recv) = clos_proto::tcp::start(near, 64, Duration::from_secs(600));
            (Wire::Tcp(conn), (far, send, recv))
        };
        let (tx, mut told_a) = outbox::sized(4, 1 << 20);
        let (tx_b, mut told_b) = outbox::sized(4, 1 << 20);
        let ((conn, _a), (conn_b, _b)) = (wire(), wire());
        members.came(1, &tx, &conn, None);
        members.came(2, &tx_b, &conn_b, Some(0));
        // it became private after they came
        assert!(asked(&mut told_a) && !asked(&mut told_b));
        assert!(members.renew(now) && !members.renew(now));
        assert!(asked(&mut told_a) && asked(&mut told_b));
        assert!(!asked(&mut told_a), "once for each change");
        members.came_again(1, now);
        members.close_stale();
        let closed = async |conn: &Wire| {
            tokio::time::sleep(Duration::from_secs(1)).await;
            matches!(conn, Wire::Tcp(c) if c.is_ended())
        };
        assert!(!closed(&conn).await && closed(&conn_b).await);
        // one that comes with what was good before is asked at once
        members.gone(1);
        members.came(3, &tx, &conn, Some(now - 1));
        assert!(asked(&mut told_a));
    }

    #[tokio::test]
    async fn the_relays_of_a_cluster_know_the_same_members() {
        let relays = relays(2).await;
        let [a, b] = [0, 1].map(|i| &relays[i].shared);
        for r in [a, b] {
            set_private(r, true).await.unwrap();
        }
        let network = std::net::IpAddr::from([192, 0, 2, 1]).into();
        ask(a, network, BOB, "Bob", "").await.unwrap();
        until(|| b.members.waiting() == 1).await;
        decide(b, None, BOB, Decision::Accept).await.unwrap();
        until(|| a.members.outside(&BOB).is_none()).await;
        let key = a.members.entry_key();
        assert_eq!(key, b.members.entry_key());
        decide(a, None, BOB, Decision::Refuse).await.unwrap();
        until(|| b.members.entry_key() == a.members.entry_key()).await;
        assert_ne!(a.members.entry_key(), key);
    }

    #[tokio::test]
    async fn the_disk_forgets_them_too() {
        let relays = relays(1).await;
        let shared = &relays[0].shared;
        let refused = Member::new(Standing::Refused, 5);
        shared.members.list.write().0.insert(BOB, refused);
        save(shared, vec![BOB]).await.unwrap();
        // the relay does it by itself too, maybe already
        forget(shared).await;
        until(|| shared.store.members().unwrap().is_empty()).await;
    }

    #[tokio::test]
    async fn an_anonymous_connection_has_a_while_to_enter_again() {
        let relays = relays(1).await;
        let shared = &relays[0].shared;
        shared.members.private.store(true, Release);
        let (near, _far) = tokio::io::duplex(1 << 10);
        let (conn, _send, _recv) = clos_proto::tcp::start(near, 64, Duration::from_secs(600));
        let (tx, _told) = outbox::sized(4, 1 << 20);
        shared.members.came(1, &tx, &Wire::Tcp(conn.clone()), None);
        tokio::time::pause();
        close_stale_later(shared);
        tokio::time::sleep(Duration::from_secs(ENTRY_GRACE_SECS - 1)).await;
        assert!(!conn.is_ended());
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(conn.is_ended());
    }

    #[tokio::test]
    async fn a_relay_that_comes_back_is_told_of_all_the_members() {
        let relays = relays(1).await;
        let shared = &relays[0].shared;
        let many = (0..=TOLD).map(|i| {
            let mut id = [0; 32];
            id[..8].copy_from_slice(&i.to_be_bytes());
            (id, Member::new(Standing::Member, 30))
        });
        shared.members.list.write().0.extend(many);
        let told = all(shared).into_iter().map(|e| match e {
            Event::Members(some) => some.len(),
            _ => panic!("members only"),
        });
        assert_eq!(told.collect::<Vec<_>>(), [TOLD, 1]);
    }
}
