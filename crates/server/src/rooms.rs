//! Call rooms: forward sealed media datagrams to the other members.
//!
//! The members of a room may be connected to several relays of a cluster. Each
//! relay tells the others who is in its rooms ([`Elsewhere`]), sends the media
//! of its members once to each relay with others in the room, and forwards what
//! it gets from them to its own members.

mod downlink;
mod versions;

use crate::config::Calls;
use crate::health::{LOSSY, Late};
use crate::networks::Network;
use crate::outbox::Outbox;
use bytes::Bytes;
use downlink::{Caps, DownlinkRate, Pace};
use hearth_proto::media::{MediaKind, Version};
use hearth_proto::rate::{MAX_DOWNLINK, MAX_VIDEO, MAX_WIRE, MIN_VIDEO, MIN_WIRE, SOUND_ONLY};
use hearth_proto::{ErrorCode, LightVoice, MemberId, RoomId, ServerMsg};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;
use versions::{Takes, split};

pub struct Member {
    pub conn_id: u64,
    pub network: Network,
    pub id: MemberId,
    /// Who joins with it again replaces this member.
    pub seat: [u8; 16],
    pub conn: crate::wire::Wire,
    pub tx: Outbox,
    pub pace: Pace,
    pub rate: Mutex<DownlinkRate>,
    /// When it joined, ms: the last to take a seat has it.
    pub joined: u64,
}

/// A member connected to another relay, as that relay describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Elsewhere {
    pub id: MemberId,
    pub seat: [u8; 16],
    pub joined: u64,
    /// What its downlink can take of all who talk, b/s.
    pub budget: u32,
    /// The loss on its downlink.
    pub loss_pct: u8,
    pub talking: bool,
    /// It sends video.
    pub showing: bool,
    /// What its downlink can take of each video, b/s, [`SOUND_ONLY`] if it
    /// does not look; `None`: it gets none.
    pub video: Option<u32>,
    /// Which version it gets of the voices, and of the videos, when there are
    /// two.
    pub light_voice: bool,
    pub light_video: bool,
}

/// The members of a room connected to relay `node`.
struct Remote {
    node: usize,
    members: Vec<Elsewhere>,
}

/// A member whose videos stopped gets them again once there is room for this
/// much of each, more than what stops them: they do not come and go.
const RESUME_VIDEO: u32 = MIN_VIDEO / 2 * 3;

/// Who sent something less than this ago is still at it, ms.
const RECENT_MS: u64 = 1000;

/// Late enough from the start that 0, for a member who sent nothing yet, is
/// not recent.
fn now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    RECENT_MS + START.elapsed().as_millis() as u64
}

/// No connection has this number.
const NOT_OURS: u64 = 0;

impl Member {
    fn talking(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.pace.talked_ms.load(Ordering::Relaxed)) < RECENT_MS
    }

    fn showing(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.pace.showed_ms.load(Ordering::Relaxed)) < RECENT_MS
    }
}

/// Everyone in a room, sorted.
fn ids(members: &[Member], remote: &[Remote]) -> Vec<MemberId> {
    let theirs = remote.iter().flat_map(|r| &r.members).map(|m| m.id);
    let mut ids: Vec<_> = members.iter().map(|m| m.id).chain(theirs).collect();
    ids.sort_unstable();
    ids
}

/// These members of ours, for the other relays. It takes no lock on the room:
/// whoever calls it may hold one, and taking it twice can block for ever.
fn ours_at(members: &[Member], theirs: &[Remote], now: Instant, now_ms: u64) -> Vec<Elsewhere> {
    let theirs = theirs.iter().flat_map(|r| &r.members);
    let show =
        theirs.filter(|m| m.showing).count() + members.iter().filter(|m| m.showing(now_ms)).count();
    let ours = members.iter().map(|m| {
        let r = m.rate.lock();
        let videos = show > usize::from(m.showing(now_ms)) && r.video.is_some();
        Elsewhere {
            id: m.id,
            seat: m.seat,
            joined: m.joined,
            budget: r.budget(now, videos),
            loss_pct: r.loss.pct().min(100) as u8,
            talking: m.talking(now_ms),
            showing: m.showing(now_ms),
            video: r.video,
            light_voice: m.pace.light_voice.load(Ordering::Relaxed),
            light_video: m.pace.light_video.load(Ordering::Relaxed),
        }
    });
    ours.collect()
}

pub struct Room {
    pub id: RoomId,
    pub members: RwLock<Vec<Member>>,
    /// Locked after `members`.
    remote: RwLock<Vec<Remote>>,
    /// What the other relays were last told about our members.
    told: Mutex<Vec<Elsewhere>>,
    /// The most video that one member sends, in bits per second.
    most_video: AtomicU32,
}

impl Room {
    fn new(id: RoomId) -> Self {
        Self {
            id,
            members: RwLock::default(),
            remote: RwLock::default(),
            told: Mutex::default(),
            most_video: MAX_VIDEO.into(),
        }
    }

    /// The most video that one member may send, in bits per second.
    pub fn most_video(&self) -> u32 {
        self.most_video.load(Ordering::Relaxed)
    }

    /// Call `f` for each of the other relays with members in the room.
    pub fn each_relay(&self, f: impl FnMut(usize)) {
        self.remote.read().iter().map(|r| r.node).for_each(f);
    }

    /// Our members, for the other relays.
    pub fn ours(&self) -> Vec<Elsewhere> {
        let members = self.members.read();
        ours_at(&members, &self.remote.read(), Instant::now(), now_ms())
    }

    /// The same if it is worth telling the relays with members in the room:
    /// it changed since the last time, and there are some.
    fn news(&self) -> Option<Vec<Elsewhere>> {
        if self.remote.read().is_empty() {
            return None;
        }
        let ours = self.ours();
        let mut told = self.told.lock();
        (*told != ours).then(|| {
            told.clone_from(&ours);
            ours
        })
    }

    /// Take what relay `node` says about its members; `me` is our number.
    /// Returns whether one of ours lost its seat to one of them.
    fn set_remote(&self, me: usize, node: usize, mut theirs: Vec<Elsewhere>) -> bool {
        let (changed, lost) = {
            let mut members = self.members.write();
            let mut remote = self.remote.write();
            let before = ids(&members, &remote);
            remote.retain(|r| r.node != node);
            let mut lost = false;
            // someone whose connection moved to another relay is in both
            // until the first one notices
            theirs.retain(|t| {
                let later = |joined, at| (t.joined, node) > (joined, at);
                let kept = members.len();
                members.retain(|m| m.seat != t.seat || !later(m.joined, me));
                lost |= members.len() != kept;
                for r in remote.iter_mut() {
                    let at = r.node;
                    r.members
                        .retain(|m| m.seat != t.seat || !later(m.joined, at));
                }
                let others = remote.iter().flat_map(|r| &r.members).map(|m| m.seat);
                !members
                    .iter()
                    .map(|m| m.seat)
                    .chain(others)
                    .any(|s| s == t.seat)
            });
            remote.push(Remote {
                node,
                members: theirs,
            });
            remote.retain(|r| !r.members.is_empty());
            (before != ids(&members, &remote), lost)
        };
        if changed {
            self.broadcast_peers();
        }
        lost
    }

    fn is_empty(&self) -> bool {
        self.members.read().is_empty() && self.remote.read().is_empty()
    }

    /// Forward what a member connected to another relay sent, to ours.
    pub fn forward_remote(&self, data: Bytes) -> (u64, u64) {
        self.forward(NOT_OURS, data)
    }

    /// Hot path: one read lock, refcounted `Bytes` clones, no allocation.
    /// Returns how many members it was sent to, and how many it was dropped
    /// for (their queue was full).
    pub fn forward(&self, from_conn: u64, data: Bytes) -> (u64, u64) {
        let now = now_ms();
        // the sound of a screen is part of its video, and of its rate
        let kind = MediaKind::of(&data);
        let pictures = kind == Some(MediaKind::Video);
        let video = pictures || kind == Some(MediaKind::Sound);
        let version = Version::of(&data).unwrap_or_default();
        // one timestamped copy, shared by every member
        let data = Bytes::from(hearth_proto::media::stamp(now as u32, &data));
        let (mut sent, mut paced) = (0, 0);
        let members = self.members.read();
        // one who lost its place
        if from_conn != NOT_OURS && !members.iter().any(|m| m.conn_id == from_conn) {
            return (0, 0);
        }
        for m in members.iter() {
            if m.conn_id == from_conn {
                if video {
                    m.pace.showed_ms.store(now, Ordering::Relaxed);
                } else if kind == Some(MediaKind::Voice) && !version.is_light() {
                    m.pace.voice(now);
                }
                continue;
            }
            if video && m.pace.no_video.load(Ordering::Relaxed)
                || pictures && m.pace.looks_away.load(Ordering::Relaxed)
            {
                continue;
            }
            if version != Version::Only {
                let light = if video {
                    &m.pace.light_video
                } else {
                    &m.pace.light_voice
                };
                if light.load(Ordering::Relaxed) != version.is_light() {
                    continue;
                }
            }
            // Datagrams are unreliable by design; drop on any error or when
            // the member's queue is already QUEUE_MS long.
            if m.pace.admit(video, m.conn.queued(), data.len(), now) {
                let _ = m.conn.send_datagram(data.clone());
                sent += 1;
            } else {
                paced += 1;
            }
        }
        let t = &crate::telemetry::METRICS;
        t.datagrams_out.add(sent, &[]);
        t.datagrams_dropped
            .add(paced, &[opentelemetry::KeyValue::new("reason", "pacing")]);
        (sent, paced)
    }

    /// A member's report of what its downlink can take.
    pub fn set_downlink(&self, conn_id: u64, bps: u32) {
        if let Some(m) = self.members.read().iter().find(|m| m.conn_id == conn_id) {
            m.rate.lock().reported = Some((bps.clamp(MIN_WIRE, MAX_DOWNLINK), Instant::now()));
        }
        // the senders' caps at once, not at the next tick
        self.adapt_rates();
    }

    /// Whether a member looks at the videos.
    pub fn set_watching(&self, conn_id: u64, on: bool) {
        if let Some(m) = self.members.read().iter().find(|m| m.conn_id == conn_id) {
            m.pace.looks_away.store(!on, Ordering::Relaxed);
        }
        self.adapt_rates();
    }

    /// Tell each sender the most every other member can take from it: that
    /// member's downlink budget, shared among the members talking to it,
    /// voice first and then video; and the worst loss on their downlinks. When
    /// some can take much less than the others, apart for each group.
    fn adapt_rates(&self) {
        for m in self.members.read().iter() {
            if let Some(c) = m.conn.packet_counters() {
                m.rate.lock().measure(c);
            }
        }
        self.adapt_rates_at(Instant::now(), now_ms());
    }

    fn adapt_rates_at(&self, now: Instant, now_ms: u64) {
        let members = self.members.read();
        // ours first, then those connected to the other relays, which say
        // themselves what they can take
        let remote = self.remote.read();
        let mut all = ours_at(&members, &remote, now, now_ms);
        for r in remote.iter() {
            all.extend_from_slice(&r.members);
        }
        // what each of ours can take of each video, if it gets any
        for (j, m) in members.iter().enumerate() {
            let senders = (0..all.len())
                .filter(|&k| k != j && all[k].showing)
                .count()
                .max(1) as u32;
            let mut r = m.rate.lock();
            let voices = (0..all.len()).filter(|&k| k != j && all[k].talking);
            let each = r.video_budget(now, voices.count() as u32) / senders;
            r.video = if m.pace.looks_away.load(Ordering::Relaxed) {
                (each >= SOUND_ONLY).then_some(SOUND_ONLY)
            } else {
                let least = match r.video {
                    Some(_) => MIN_VIDEO,
                    None => RESUME_VIDEO,
                };
                (each >= least).then_some(each)
            };
            m.pace.no_video.store(r.video.is_none(), Ordering::Relaxed);
            all[j].video = r.video;
            if r.video == Some(SOUND_ONLY) {
                // that sound is the light one where a video would not fit
                all[j].light_video = each < MIN_VIDEO;
            }
        }
        let talking = all.iter().filter(|m| m.talking).count() as u32;
        let most_video = self.most_video();
        self.share_versions(&members, &mut all, talking);
        for (i, sender) in members.iter().enumerate() {
            let others = || (0..all.len()).filter(|&j| j != i).map(|j| &all[j]);
            // what the slowest of those who get a version take of it, and
            // the worst loss among them
            let voice = |light: bool| {
                let those = || others().filter(|m| m.light_voice == light);
                let bps = those().map(|m| {
                    // those who talk to them, and this sender if it is silent
                    // now: never nobody
                    let talkers = talking - u32::from(m.talking) + u32::from(!all[i].talking);
                    m.budget / talkers
                });
                Some(LightVoice {
                    bps: bps.min()?.clamp(MIN_WIRE, MAX_WIRE),
                    loss_pct: those().map(|m| m.loss_pct).max()?,
                })
            };
            let video = |light: bool| {
                let takes = others().filter(|m| m.light_video == light);
                takes
                    .filter_map(|m| m.video)
                    .filter(|v| *v > SOUND_ONLY)
                    .min()
            };
            // for a single group of them, a single version
            let (voice, light) = match (voice(false), voice(true)) {
                (Some(full), light) => (full, light),
                (None, Some(light)) => (light, None),
                (None, None) => (Caps::default().voice, None),
            };
            let (video, light_video) = match (video(false), video(true)) {
                (Some(full), light) => (full, light),
                (None, Some(light)) => (light, None),
                // who does not look holds nobody back
                (None, None) => match others().filter_map(|m| m.video).max() {
                    Some(sound) => (sound, None),
                    // none can take any, or there is nobody
                    None => (if all.len() > 1 { 0 } else { MAX_VIDEO }, None),
                },
            };
            let caps = Caps {
                voice,
                light,
                video: video.min(most_video - light_video.unwrap_or(0).min(most_video)),
                light_video,
            };
            let mut st = sender.rate.lock();
            if caps.worth_telling(&st.sent) {
                st.sent = caps;
                let _ = sender.tx.try_send(ServerMsg::RateCap {
                    room: self.id,
                    bps: voice.bps,
                    loss_pct: voice.loss_pct,
                    light,
                    video_bps: caps.video,
                    light_video_bps: light_video,
                });
            }
        }
    }

    /// Which version each of ours gets when there are two. The other relays
    /// say it of their members.
    fn share_versions(&self, members: &[Member], all: &mut [Elsewhere], talking: u32) {
        let voice = |m: &Elsewhere| Takes {
            bps: m.budget / (talking - u32::from(m.talking)).max(1),
            light: m.light_voice,
        };
        let video = |m: &Elsewhere| Takes {
            bps: m.video.unwrap_or(0),
            light: m.light_video,
        };
        let full_voice = split(all.iter().map(voice), 2 * MAX_WIRE);
        let looks = |m: &Elsewhere| m.video > Some(SOUND_ONLY);
        let looking = all.iter().filter(|m| looks(m));
        let full_video = split(looking.map(video), self.most_video());
        for (m, of) in members.iter().zip(all) {
            of.light_voice = voice(of).gets_light(full_voice);
            if looks(of) {
                of.light_video = video(of).gets_light(full_video);
            }
            let p = &m.pace;
            p.light_voice.store(of.light_voice, Ordering::Relaxed);
            if p.light_video.swap(of.light_video, Ordering::Relaxed) != of.light_video {
                // a screen that is still sends it nothing that would show it
                let _ = m.tx.try_send(ServerMsg::VideoVersion {
                    room: self.id,
                    light: of.light_video,
                });
            }
        }
    }

    fn broadcast_peers(&self) {
        let members = self.members.read();
        let peers = ids(&members, &self.remote.read());
        for m in members.iter() {
            let _ = m.tx.try_send(ServerMsg::RoomPeers {
                room: self.id,
                peers: peers.clone(),
            });
        }
    }
}

/// Whoever knows a room may join it several times. If a network has more than
/// half of the places, its last member leaves it to `new`, who comes from
/// elsewhere.
fn make_place(members: &mut Vec<Member>, new: &Member, most: usize) -> bool {
    let of = |network| members.iter().filter(|m| m.network == network).count();
    let crowd = |m: &&Member| m.network != new.network && of(m.network) > most / 2;
    let last = members.iter().filter(crowd).max_by_key(|m| m.conn_id);
    let Some(last) = last.map(|m| m.conn_id) else {
        return false;
    };
    for m in members.extract_if(.., |m| m.conn_id == last) {
        let (req, code) = (0, ErrorCode::RoomFull);
        let _ = m.tx.try_send(ServerMsg::Error { req, code });
    }
    true
}

pub struct Rooms {
    rooms: Mutex<HashMap<RoomId, Arc<Room>>>,
    pub limits: RwLock<Calls>,
}

impl Rooms {
    pub fn new(limits: Calls) -> Self {
        Self {
            rooms: Mutex::default(),
            limits: RwLock::new(limits),
        }
    }

    /// Rooms with members connected here, and those members all together.
    pub fn counts(&self) -> (usize, usize) {
        let rooms = self.rooms.lock();
        let members = rooms.values().map(|r| r.members.read().len());
        let ours: Vec<usize> = members.filter(|&n| n > 0).collect();
        (ours.len(), ours.iter().sum())
    }

    /// Those members, and how many of them lose much of what is sent to them.
    pub fn listeners(&self) -> Late {
        let mut listeners = Late::default();
        for r in self.all() {
            for m in r.members.read().iter() {
                listeners.all += 1;
                listeners.late += u64::from(m.rate.lock().loss.pct() >= LOSSY);
            }
        }
        listeners
    }

    fn all(&self) -> Vec<Arc<Room>> {
        self.rooms.lock().values().cloned().collect()
    }

    /// Rate control tick for every call in progress. `tell` gets what
    /// changed for the other relays with members in the room.
    pub fn adapt_rates(&self, tell: impl Fn(&Room, Vec<Elsewhere>)) {
        let video = self.limits.read().video_bps();
        for r in self.all() {
            r.most_video.store(video, Ordering::Relaxed);
            r.adapt_rates();
            if let Some(news) = r.news() {
                tell(&r, news);
            }
        }
    }

    pub fn get(&self, id: &RoomId) -> Option<Arc<Room>> {
        self.rooms.lock().get(id).cloned()
    }

    /// Our members of every room that has some, for a relay that links up.
    pub fn ours(&self) -> Vec<(RoomId, Vec<Elsewhere>)> {
        let all = self.all().into_iter().map(|r| (r.id, r.ours()));
        all.filter(|(_, m)| !m.is_empty()).collect()
    }

    /// Relay `node` says which of its members are in room `id`. Returns
    /// whether one of ours lost its seat, to tell the other relays.
    pub fn set_remote(&self, me: usize, node: usize, id: RoomId, members: Vec<Elsewhere>) -> bool {
        let room = {
            let mut rooms = self.rooms.lock();
            if members.is_empty() && !rooms.contains_key(&id) {
                return false;
            }
            let room = rooms.entry(id).or_insert_with(|| Arc::new(Room::new(id)));
            room.clone()
        };
        let lost = room.set_remote(me, node, members);
        self.forget_empty(&room);
        lost
    }

    /// The link to relay `node` is down: its members are out of reach.
    pub fn drop_relay(&self, me: usize, node: usize) {
        for r in self.all() {
            r.set_remote(me, node, Vec::new());
            self.forget_empty(&r);
        }
    }

    fn forget_empty(&self, room: &Arc<Room>) {
        let mut rooms = self.rooms.lock();
        if rooms
            .get(&room.id)
            .is_some_and(|r| Arc::ptr_eq(r, room) && r.is_empty())
        {
            rooms.remove(&room.id);
        }
    }

    pub fn join(&self, id: RoomId, mut member: Member) -> Option<Arc<Room>> {
        let most = self.limits.read().max_people;
        let room = {
            let mut rooms = self.rooms.lock();
            let room = rooms
                .entry(id)
                .or_insert_with(|| Arc::new(Room::new(id)))
                .clone();
            {
                let mut members = room.members.write();
                let mut remote = room.remote.write();
                members.retain(|m| m.seat != member.seat);
                for r in remote.iter_mut() {
                    // whatever the clock of the other relay says
                    let old = r.members.iter().filter(|m| m.seat == member.seat);
                    let after = old.map(|m| m.joined + 1).max();
                    member.joined = member.joined.max(after.unwrap_or(0));
                    r.members.retain(|m| m.seat != member.seat);
                }
                remote.retain(|r| !r.members.is_empty());
                let theirs: usize = remote.iter().map(|r| r.members.len()).sum();
                if members.len() + theirs >= most && !make_place(&mut members, &member, most) {
                    return None;
                }
                members.push(member);
            }
            room
        };
        room.broadcast_peers();
        Some(room)
    }

    pub fn leave(&self, room: &Arc<Room>, conn_id: u64) {
        let empty = {
            let mut members = room.members.write();
            members.retain(|m| m.conn_id != conn_id);
            members.is_empty()
        };
        if empty {
            self.forget_empty(room);
        } else {
            room.broadcast_peers();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::downlink::{MAX_VIDEOS, MIN_QUEUE, QUEUE_MS};
    use super::*;
    use crate::outbox::Waiting;
    use hearth_proto::MAX_ROOM_SIZE;
    use hearth_proto::media::kind_byte;
    use std::time::Duration;

    fn rooms() -> Rooms {
        Rooms::new(crate::Config::default().calls)
    }

    fn network(n: u8) -> Network {
        std::net::IpAddr::from([127, 0, 0, n]).into()
    }

    /// A member over an in-memory TLS/TCP session, the peer's end of that
    /// session, and what the relay sends it on its control channel.
    fn member(conn_id: u64) -> (Member, hearth_proto::tcp::TcpSession, Waiting) {
        let (a, b) = tokio::io::duplex(1 << 20);
        let idle = Duration::from_secs(60);
        let (relay_end, ..) = hearth_proto::tcp::start(a, 1 << 20, idle);
        let (peer_end, ..) = hearth_proto::tcp::start(b, 1 << 20, idle);
        let (tx, rx) = crate::outbox::sized(64, crate::limits::OUTBOX_BYTES);
        let m = Member {
            conn_id,
            network: network(conn_id as u8),
            id: [conn_id as u8; 32],
            seat: [conn_id as u8; 16],
            conn: crate::wire::Wire::Tcp(relay_end),
            tx,
            pace: Pace::default(),
            rate: Mutex::new(DownlinkRate::default()),
            joined: 0,
        };
        (m, peer_end, rx)
    }

    fn room(members: Vec<Member>) -> Room {
        let r = Room::new([9; 16]);
        *r.members.write() = members;
        r
    }

    /// The caps sent so far, newest last.
    fn caps(rx: &mut Waiting) -> Vec<u32> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|m| match m {
                ServerMsg::RateCap { bps, .. } => Some(bps),
                _ => None,
            })
            .collect()
    }

    /// The same, with those for the light version.
    fn voices(rx: &mut Waiting) -> Vec<(u32, Option<u32>)> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|m| match m {
                ServerMsg::RateCap { bps, light, .. } => Some((bps, light.map(|l| l.bps))),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn one_member_sends_as_much_video_as_the_operator_lets_them() {
        let rooms = rooms();
        let (m, ..) = member(1);
        let room = rooms.join([9; 16], m).unwrap();
        assert_eq!(room.most_video(), MAX_VIDEO);
        rooms.limits.write().video_rate = 100_000;
        rooms.adapt_rates(|_, _| ());
        assert_eq!(room.most_video(), 800_000);
    }

    #[test]
    fn a_reported_budget_holds_for_ten_seconds() {
        let t0 = Instant::now();
        let mut r = DownlinkRate::default();
        assert_eq!(r.budget(t0, false), u32::MAX);
        r.reported = Some((30_000, t0));
        assert_eq!(r.budget(t0, false), 30_000);
        assert_eq!(r.budget(t0 + Duration::from_millis(9_999), false), 30_000);
        assert_eq!(r.budget(t0 + Duration::from_secs(10), false), u32::MAX);
    }

    #[test]
    fn voices_come_before_videos() {
        let t0 = Instant::now();
        let takes = |bps, voices| {
            let r = DownlinkRate {
                reported: Some((bps, t0)),
                ..DownlinkRate::default()
            };
            (r.budget(t0, true), r.video_budget(t0, voices))
        };
        assert_eq!(takes(60_000, 1), (60_000, 0));
        // a video is not shut out by a second voice
        assert_eq!(takes(MAX_WIRE + 200_000, 2), (MAX_WIRE, 200_000));
        // room for both voices as they are, then the video has the rest
        let large = 8 * MAX_WIRE;
        assert_eq!(takes(large, 0), (2 * MAX_WIRE, 7 * MAX_WIRE));
        assert_eq!(takes(large, 2), (2 * MAX_WIRE, 6 * MAX_WIRE));
        assert_eq!(takes(large, 5), (2 * MAX_WIRE, 6 * MAX_WIRE));
        let none = DownlinkRate::default();
        assert_eq!(none.video_budget(t0, 9), super::downlink::MAX_VIDEOS);
    }

    #[test]
    fn an_open_microphone_is_not_someone_who_talks() {
        let p = Pace::default();
        let talked = |ms| {
            p.voice(ms);
            p.talked_ms.load(Ordering::Relaxed)
        };
        // silence: two packets, 400 ms apart
        for ms in [1000, 1020, 1420, 1440, 1840, 1860] {
            assert_eq!(talked(ms), 0);
        }
        assert_eq!(talked(1880), 1880);
        // the longest packets, 120 ms, and one of them late
        assert_eq!(talked(2080), 2080);
        assert_eq!(talked(2281), 2080);
        assert_eq!(talked(2400), 2080);
        assert_eq!(talked(2520), 2520);
    }

    #[tokio::test]
    async fn those_who_lose_much_are_counted() {
        let rooms = Rooms::new(crate::Config::default().calls);
        let (a, ..) = member(1);
        let (b, ..) = member(2);
        let (c, ..) = member(3);
        for (m, lost) in [(&a, 9), (&b, 10), (&c, 50)] {
            m.rate.lock().loss.add(100, lost);
        }
        let room = Arc::new(room(vec![a, b, c]));
        rooms.rooms.lock().insert(room.id, room);
        assert_eq!(rooms.listeners(), Late { late: 2, all: 3 });
    }

    #[test]
    fn the_queue_holds_150_ms_at_the_measured_rate() {
        assert_eq!((QUEUE_MS, MIN_QUEUE), (150, 1500));
        let p = Pace::default();
        // nothing measured yet: 16 kB/s, so 2 400 bytes
        assert!(p.admit(false, 0, 2400, 0));
        assert!(!p.admit(false, 1, 2400, 0));
        assert_eq!(p.dropped.load(Ordering::Relaxed), 1);
        // 50 000 bytes offered in the first second (admitted or not): the
        // rate, measured over the full window, gives 7 500 bytes
        assert!(!p.admit(false, 0, 50_000 - 2 * 2400 - 100, 999));
        assert!(p.admit(false, 7400, 100, 1000));
        assert_eq!(p.rate.load(Ordering::Relaxed), 50_000);
        assert!(!p.admit(false, 7401, 100, 1000));
        // too early in the next window to tell (under 200 ms): the last rate
        assert!(!p.admit(false, 1 << 30, 60_000, 1199));
        assert!(p.admit(false, 7400, 100, 1199));
        assert!(!p.admit(false, 7401, 100, 1199));
        // later in it, the current window's rate when it is higher: here
        // 100 000 bytes in 500 ms, 200 000 B/s, a 30 000-byte budget
        assert!(!p.admit(false, 1 << 30, 99_000 - 60_300, 1500));
        assert!(p.admit(false, 29_000, 1000, 1500));
        assert!(!p.admit(false, 29_500, 1000, 1500)); // 202 000 B/s: 30 300 bytes
        // a slow member: never under a few packets
        let p = Pace::default();
        p.rate.store(1, Ordering::Relaxed);
        assert!(p.admit(false, 1000, 500, 0));
        assert!(!p.admit(false, 1001, 500, 0));
    }

    #[test]
    fn video_leaves_half_of_the_queue_to_voice() {
        let p = Pace::default();
        // 50 000 B/s: a queue of 7 500 bytes
        p.rate.store(50_000, Ordering::Relaxed);
        assert!(p.admit(true, 2750, 1000, 0));
        assert!(!p.admit(true, 2751, 1000, 0));
        assert!(p.admit(false, 6500, 1000, 0));
        // but a packet at least
        p.rate.store(1, Ordering::Relaxed);
        assert!(p.admit(true, 400, 1100, 0));
    }

    /// The video caps sent so far, newest last.
    fn video_caps(rx: &mut Waiting) -> Vec<u32> {
        video_versions(rx).into_iter().map(|(bps, _)| bps).collect()
    }

    /// The same, with those for the light version.
    fn video_versions(rx: &mut Waiting) -> Vec<(u32, Option<u32>)> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|m| match m {
                ServerMsg::RateCap {
                    video_bps,
                    light_video_bps,
                    ..
                } => Some((video_bps, light_video_bps)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn who_sent_nothing_is_not_at_it_even_as_the_relay_starts() {
        assert!(now_ms() - Pace::default().talked_ms.into_inner() >= RECENT_MS);
    }

    #[tokio::test]
    async fn videos_share_what_voice_leaves_of_a_downlink() {
        let (a, _pa, mut ra) = member(1);
        let (b, _pb, mut rb) = member(2);
        let (c, _pc, mut rc) = member(3);
        let r = room(vec![a, b, c]);
        let t = Instant::now();
        let limit = |who: usize, bps: u32| {
            r.members.read()[who].rate.lock().reported = Some((bps, t));
        };
        // two show something: without a limit, there is room for both
        for m in &r.members.read()[..2] {
            m.pace.showed_ms.store(9_500, Ordering::Relaxed);
        }
        r.adapt_rates_at(t, 10_000);
        assert!(video_caps(&mut ra).is_empty(), "no limit, as at first");
        for m in &r.members.read()[..2] {
            m.pace.showed_ms.store(9_000, Ordering::Relaxed); // a second ago
        }
        // C can take 600 kb/s of video, all for A
        limit(2, MAX_WIRE + 600_000);
        r.adapt_rates_at(t, 10_000);
        // what is left of the most that one sends goes to the others
        let both = (MAX_VIDEO - 600_000, Some(600_000));
        assert_eq!(video_versions(&mut ra), [both]);
        assert_eq!(video_versions(&mut rb), [both]);
        assert!(video_caps(&mut rc).is_empty(), "its own downlink");
        // a change too small to tell
        limit(2, MAX_WIRE + 619_999);
        r.adapt_rates_at(t, 10_000);
        assert!(video_caps(&mut ra).is_empty());
        // B shows something too: half each
        limit(2, MAX_WIRE + 600_000);
        for m in &r.members.read()[..2] {
            m.pace.showed_ms.store(9_500, Ordering::Relaxed);
        }
        r.adapt_rates_at(t, 10_000);
        let both = (MAX_VIDEO - 300_000, Some(300_000));
        assert_eq!(video_versions(&mut ra), [both]);
        // the last step to no limit is always told
        limit(2, MAX_WIRE + 2 * MAX_VIDEO - 2);
        r.adapt_rates_at(t, 10_000);
        assert_eq!(video_versions(&mut ra), [(MAX_VIDEO - 1, None)]);
        limit(2, MAX_WIRE + 2 * MAX_VIDEO);
        r.adapt_rates_at(t, 10_000);
        assert_eq!(video_caps(&mut ra), vec![MAX_VIDEO]);
        // alone, there is nobody to hold back for
        let (d, _pd, mut rd) = member(4);
        room(vec![d]).adapt_rates_at(t, 10_000);
        assert!(video_caps(&mut rd).is_empty());
        // voice is not held back by any of this
        assert!(
            r.members
                .read()
                .iter()
                .all(|m| m.rate.lock().sent.voice.bps == MAX_WIRE)
        );
    }

    #[tokio::test]
    async fn a_member_without_room_for_video_gets_none_and_holds_nobody_back() {
        let (a, _pa, mut ra) = member(1);
        let (b, pb, _rb) = member(2);
        let (c, pc, _rc) = member(3);
        let r = room(vec![a, b, c]);
        let t = Instant::now();
        let limit = |who: usize, bps: u32| {
            r.members.read()[who].rate.lock().reported = Some((bps, t));
            r.adapt_rates_at(t, 10_000);
        };
        limit(1, MAX_WIRE + MIN_VIDEO);
        let both = (MAX_VIDEO - MIN_VIDEO, Some(MIN_VIDEO));
        assert_eq!(video_versions(&mut ra), [both], "just enough");
        limit(1, MAX_WIRE + MIN_VIDEO - 1);
        assert_eq!(video_caps(&mut ra), vec![MAX_VIDEO], "C alone counts");
        let video = Bytes::from_static(&[MediaKind::Video as u8; 40]);
        let control = Bytes::from_static(&[MediaKind::Control as u8; 40]);
        let sound = Bytes::from_static(&[MediaKind::Sound as u8; 40]);
        assert_eq!(r.forward(1, video), (1, 0));
        assert_eq!(r.forward(1, sound), (1, 0));
        assert_eq!(
            r.members.read()[0].pace.talked_ms.load(Ordering::Relaxed),
            0
        );
        assert_eq!(r.forward(1, control.clone()), (2, 0));
        for (p, kinds) in [(&pb, vec![3]), (&pc, vec![2, 4, 3])] {
            for kind in kinds {
                let d = p.recv_datagram().await.unwrap();
                assert_eq!(hearth_proto::media::unstamp(&d).unwrap().1[0], kind);
            }
        }
        // again only once there is some margin
        limit(1, MAX_WIRE + 149_999);
        assert_eq!(r.forward(1, control).0, 2);
        assert!(video_caps(&mut ra).is_empty());
        limit(1, MAX_WIRE + 150_000);
        assert_eq!(
            video_versions(&mut ra),
            [(MAX_VIDEO - 150_000, Some(150_000))]
        );
        // nobody can: the sender stops
        limit(1, 40_000);
        limit(2, 40_000);
        assert_eq!(video_caps(&mut ra).last(), Some(&0));
    }

    #[tokio::test]
    async fn who_looks_away_gets_the_sound_only_and_holds_nobody_back() {
        let (a, _pa, mut ra) = member(1);
        let (b, _pb, _rb) = member(2);
        let (c, _pc, _rc) = member(3);
        let r = room(vec![a, b, c]);
        let packet = |kind: MediaKind| Bytes::from(vec![kind as u8; 40]);
        let gets = |kind| r.forward(1, packet(kind)).0;
        r.set_watching(2, false);
        assert!(video_caps(&mut ra).is_empty(), "C still looks");
        assert_eq!(gets(MediaKind::Video), 1);
        assert_eq!(gets(MediaKind::Sound), 2);
        assert_eq!(gets(MediaKind::Control), 2);
        assert_eq!(gets(MediaKind::Voice), 2);
        assert_eq!(r.ours()[1].video, Some(SOUND_ONLY), "for the other relays");
        // nobody looks: the sender makes no picture
        r.set_watching(3, false);
        assert_eq!(video_caps(&mut ra), vec![SOUND_ONLY]);
        assert_eq!(gets(MediaKind::Video), 0);
        r.set_watching(9, true);
        assert!(video_caps(&mut ra).is_empty(), "nobody has this number");
        // one is back
        r.set_watching(2, true);
        assert_eq!(video_caps(&mut ra), vec![MAX_VIDEO]);
        assert_eq!(gets(MediaKind::Video), 1);
        // no room for the sound either
        r.set_watching(2, false);
        for who in 1..3 {
            r.members.read()[who].rate.lock().reported =
                Some((MAX_WIRE + SOUND_ONLY - 1, Instant::now()));
        }
        r.adapt_rates_at(Instant::now(), 10_000);
        assert_eq!(video_caps(&mut ra).last(), Some(&0));
        assert_eq!(gets(MediaKind::Sound), 0);
    }

    #[tokio::test]
    async fn media_goes_to_the_others_and_marks_the_talker() {
        // the relay's clock has run a little
        let _ = now_ms();
        std::thread::sleep(Duration::from_millis(2));
        let (a, _pa, _) = member(1);
        let (b, pb, _) = member(2);
        let (c, pc, _) = member(3);
        let r = room(vec![a, b, c]);
        let voice = Bytes::from_static(&[MediaKind::Voice as u8, 7, 7]);
        for _ in 0..3 {
            assert_eq!(r.forward(1, voice.clone()), (2, 0));
        }
        for p in [&pb, &pc] {
            for _ in 0..3 {
                let d = tokio::time::timeout(Duration::from_secs(5), p.recv_datagram());
                let d = d.await.unwrap().unwrap();
                assert_eq!(hearth_proto::media::unstamp(&d).unwrap().1, voice);
            }
        }
        {
            let members = r.members.read();
            assert!(members[0].pace.talked_ms.load(Ordering::Relaxed) > 0);
            assert_eq!(members[1].pace.talked_ms.load(Ordering::Relaxed), 0);
            // more than a member's queue budget is dropped for that member only
            members[2].pace.rate.store(1_000_000, Ordering::Relaxed);
        }
        assert_eq!(r.forward(2, Bytes::from(vec![0u8; 3000])), (1, 1));
        let d = tokio::time::timeout(Duration::from_secs(5), pc.recv_datagram()).await;
        assert_eq!(d.unwrap().unwrap().len(), 3004);
    }

    #[tokio::test]
    async fn senders_are_capped_by_what_the_others_can_take() {
        const { assert!(MIN_WIRE < 25_000 && 50_000 < MAX_WIRE && MIN_WIRE < MAX_WIRE / 2) };
        let (a, _pa, mut ra) = member(1);
        let (b, _pb, mut rb) = member(2);
        let (c, _pc, mut rc) = member(3);
        let r = room(vec![a, b, c]);
        let t = Instant::now();
        let now = 10_000;
        {
            let m = r.members.read();
            // B's downlink takes 50 kb/s; A talks, C stopped a second ago
            m[1].rate.lock().reported = Some((50_000, t));
            m[0].pace.talked_ms.store(now - 500, Ordering::Relaxed);
            m[2].pace.talked_ms.store(now - 1000, Ordering::Relaxed);
        }
        r.adapt_rates_at(t, now);
        // A: what B takes, A being its only talker, and what C takes
        assert_eq!(voices(&mut ra), [(MAX_WIRE, Some(50_000))]);
        // B: nothing limits A's and C's downlinks, whoever talks
        assert!(caps(&mut rb).is_empty());
        // C: B's downlink, shared by C and A, which has its own for it alone
        assert_eq!(voices(&mut rc), [(MAX_WIRE, Some(25_000))]);
        // the same again: no message
        r.adapt_rates_at(t, now);
        assert!(caps(&mut ra).is_empty() && caps(&mut rb).is_empty() && caps(&mut rc).is_empty());
        // C talks again: B's 50 kb/s is shared by A and C
        r.members.read()[2]
            .pace
            .talked_ms
            .store(now - 999, Ordering::Relaxed);
        r.adapt_rates_at(t, now);
        assert_eq!(voices(&mut ra), [(MAX_WIRE, Some(25_000))]);
        // B's report expires and nobody talks: no cap any more
        r.adapt_rates_at(t + Duration::from_secs(10), now + 5000);
        assert_eq!(voices(&mut ra), [(MAX_WIRE, None)]);
        assert_eq!(voices(&mut rc), [(MAX_WIRE, None)]);
    }

    #[tokio::test]
    async fn voice_leaves_room_for_a_video_only_when_someone_else_shows_one() {
        let (a, _pa, _) = member(1);
        let (b, _pb, _) = member(2);
        let r = room(vec![a, b]);
        let (t, now) = (Instant::now(), 10_000);
        let bps = 2 * MAX_WIRE;
        r.members.read()[0].rate.lock().reported = Some((bps, t));
        let budget = || ours_at(&r.members.read(), &[], t, now)[0].budget;
        let shows = |i: usize, ms| {
            r.members.read()[i]
                .pace
                .showed_ms
                .store(ms, Ordering::Relaxed);
        };
        assert_eq!(budget(), bps, "nobody shows anything");
        shows(0, now);
        assert_eq!(budget(), bps, "its own video does not come to it");
        shows(1, now);
        assert_eq!(budget(), MAX_WIRE);
        shows(0, 0);
        assert_eq!(budget(), MAX_WIRE);
        r.members.read()[0].rate.lock().video = None;
        assert_eq!(budget(), bps, "it gets no video");
    }

    #[tokio::test]
    async fn who_talks_does_not_hear_themselves() {
        let (a, _pa, mut ra) = member(1);
        let (b, _pb, mut rb) = member(2);
        let (c, _pc, _rc) = member(3);
        let r = room(vec![a, b, c]);
        let (t, now) = (Instant::now(), 10_000);
        let bps = 8 * MAX_WIRE;
        {
            let m = r.members.read();
            m[1].rate.lock().reported = Some((bps, t));
            for m in [&m[0], &m[2]] {
                m.pace.talked_ms.store(now, Ordering::Relaxed);
            }
            m[0].pace.showed_ms.store(now, Ordering::Relaxed);
        }
        r.adapt_rates_at(t, now);
        // B hears two voices beside the video
        assert_eq!(r.ours()[1].video, Some(bps - 2 * MAX_WIRE));
        r.members.read()[1]
            .pace
            .talked_ms
            .store(now, Ordering::Relaxed);
        r.adapt_rates_at(t, now);
        assert_eq!(r.ours()[1].video, Some(bps - 2 * MAX_WIRE));
        // B and A talk, and B's downlink has room for a voice and a half: A's
        // alone comes there, whole, and there is no light one
        caps(&mut ra);
        caps(&mut rb);
        {
            let m = r.members.read();
            m[1].rate.lock().reported = Some((MAX_WIRE / 2 * 3, t));
            m[0].pace.showed_ms.store(0, Ordering::Relaxed);
            m[2].pace.talked_ms.store(0, Ordering::Relaxed);
        }
        r.adapt_rates_at(t, now);
        assert!(!r.ours()[1].light_voice);
        // both talkers come, and the light one fits
        r.members.read()[2]
            .pace
            .talked_ms
            .store(now, Ordering::Relaxed);
        r.members.read()[1].rate.lock().reported = Some((MAX_WIRE + 1, t));
        r.adapt_rates_at(t, now);
        assert!(r.ours()[1].light_voice);
    }

    #[tokio::test]
    async fn a_member_is_told_once_which_video_it_gets() {
        let (a, _pa, _ra) = member(1);
        let (b, _pb, mut rb) = member(2);
        let (c, _pc, mut rc) = member(3);
        let r = room(vec![a, b, c]);
        let t = Instant::now();
        let mut told = |bps| {
            r.members.read()[1].rate.lock().reported = Some((bps, t));
            r.adapt_rates_at(t, 10_000);
            let of = |rx: &mut Waiting| {
                let all = std::iter::from_fn(|| rx.try_recv().ok());
                let all = all.filter_map(|m| match m {
                    ServerMsg::VideoVersion { light, .. } => Some(light),
                    _ => None,
                });
                all.collect::<Vec<_>>()
            };
            (of(&mut rb), of(&mut rc))
        };
        assert_eq!(told(MAX_WIRE), (vec![], vec![]));
        assert_eq!(told(MAX_WIRE + 200_000), (vec![true], vec![]));
        assert_eq!(told(MAX_WIRE + 200_000), (vec![], vec![]));
        assert_eq!(told(MAX_WIRE), (vec![false], vec![]));
    }

    #[tokio::test]
    async fn one_version_of_a_voice_marks_the_talker() {
        let talks = |kind, version| {
            let (a, _pa, _) = member(1);
            let r = room(vec![a]);
            let mut packet = vec![0; 40];
            packet[0] = kind_byte(kind, version);
            for _ in 0..3 {
                r.forward(1, packet.clone().into());
            }
            let members = r.members.read();
            members[0].pace.talked_ms.load(Ordering::Relaxed) > 0
        };
        assert!(talks(MediaKind::Voice, Version::Only));
        assert!(talks(MediaKind::Voice, Version::Full));
        assert!(!talks(MediaKind::Voice, Version::Light));
        assert!(!talks(MediaKind::Control, Version::Only));
    }

    #[tokio::test]
    async fn each_gets_the_version_its_downlink_has_room_for() {
        let (a, _pa, mut ra) = member(1);
        let (b, pb, _rb) = member(2);
        let (c, pc, _rc) = member(3);
        let r = room(vec![a, b, c]);
        let t = Instant::now();
        let limit = |bps: u32| {
            r.members.read()[1].rate.lock().reported = Some((bps, t));
            r.adapt_rates_at(t, 10_000);
        };
        let gets = |kind, version| {
            let mut packet = vec![0; 40];
            packet[0] = kind_byte(kind, version);
            r.forward(1, packet.into()).0
        };
        let heard = async |p: &hearth_proto::tcp::TcpSession, n: usize| {
            let mut kinds = vec![];
            for _ in 0..n {
                let d = p.recv_datagram().await.unwrap();
                kinds.push(hearth_proto::media::unstamp(&d).unwrap().1[0]);
            }
            kinds
        };
        use MediaKind::{Sound, Video, Voice};
        // room for a light video beside the voice, which is not limited
        limit(MAX_WIRE + 200_000);
        let sent = |rx: &mut Waiting| std::iter::from_fn(|| rx.try_recv().ok()).last();
        let Some(ServerMsg::RateCap {
            bps,
            light,
            video_bps,
            light_video_bps,
            ..
        }) = sent(&mut ra)
        else {
            panic!()
        };
        assert_eq!((bps, light), (MAX_WIRE, None));
        assert_eq!(light_video_bps, Some(200_000));
        assert_eq!(video_bps, MAX_VIDEO - 200_000);
        for kind in [Video, Sound] {
            assert_eq!(gets(kind, Version::Only), 2);
            assert_eq!(gets(kind, Version::Full), 1);
            assert_eq!(gets(kind, Version::Light), 1);
        }
        assert_eq!(gets(Voice, Version::Full), 2, "nobody needs the light one");
        assert_eq!(gets(Voice, Version::Light), 0);
        assert_eq!(heard(&pb, 5).await, [0x02, 0x22, 0x04, 0x24, 0x11]);
        assert_eq!(heard(&pc, 5).await, [0x02, 0x12, 0x04, 0x14, 0x11]);
        // no room for any video, and little for the voice
        limit(20_000);
        assert_eq!(voices(&mut ra), [(MAX_WIRE, Some(20_000))]);
        assert_eq!(gets(Video, Version::Light), 0);
        assert_eq!(gets(Voice, Version::Full), 1);
        assert_eq!(gets(Voice, Version::Light), 1);
        assert_eq!(heard(&pb, 1).await, [0x21]);
        assert_eq!(heard(&pc, 1).await, [0x11]);
        // the other relays know which it gets
        let ours = r.ours();
        assert!(ours[1].light_voice && !ours[2].light_voice);
        // it takes as much as the others again
        limit(MAX_WIRE);
        assert_eq!(voices(&mut ra), [(MAX_WIRE, None)]);
        assert_eq!(gets(Voice, Version::Light), 0);
    }

    #[tokio::test]
    async fn who_hears_a_screen_without_looking_gets_the_sound_that_fits() {
        let (a, ..) = member(1);
        let (b, ..) = member(2);
        let (c, ..) = member(3);
        let r = room(vec![a, b, c]);
        r.set_watching(2, false);
        let light = |bps| {
            r.set_downlink(2, bps);
            r.ours()[1].light_video
        };
        assert!(light(MAX_WIRE + MIN_VIDEO - 1));
        assert!(!light(MAX_WIRE + MIN_VIDEO));
        assert!(!light(MAX_WIRE));
    }

    #[tokio::test]
    async fn only_real_changes_are_sent() {
        let (a, _pa, mut ra) = member(1);
        let (b, _pb, _rb) = member(2);
        let r = room(vec![a, b]);
        let t = Instant::now();
        let report = |bps| r.members.read()[1].rate.lock().reported = Some((bps, t));
        // just under the maximum: sent, it is a cap at all
        report(MAX_WIRE - 1000);
        r.adapt_rates_at(t, 0);
        assert_eq!(caps(&mut ra), vec![MAX_WIRE - 1000]);
        // under 2 kb/s of change: not worth a message
        report(MAX_WIRE - 2999);
        r.adapt_rates_at(t, 0);
        assert!(caps(&mut ra).is_empty());
        report(MAX_WIRE - 3000);
        r.adapt_rates_at(t, 0);
        assert_eq!(caps(&mut ra), vec![MAX_WIRE - 3000]);
        // back to the maximum: always sent, it lifts the cap
        report(MAX_WIRE - 1500);
        r.adapt_rates_at(t, 0);
        assert!(caps(&mut ra).is_empty());
        report(MAX_WIRE);
        r.adapt_rates_at(t, 0);
        assert_eq!(caps(&mut ra), vec![MAX_WIRE]);
    }

    /// The losses sent so far, newest last.
    fn losses(rx: &mut Waiting) -> Vec<u8> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|m| match m {
                ServerMsg::RateCap { loss_pct, .. } => Some(loss_pct),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn senders_learn_the_worst_loss_on_the_others_downlinks() {
        let (a, _pa, mut ra) = member(1);
        let (b, _pb, mut rb) = member(2);
        let (c, _pc, mut rc) = member(3);
        let r = room(vec![a, b, c]);
        let t = Instant::now();
        // nobody talks, so no cap: only the losses make messages
        // the relay's counters on B's and C's connections
        let measure = |i: usize, counters| r.members.read()[i].rate.lock().measure(counters);
        measure(1, (1000, 100));
        measure(2, (1000, 0));
        // B then loses 10 of 100 packets: 10 %, a first window counting in full
        measure(1, (1100, 110));
        r.adapt_rates_at(t, 10_000);
        assert_eq!(losses(&mut ra), vec![10]);
        assert!(losses(&mut rb).is_empty()); // what B loses is not B's business
        assert_eq!(losses(&mut rc), vec![10]);
        // under 3 points of change: not worth a message
        measure(1, (1200, 117)); // 7 %: 0.1 * 0.7 + 0.3 * 0.07 = 9 %
        r.adapt_rates_at(t, 10_000);
        assert!(losses(&mut ra).is_empty());
        // C loses half: the worst counts
        measure(2, (1100, 50));
        r.adapt_rates_at(t, 10_000);
        assert_eq!(losses(&mut ra), vec![50]);
        assert_eq!(losses(&mut rb), vec![50]);
        assert!(losses(&mut rc).is_empty()); // B's 9 %, 10 % sent already
        // under 20 packets: no new average yet
        measure(2, (1119, 50));
        r.adapt_rates_at(t, 10_000);
        assert!(losses(&mut ra).is_empty());
        // back to no loss: always sent
        for k in 1..40 {
            measure(1, (1200 + 100 * k, 117));
            measure(2, (1119 + 100 * k, 50));
        }
        r.adapt_rates_at(t, 10_000);
        assert_eq!(losses(&mut ra), vec![0]);
    }

    #[tokio::test]
    async fn rooms_count_members_and_apply_reports_at_once() {
        let rooms = rooms();
        assert_eq!(rooms.counts(), (0, 0));
        let (a, _pa, mut ra) = member(1);
        let (b, _pb, mut rb) = member(2);
        let (c, _pc, _rc) = member(3);
        let r = rooms.join([1; 16], a).unwrap();
        rooms.join([1; 16], b).unwrap();
        rooms.join([2; 16], c).unwrap();
        assert_eq!(rooms.counts(), (2, 3));
        // everyone learns who is in the room
        let peers = |rx: &mut Waiting| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(|m| match m {
                    ServerMsg::RoomPeers { peers, .. } => Some(peers.len()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(peers(&mut ra), vec![1, 2]);
        assert_eq!(peers(&mut rb), vec![2]);
        // B's report caps A now, not at the next tick
        r.set_downlink(2, 40_000);
        assert_eq!(caps(&mut ra), vec![40_000]);
        assert!(caps(&mut rb).is_empty());
        // reports are clamped to what a call can use
        r.set_downlink(2, 1);
        assert_eq!(caps(&mut ra), vec![MIN_WIRE]);
        // the periodic tick covers every room
        r.members.read()[1].rate.lock().reported = Some((30_000, Instant::now()));
        rooms.adapt_rates(|_, _| panic!("no other relay"));
        assert_eq!(caps(&mut ra), vec![30_000]);
        rooms.leave(&r, 1);
        assert_eq!(rooms.counts(), (2, 2));
        assert_eq!(peers(&mut rb), vec![1]);
        rooms.leave(&r, 2);
        assert_eq!(rooms.counts(), (1, 1));
    }

    #[test]
    fn the_media_clock_counts_milliseconds() {
        let a = now_ms();
        std::thread::sleep(Duration::from_millis(30));
        let b = now_ms();
        assert!((30..5_000).contains(&(b - a)), "{a} then {b}");
    }

    #[tokio::test]
    async fn leaving_removes_only_the_room_left() {
        let rooms = rooms();
        let (m, _p, _rx) = member(1);
        let old = rooms.join([1; 16], m).unwrap();
        // the id now names another room, empty for the moment
        let other = Arc::new(Room::new([1; 16]));
        rooms.rooms.lock().insert([1; 16], other.clone());
        rooms.leave(&old, 1);
        assert!(Arc::ptr_eq(&rooms.rooms.lock()[&[1; 16]], &other));
        rooms.leave(&other, 1);
        assert_eq!(rooms.counts(), (0, 0));
    }

    #[tokio::test]
    async fn rooms_are_bounded_and_rejoining_replaces() {
        let rooms = rooms();
        let mut keep = Vec::new();
        for i in 0..MAX_ROOM_SIZE as u64 {
            let (m, p, rx) = member(i + 1);
            assert!(rooms.join([1; 16], m).is_some());
            keep.push((p, rx));
        }
        let (extra, _p, _rx) = member(100);
        assert!(rooms.join([1; 16], extra).is_none());
        // the same seat on a new connection: its old place
        let (mut again, _p2, _rx2) = member(200);
        again.seat = [1; 16];
        let r = rooms.join([1; 16], again).unwrap();
        assert_eq!(rooms.counts(), (1, MAX_ROOM_SIZE));
        assert!(r.members.read().iter().any(|m| m.conn_id == 200));
        assert!(!r.members.read().iter().any(|m| m.conn_id == 1));
    }

    #[tokio::test]
    async fn calls_are_as_large_as_the_settings_say() {
        let rooms = rooms();
        *rooms.limits.write() = Calls {
            max_people: 3,
            video_rate: 50_000,
        };
        let mut keep = Vec::new();
        for i in 1..=3 {
            let (m, p, rx) = member(i);
            assert!(rooms.join(ROOM, m).is_some(), "{i}");
            keep.push((p, rx));
        }
        let (m, _p, _rx) = member(4);
        assert!(rooms.join(ROOM, m).is_none(), "full");
        rooms.adapt_rates(|_, _| {});
        let room = rooms.all().pop().unwrap();
        assert_eq!(room.most_video.load(Ordering::Relaxed), 400_000);
    }

    #[tokio::test]
    async fn a_network_that_takes_a_room_makes_place_for_others() {
        let rooms = rooms();
        let half = MAX_ROOM_SIZE as u64 / 2;
        let mut keep = Vec::new();
        let mut join = |conn_id, from| {
            let (mut m, peer, rx) = member(conn_id);
            m.network = network(from);
            keep.push((peer, rx));
            rooms.join([1; 16], m)
        };
        for i in 0..half - 1 {
            join(i + 1, 1).unwrap();
        }
        // one more than half of them
        for i in half - 1..2 * half {
            join(i + 1, 2).unwrap();
        }
        assert!(join(50, 2).is_none(), "not for one of its own");
        let r = join(51, 3).unwrap();
        let there = |id| r.members.read().iter().any(|m| m.conn_id == id);
        assert_eq!(r.members.read().len(), MAX_ROOM_SIZE);
        assert!(!there(2 * half) && there(2 * half - 1) && there(51));
        assert!(join(52, 3).is_none(), "half of them is no crowd");
        // who lost its place is not heard any more
        let packet = Bytes::from_static(&[0; 40]);
        assert_eq!(r.forward(2 * half, packet.clone()), (0, 0));
        assert_eq!(r.forward(51, packet).0, MAX_ROOM_SIZE as u64 - 1);
        // and knows
        let mut told = |id: u64| {
            let rx = &mut keep[id as usize - 1].1;
            std::iter::from_fn(|| rx.try_recv().ok()).any(|m| {
                let (req, code) = (0, ErrorCode::RoomFull);
                m == ServerMsg::Error { req, code }
            })
        };
        assert!(told(2 * half) && !told(2 * half - 1));
    }

    fn elsewhere(id: u8, seat: u8, joined: u64) -> Elsewhere {
        Elsewhere {
            id: [id; 32],
            seat: [seat; 16],
            joined,
            budget: MAX_WIRE,
            loss_pct: 0,
            talking: false,
            showing: false,
            video: Some(MAX_VIDEOS),
            light_voice: false,
            light_video: false,
        }
    }

    fn peers(rx: &mut Waiting) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|m| match m {
                ServerMsg::RoomPeers { peers, .. } => Some(peers.iter().map(|p| p[0]).collect()),
                _ => None,
            })
            .collect()
    }

    const ROOM: RoomId = [1; 16];

    #[tokio::test]
    async fn members_on_other_relays_are_in_the_room() {
        let rooms = rooms();
        // known before anyone joins here
        rooms.set_remote(0, 1, ROOM, vec![elsewhere(7, 7, 5)]);
        assert_eq!(rooms.counts(), (0, 0), "nobody of ours");
        assert!(rooms.ours().is_empty());
        let (a, pa, mut ra) = member(1);
        let r = rooms.join(ROOM, a).unwrap();
        assert_eq!(rooms.counts(), (1, 1));
        assert_eq!(peers(&mut ra), [[1, 7]]);
        assert_eq!(rooms.ours(), [(ROOM, r.ours())]);
        rooms.set_remote(0, 2, ROOM, vec![elsewhere(8, 8, 5)]);
        assert_eq!(peers(&mut ra), [[1, 7, 8]]);
        let mut to = vec![];
        r.each_relay(|n| to.push(n));
        assert_eq!(to, [1, 2]);
        // the same members again: nobody needs to hear of it
        rooms.set_remote(0, 2, ROOM, vec![elsewhere(8, 8, 5)]);
        assert!(peers(&mut ra).is_empty());
        // what they say reaches our member, timed by our clock
        assert_eq!(r.forward_remote(Bytes::from_static(b"opus")), (1, 0));
        let d = tokio::time::timeout(Duration::from_secs(5), pa.recv_datagram());
        let d = d.await.unwrap().unwrap();
        assert_eq!(hearth_proto::media::unstamp(&d).unwrap().1, b"opus");
        rooms.drop_relay(0, 1);
        assert_eq!(peers(&mut ra), [[1, 8]]);
        rooms.leave(&r, 1);
        assert!(rooms.get(&ROOM).is_some());
        rooms.set_remote(0, 2, ROOM, vec![]);
        assert!(rooms.get(&ROOM).is_none(), "empty everywhere");
        rooms.set_remote(0, 2, ROOM, vec![]);
        assert!(rooms.get(&ROOM).is_none());
    }

    #[tokio::test]
    async fn a_seat_is_whose_took_it_last() {
        let rooms = rooms();
        // seat 1 moves here from relay 1, whose clock is ahead of ours
        rooms.set_remote(0, 1, ROOM, vec![elsewhere(7, 1, 500)]);
        let (mut a, _pa, mut ra) = member(1);
        a.joined = 100;
        let r = rooms.join(ROOM, a).unwrap();
        assert_eq!(r.ours()[0].joined, 501);
        assert_eq!(peers(&mut ra), [[1]]);
        // relay 1 has not noticed yet
        assert!(!rooms.set_remote(0, 1, ROOM, vec![elsewhere(7, 1, 500)]));
        assert!(peers(&mut ra).is_empty());
        // of two other relays, the last one too
        rooms.set_remote(0, 1, ROOM, vec![elsewhere(8, 8, 10)]);
        rooms.set_remote(0, 2, ROOM, vec![elsewhere(9, 8, 11)]);
        assert_eq!(peers(&mut ra), [[1, 8], [1, 9]]);
        rooms.set_remote(0, 1, ROOM, vec![elsewhere(8, 8, 10)]);
        assert!(peers(&mut ra).is_empty());
        // at the same time: the relay with the highest number, on all of them
        let (b, _pb, _rb) = member(2);
        rooms.join(ROOM, b).unwrap();
        let tie = || vec![elsewhere(5, 2, 0)];
        assert!(!rooms.set_remote(3, 1, ROOM, tie()));
        assert!(rooms.set_remote(0, 1, ROOM, tie()), "ours lost it");
        assert_eq!(rooms.counts(), (1, 1));
    }

    #[tokio::test]
    async fn a_room_is_bounded_across_relays() {
        let rooms = rooms();
        let theirs = (0..MAX_ROOM_SIZE as u8 - 1).map(|i| elsewhere(i, i, 0));
        rooms.set_remote(0, 1, ROOM, theirs.collect());
        let (a, _pa, _ra) = member(100);
        assert!(rooms.join(ROOM, a).is_some());
        let (b, _pb, _rb) = member(101);
        assert!(rooms.join(ROOM, b).is_none());
    }

    #[tokio::test]
    async fn members_on_other_relays_count_for_the_rates() {
        let rooms = rooms();
        let (a, _pa, mut ra) = member(1);
        let r = rooms.join(ROOM, a).unwrap();
        let mut slow = elsewhere(7, 7, 0);
        (slow.budget, slow.loss_pct) = (50_000, 10);
        let mut talker = elsewhere(8, 8, 0);
        talker.talking = true;
        rooms.set_remote(0, 1, ROOM, vec![slow, talker]);
        let told = std::cell::RefCell::new(vec![]);
        let tick = || {
            rooms.adapt_rates(|r, ours| told.borrow_mut().push((r.id, ours)));
            told.take()
        };
        assert_eq!(tick(), [(ROOM, r.ours())]);
        let caps = std::iter::from_fn(|| ra.try_recv().ok()).filter_map(|m| match m {
            ServerMsg::RateCap { bps, loss_pct, .. } => Some((bps, loss_pct)),
            _ => None,
        });
        assert_eq!(caps.collect::<Vec<_>>(), [(25_000, 10)]);
        assert!(tick().is_empty(), "nothing new");
        r.set_downlink(1, 40_000);
        let news = tick();
        assert_eq!(news[0].1[0].budget, 40_000);
        rooms.drop_relay(0, 1);
        r.set_downlink(1, 60_000);
        assert!(tick().is_empty(), "nobody to tell");
    }

    #[tokio::test]
    async fn videos_cross_relays() {
        let rooms = rooms();
        let (a, pa, mut ra) = member(1);
        let r = rooms.join(ROOM, a).unwrap();
        let theirs = |showing, videos: [Option<u32>; 2]| {
            let mut all = vec![elsewhere(7, 7, 0), elsewhere(8, 8, 0)];
            for (m, v) in all.iter_mut().zip(videos) {
                (m.showing, m.video) = (showing, v);
            }
            rooms.set_remote(0, 1, ROOM, all);
            rooms.adapt_rates(|_, _| {});
        };
        // what their relay says of their downlinks is what counts
        theirs(false, [Some(900_000), Some(600_000)]);
        assert_eq!(video_caps(&mut ra), [600_000]);
        theirs(false, [Some(900_000), None]);
        assert_eq!(video_caps(&mut ra), [900_000], "the other gets none");
        theirs(false, [None, None]);
        assert_eq!(video_caps(&mut ra), [0]);
        // their videos share the downlink of ours, whose share we tell
        r.set_downlink(1, MAX_WIRE + 400_000);
        assert_eq!(r.ours()[0].video, Some(400_000));
        theirs(true, [None, None]);
        assert_eq!(r.ours()[0].video, Some(200_000));
        let video = Bytes::from_static(&[MediaKind::Video as u8; 40]);
        assert_eq!(r.forward_remote(video.clone()), (1, 0));
        let d = tokio::time::timeout(Duration::from_secs(5), pa.recv_datagram());
        assert_eq!(d.await.unwrap().unwrap().len(), 44);
        // no room for both
        r.set_downlink(1, MAX_WIRE + 2 * MIN_VIDEO - 2);
        assert_eq!(r.ours()[0].video, None);
        assert_eq!(r.forward_remote(video.clone()), (0, 0));
        // ours is seen to send one
        assert!(!ours_at(&r.members.read(), &[], Instant::now(), now_ms() + 2000)[0].showing);
        r.forward(1, video);
        assert!(r.ours()[0].showing);
    }
}
