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
use clos_proto::media::{MediaKind, Version};
use clos_proto::rate::{
    CROWD, MAX_DOWNLINK, MAX_VIDEO, MAX_WIRE, MIN_VIDEO, MIN_WIRE, SOUND_ONLY, VOICES, worth,
};
use clos_proto::{ErrorCode, LightVoice, MemberId, RoomId, ServerMsg};
use downlink::{Caps, DownlinkRate, Pace};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;
use versions::{Takes, share, split};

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
    /// Its place in the room, that nobody else there has: [`Rooms::join`]
    /// gives it.
    pub slot: u8,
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
    /// It makes two versions of its video.
    pub two: bool,
    /// Which version it gets of the voices when there are two.
    pub light_voice: bool,
    /// Those whose light video it gets when there are two.
    pub light_from: Vec<MemberId>,
    /// How high it shows the videos of some members, as it said; 0: not at
    /// all.
    pub sizes: Vec<(MemberId, u16)>,
}

impl Elsewhere {
    /// What the video of `of` is worth to it, b/s
    /// ([`worth`](clos_proto::rate::worth)).
    fn worth(&self, of: &MemberId) -> u32 {
        let size = self.sizes.iter().find(|(id, _)| id == of);
        worth(size.map_or(u16::MAX, |(_, height)| *height))
    }
}

/// A member connected to another relay.
struct Theirs {
    of: Elsewhere,
    /// Its place in the room, as [`Member::slot`].
    slot: u8,
    /// Since when it talks, on our clock, ms.
    since: u64,
}

/// The members of a room connected to relay `node`.
struct Remote {
    node: usize,
    members: Vec<Theirs>,
}

/// More places than a room has members: someone who comes back may be there
/// twice for a moment.
const SLOTS: u8 = 64;

/// The places `slots`, a bit for each.
fn places(slots: impl Iterator<Item = u8>) -> u64 {
    slots.fold(0, |all, s| all | 1 << s)
}

/// A place that nobody has in the room, nor is among those `kept`; the last
/// one if all are taken.
fn free_slot(members: &[Member], remote: &[Remote], kept: u64) -> u8 {
    let theirs = remote.iter().flat_map(|r| &r.members).map(|m| m.slot);
    let taken = kept | places(members.iter().map(|m| m.slot).chain(theirs));
    (taken.trailing_ones() as u8).min(SLOTS - 1)
}

/// What becomes of a voice packet.
enum Turn {
    /// It is forwarded, after these that waited for it.
    Heard(Vec<Bytes>),
    /// It waits to know whether its sender talks.
    Held,
    /// Enough others talk.
    Unheard,
}

/// How often someone is told that their voice is not forwarded, ms.
const TELL_UNHEARD_MS: u64 = 3000;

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
    let theirs = remote.iter().flat_map(|r| &r.members).map(|m| m.of.id);
    let mut ids: Vec<_> = members.iter().map(|m| m.id).chain(theirs).collect();
    ids.sort_unstable();
    ids
}

/// These members of ours, for the other relays. It takes no lock on the room:
/// whoever calls it may hold one, and taking it twice can block for ever.
fn ours_at(members: &[Member], theirs: &[Remote], now: Instant, now_ms: u64) -> Vec<Elsewhere> {
    let theirs = theirs.iter().flat_map(|r| &r.members);
    let show = theirs.filter(|m| m.of.showing).count()
        + members.iter().filter(|m| m.showing(now_ms)).count();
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
            two: m.pace.two.load(Ordering::Relaxed),
            light_voice: m.pace.light_voice.load(Ordering::Relaxed),
            light_from: r.light_from.clone(),
            sizes: r.sizes.clone(),
        }
    });
    ours.collect()
}

/// What the video of each of `all` is worth at most to those who look at it:
/// the size of the largest one that someone shows, which a single version has
/// to be good for.
fn worth_most(all: &[Elsewhere]) -> Vec<u32> {
    let looks = |m: &&Elsewhere| m.video > Some(SOUND_ONLY);
    let most = |k: usize| {
        let others = all.iter().enumerate().filter(|(j, _)| *j != k);
        let worth = others
            .map(|(_, m)| m)
            .filter(looks)
            .map(|m| m.worth(&all[k].id));
        worth.max().unwrap_or(MAX_VIDEO)
    };
    (0..all.len()).map(most).collect()
}

/// What member `j` of `all` takes of the video of each of them, b/s: its
/// share of what its downlink has for videos, and no more than comes of a
/// video, which leaves more for the others. Of one that it shows small, that
/// is what it is worth at that size once its sender makes two versions, and
/// until then what it is worth to who shows it the largest (`most`).
/// [`SOUND_ONLY`] of one that it does not look at, 0 if it gets none.
fn takes(all: &[Elsewhere], j: usize, most: &[u32]) -> Vec<u32> {
    let me = &all[j];
    let Some(each) = me.video else {
        return vec![0; all.len()];
    };
    if each <= SOUND_ONLY {
        let mut takes = vec![each; all.len()];
        takes[j] = 0;
        return takes;
    }
    // one that is not shown has its sound only
    let wish = |k: usize| match me.worth(&all[k].id) {
        0 => SOUND_ONLY,
        bps if all[k].two => bps,
        _ => most[k].max(SOUND_ONLY),
    };
    let shown: Vec<usize> = (0..all.len())
        .filter(|&k| k != j && all[k].showing)
        .collect();
    let wishes: Vec<u32> = shown.iter().map(|&k| wish(k)).collect();
    let shared = share(u64::from(each) * shown.len().max(1) as u64, &wishes);
    // who shows nothing yet would have what the others have
    let mut takes: Vec<u32> = (0..all.len()).map(|k| each.min(wish(k))).collect();
    for (k, bps) in shown.into_iter().zip(shared) {
        takes[k] = bps;
    }
    takes[j] = 0;
    takes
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
        let now = now_ms();
        let (changed, lost) = {
            let mut members = self.members.write();
            let mut remote = self.remote.write();
            let before = ids(&members, &remote);
            let known = remote.extract_if(.., |r| r.node == node);
            let known: Vec<Theirs> = known.flat_map(|r| r.members).collect();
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
                        .retain(|m| m.of.seat != t.seat || !later(m.of.joined, at));
                }
                let others = remote.iter().flat_map(|r| &r.members).map(|m| m.of.seat);
                !members
                    .iter()
                    .map(|m| m.seat)
                    .chain(others)
                    .any(|s| s == t.seat)
            });
            remote.push(Remote {
                node,
                members: Vec::new(),
            });
            let stays = |k: &&Theirs| theirs.iter().any(|t| t.id == k.of.id);
            let kept = places(known.iter().filter(stays).map(|k| k.slot));
            for of in theirs {
                // who was there keeps its place, and who talked still does
                let was = known.iter().find(|k| k.of.id == of.id);
                let slot = was.map_or_else(|| free_slot(&members, &remote, kept), |k| k.slot);
                let since = match was {
                    Some(k) if k.of.talking => k.since,
                    _ => now,
                };
                let there = remote.last_mut().expect("just pushed");
                there.members.push(Theirs { of, slot, since });
            }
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

    /// Forward what `from`, a member connected to another relay, sent, to
    /// ours.
    pub fn forward_remote(&self, from: &MemberId, data: Bytes) -> (u64, u64) {
        let members = self.members.read();
        let slot = {
            let theirs = self.remote.read();
            let mut theirs = theirs.iter().flat_map(|r| &r.members);
            // someone we were not told of yet is as nobody chose anything for
            theirs.find(|m| m.of.id == *from).map(|m| m.slot)
        };
        self.deliver(&members, (NOT_OURS, slot), data, now_ms())
    }

    /// Forward what one of ours sent to our other members. Returns how many
    /// it was sent to, and how many it was dropped for (their queue was full).
    #[cfg(test)]
    pub fn forward(&self, from_conn: u64, data: Bytes) -> (u64, u64) {
        self.forward_at(now_ms(), from_conn, data, |_, _| ())
    }

    /// The same; `relays` gets what is to go to the relays with others in the
    /// room, and the name of its sender.
    pub fn forward_all(
        &self,
        from_conn: u64,
        data: Bytes,
        relays: impl FnMut(&MemberId, &Bytes),
    ) -> (u64, u64) {
        self.forward_at(now_ms(), from_conn, data, relays)
    }

    fn forward_at(
        &self,
        now: u64,
        from_conn: u64,
        data: Bytes,
        mut relays: impl FnMut(&MemberId, &Bytes),
    ) -> (u64, u64) {
        let kind = MediaKind::of(&data);
        let members = self.members.read();
        // one who lost its place
        let Some(sender) = members.iter().find(|m| m.conn_id == from_conn) else {
            return (0, 0);
        };
        let from = (from_conn, Some(sender.slot));
        let mut before = Vec::new();
        match kind {
            // the sound of a screen is part of its video, and of its rate
            Some(MediaKind::Video | MediaKind::Sound) => {
                sender.pace.showed_ms.store(now, Ordering::Relaxed);
                let two = Version::of(&data).is_some_and(|v| v != Version::Only);
                sender.pace.two.store(two, Ordering::Relaxed);
            }
            Some(MediaKind::Voice) => {
                if !Version::of(&data).is_some_and(Version::is_light) {
                    sender.pace.voice(now);
                }
                match self.turn(&members, sender, now) {
                    Turn::Heard(held) => before = held,
                    Turn::Held => {
                        sender.pace.hold(data, now);
                        return (0, 0);
                    }
                    Turn::Unheard => {
                        let told = sender.pace.unheard_ms.load(Ordering::Relaxed);
                        if told == 0 || now.saturating_sub(told) >= TELL_UNHEARD_MS {
                            sender.pace.unheard_ms.store(now, Ordering::Relaxed);
                            let _ = sender.tx.try_send(ServerMsg::Unheard { room: self.id });
                        }
                        let reason = opentelemetry::KeyValue::new("reason", "voices");
                        crate::telemetry::METRICS
                            .datagrams_dropped
                            .add(1, &[reason]);
                        return (0, 0);
                    }
                }
            }
            _ => {}
        }
        let (mut sent, mut paced) = (0, 0);
        for data in before.into_iter().chain([data]) {
            relays(&sender.id, &data);
            let (s, p) = self.deliver(&members, from, data, now);
            (sent, paced) = (sent + s, paced + p);
        }
        (sent, paced)
    }

    /// Whether a voice packet of `sender` is forwarded. In a crowd, a voice
    /// goes on only once it shows that someone talks, and [`VOICES`] do at
    /// once: who began first, who has the floor, and the last ones who began,
    /// so that nobody who keeps a microphone busy shuts the others out.
    fn turn(&self, members: &[Member], sender: &Member, now: u64) -> Turn {
        let theirs = self.remote.read();
        let theirs = || theirs.iter().flat_map(|r| &r.members);
        if members.len() + theirs().count() <= CROWD {
            return Turn::Heard(Vec::new());
        }
        let Some(since) = sender.pace.talks_since(now) else {
            return Turn::Held;
        };
        let (mine, mut first, mut after) = ((since, sender.slot), true, 0);
        let ours = members.iter().filter(|m| m.conn_id != sender.conn_id);
        let ours = ours.filter_map(|m| Some((m.pace.talks_since(now)?, m.slot)));
        let talk = theirs().filter(|m| m.of.talking).map(|m| (m.since, m.slot));
        for other in ours.chain(talk) {
            if other < mine {
                first = false;
            } else {
                after += 1;
            }
        }
        if first || after < VOICES - 1 {
            Turn::Heard(sender.pace.take_held(now))
        } else {
            sender.pace.take_held(now);
            Turn::Unheard
        }
    }

    /// Hot path: one read lock, refcounted `Bytes` clones, no allocation but
    /// the copy that every member shares. `from`: the connection of the
    /// sender if it is ours, and its place in the room.
    fn deliver(
        &self,
        members: &[Member],
        (from_conn, slot): (u64, Option<u8>),
        data: Bytes,
        now: u64,
    ) -> (u64, u64) {
        let kind = MediaKind::of(&data);
        let pictures = kind == Some(MediaKind::Video);
        let video = pictures || kind == Some(MediaKind::Sound);
        let version = Version::of(&data).unwrap_or_default();
        let from = slot.map_or(0, |s| 1u64 << s);
        // one timestamped copy, shared by every member
        let data = Bytes::from(clos_proto::media::stamp(now as u32, &data));
        let (mut sent, mut paced) = (0, 0);
        for m in members.iter() {
            if m.conn_id == from_conn {
                continue;
            }
            let unseen = || m.pace.unseen.load(Ordering::Relaxed) & from != 0;
            if video && m.pace.no_video.load(Ordering::Relaxed)
                || pictures && (m.pace.looks_away.load(Ordering::Relaxed) || unseen())
            {
                continue;
            }
            if version != Version::Only {
                let light = if video {
                    m.pace.light_from.load(Ordering::Relaxed) & from != 0
                } else {
                    m.pace.light_voice.load(Ordering::Relaxed)
                };
                if light != version.is_light() {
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

    /// How high a member shows the videos of the others.
    pub fn set_sizes(&self, conn_id: u64, mut sizes: Vec<(MemberId, u16)>) {
        sizes.truncate(clos_proto::MAX_ROOM_SIZE);
        if let Some(m) = self.members.read().iter().find(|m| m.conn_id == conn_id) {
            m.rate.lock().sizes = sizes;
        }
        self.adapt_rates();
    }

    /// Tell each sender the most every other member can take from it: that
    /// member's downlink budget, shared among the members talking to it,
    /// voice first and then video, of which a small one takes no more than it
    /// is worth; and the worst loss on their downlinks. When some can take
    /// much less than the others, apart for each group.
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
        let theirs = || remote.iter().flat_map(|r| &r.members);
        all.extend(theirs().map(|m| m.of.clone()));
        let ours = members.iter().map(|m| m.slot);
        let slots: Vec<u8> = ours.chain(theirs().map(|m| m.slot)).collect();
        let n = all.len();
        let others = |j: usize| (0..n).filter(move |&k| k != j);
        // in a crowd, no more voices come at once
        let heard = |talkers: u32| match n > CROWD {
            true => talkers.min(VOICES as u32),
            false => talkers,
        };
        // what each of ours can take of each video, if it gets any, and
        // whether the sound of a screen that it does not look at is the light
        // one: where a video would not fit
        let mut light_sound = vec![false; members.len()];
        for (j, m) in members.iter().enumerate() {
            let senders = others(j).filter(|&k| all[k].showing).count().max(1) as u32;
            let mut r = m.rate.lock();
            let voices = heard(others(j).filter(|&k| all[k].talking).count() as u32);
            let each = r.video_budget(now, voices) / senders;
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
            light_sound[j] = r.video == Some(SOUND_ONLY) && each < MIN_VIDEO;
        }
        // what each takes of the video of each other: `takes[j][k]`, of k
        let most = worth_most(&all);
        let takes: Vec<Vec<u32>> = (0..n).map(|j| takes(&all, j, &most)).collect();
        // and what it would of each in a light version: no more than it is
        // worth at the size it is shown
        let wants = |j: usize, k: usize| takes[j][k].min(all[j].worth(&all[k].id));
        let wants: Vec<Vec<u32>> = (0..n)
            .map(|j| (0..n).map(|k| wants(j, k)).collect())
            .collect();
        let talking = all.iter().filter(|m| m.talking).count() as u32;
        let most_video = self.most_video();
        let light = self.share_versions(&members, &mut all, (&wants, &light_sound), &slots);
        for (i, sender) in members.iter().enumerate() {
            // what the slowest of those who get a version take of it, and
            // the worst loss among them
            let voice = |light: bool| {
                let those = || {
                    others(i)
                        .map(|j| &all[j])
                        .filter(|m| m.light_voice == light)
                };
                let bps = those().map(|m| {
                    // those who talk to them, and this sender if it is silent
                    // now: never nobody
                    let talkers = talking - u32::from(m.talking) + u32::from(!all[i].talking);
                    m.budget / heard(talkers)
                });
                Some(LightVoice {
                    bps: bps.min()?.clamp(MIN_WIRE, MAX_WIRE),
                    loss_pct: those().map(|m| m.loss_pct).max()?,
                })
            };
            let video = |of: bool| {
                let takes = if of { &wants } else { &takes };
                let takes = others(i)
                    .filter(|&j| light[j][i] == of)
                    .map(|j| takes[j][i]);
                takes.filter(|v| *v > SOUND_ONLY).min()
            };
            // in a single version, each has its share of a downlink at least,
            // however small it is shown
            let one = || {
                let look = others(i).filter(|&j| takes[j][i] > SOUND_ONLY);
                let room = look.filter_map(|j| all[j].video).min();
                room.map(|bps| bps.min(most[i]).min(most_video))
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
                // who does not look holds nobody back; when there is nobody,
                // nothing does
                (None, None) => {
                    let sound = others(i).map(|j| takes[j][i]).max();
                    (sound.unwrap_or(MAX_VIDEO), None)
                }
            };
            let caps = Caps {
                voice,
                light,
                video: video.min(most_video - light_video.unwrap_or(0).min(most_video)),
                light_video,
                one_video: match light_video {
                    Some(_) => one().unwrap_or(video),
                    None => video.min(most_video),
                },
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
                    one_video_bps: caps.one_video,
                });
            }
        }
    }

    /// Which version each gets of the voices, and of the video of each other
    /// (`[j][k]`: j gets the light one of k), when there are two. We choose
    /// for ours; the other relays say it of their members.
    fn share_versions(
        &self,
        members: &[Member],
        all: &mut [Elsewhere],
        (takes, light_sound): (&[Vec<u32>], &[bool]),
        slots: &[u8],
    ) -> Vec<Vec<bool>> {
        let talking = all.iter().filter(|m| m.talking).count() as u32;
        // in a crowd, no more voices come at once
        let most = if all.len() > CROWD {
            VOICES as u32
        } else {
            u32::MAX
        };
        let voice = |m: &Elsewhere| Takes {
            bps: m.budget / (talking - u32::from(m.talking)).clamp(1, most),
            light: m.light_voice,
        };
        let full_voice = split(all.iter().map(voice), 2 * MAX_WIRE);
        let n = all.len();
        let was = |j: usize, k: usize| all[j].light_from.contains(&all[k].id);
        let mut light: Vec<Vec<bool>> = (0..n)
            .map(|j| (0..n).map(|k| was(j, k)).collect())
            .collect();
        for k in 0..n {
            // those who look at it
            let video = |j: usize| Takes {
                bps: takes[j][k],
                light: was(j, k),
            };
            let look = |j: &usize| *j != k && takes[*j][k] > SOUND_ONLY;
            let full = split((0..n).filter(look).map(video), self.most_video());
            for j in 0..members.len() {
                light[j][k] = match look(&j) {
                    true => video(j).gets_light(full),
                    false => j != k && light_sound[j],
                };
            }
        }
        for (j, m) in members.iter().enumerate() {
            all[j].light_voice = voice(&all[j]).gets_light(full_voice);
            let p = &m.pace;
            p.light_voice.store(all[j].light_voice, Ordering::Relaxed);
            let those = |of_them: &dyn Fn(usize) -> bool| {
                places((0..n).filter(|&k| of_them(k)).map(|k| slots[k]))
            };
            p.light_from
                .store(those(&|k| light[j][k]), Ordering::Relaxed);
            let hidden = those(&|k| k != j && all[j].worth(&all[k].id) == 0);
            p.unseen.store(hidden, Ordering::Relaxed);
            let from: Vec<MemberId> = (0..n).filter(|&k| light[j][k]).map(|k| all[k].id).collect();
            let mut r = m.rate.lock();
            if r.light_from != from {
                // a screen that is still sends it nothing that would show it
                let _ = m.tx.try_send(ServerMsg::VideoVersion {
                    room: self.id,
                    light: from.clone(),
                });
                r.light_from.clone_from(&from);
            }
            all[j].light_from = from;
        }
        light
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
                    let old = r.members.iter().filter(|m| m.of.seat == member.seat);
                    let after = old.map(|m| m.of.joined + 1).max();
                    member.joined = member.joined.max(after.unwrap_or(0));
                    r.members.retain(|m| m.of.seat != member.seat);
                }
                remote.retain(|r| !r.members.is_empty());
                let theirs: usize = remote.iter().map(|r| r.members.len()).sum();
                if members.len() + theirs >= most && !make_place(&mut members, &member, most) {
                    return None;
                }
                member.slot = free_slot(&members, &remote, 0);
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
    use clos_proto::MAX_ROOM_SIZE;
    use clos_proto::media::kind_byte;
    use std::time::Duration;

    fn rooms() -> Rooms {
        Rooms::new(crate::Config::default().calls)
    }

    fn network(n: u8) -> Network {
        std::net::IpAddr::from([127, 0, 0, n]).into()
    }

    /// A member over an in-memory TLS/TCP session, the peer's end of that
    /// session, and what the relay sends it on its control channel.
    fn member(conn_id: u64) -> (Member, clos_proto::tcp::TcpSession, Waiting) {
        let (a, b) = tokio::io::duplex(1 << 20);
        let idle = Duration::from_secs(60);
        let (relay_end, ..) = clos_proto::tcp::start(a, 1 << 20, idle);
        let (peer_end, ..) = clos_proto::tcp::start(b, 1 << 20, idle);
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
            slot: 0,
        };
        (m, peer_end, rx)
    }

    fn room(mut members: Vec<Member>) -> Room {
        let r = Room::new([9; 16]);
        for (slot, m) in members.iter_mut().enumerate() {
            m.slot = slot as u8;
        }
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
                assert_eq!(clos_proto::media::unstamp(&d).unwrap().1[0], kind);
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
                assert_eq!(clos_proto::media::unstamp(&d).unwrap().1, voice);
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
        let others = vec![[1; 32], [3; 32]];
        assert_eq!(told(MAX_WIRE + 200_000), (vec![others], vec![]));
        assert_eq!(told(MAX_WIRE + 200_000), (vec![], vec![]));
        assert_eq!(told(MAX_WIRE), (vec![vec![]], vec![]));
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
        let heard = async |p: &clos_proto::tcp::TcpSession, n: usize| {
            let mut kinds = vec![];
            for _ in 0..n {
                let d = p.recv_datagram().await.unwrap();
                kinds.push(clos_proto::media::unstamp(&d).unwrap().1[0]);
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
            r.ours()[1].light_from == [[1; 32], [3; 32]]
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
            two: false,
            light_voice: false,
            light_from: Vec::new(),
            sizes: Vec::new(),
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
        assert_eq!(
            r.forward_remote(&[7; 32], Bytes::from_static(b"opus")),
            (1, 0)
        );
        let d = tokio::time::timeout(Duration::from_secs(5), pa.recv_datagram());
        let d = d.await.unwrap().unwrap();
        assert_eq!(clos_proto::media::unstamp(&d).unwrap().1, b"opus");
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
        assert_eq!(r.forward_remote(&[7; 32], video.clone()), (1, 0));
        let d = tokio::time::timeout(Duration::from_secs(5), pa.recv_datagram());
        assert_eq!(d.await.unwrap().unwrap().len(), 44);
        // no room for both
        r.set_downlink(1, MAX_WIRE + 2 * MIN_VIDEO - 2);
        assert_eq!(r.ours()[0].video, None);
        assert_eq!(r.forward_remote(&[7; 32], video.clone()), (0, 0));
        // ours is seen to send one
        assert!(!ours_at(&r.members.read(), &[], Instant::now(), now_ms() + 2000)[0].showing);
        r.forward(1, video);
        assert!(r.ours()[0].showing);
    }

    /// A room of `n` members, what the relay tells each, and their ends.
    fn crowd(n: u64) -> (Room, Vec<Waiting>, Vec<clos_proto::tcp::TcpSession>) {
        let (mut members, mut told, mut ends) = (vec![], vec![], vec![]);
        for (m, end, rx) in (1..=n).map(member) {
            members.push(m);
            told.push(rx);
            ends.push(end);
        }
        (room(members), told, ends)
    }

    fn voice(version: Version) -> Bytes {
        let mut packet = vec![0; 40];
        packet[0] = kind_byte(MediaKind::Voice, version);
        packet.into()
    }

    fn unheard(rx: &mut Waiting) -> usize {
        let all = std::iter::from_fn(|| rx.try_recv().ok());
        all.filter(|m| matches!(m, ServerMsg::Unheard { .. }))
            .count()
    }

    #[tokio::test]
    async fn a_small_video_takes_no_more_than_it_is_worth() {
        let (r, mut told, ends) = crowd(3);
        let (a, b, c) = ([1; 32], [2; 32], [3; 32]);
        r.members.read()[0]
            .pace
            .showed_ms
            .store(now_ms(), Ordering::Relaxed);
        let gets = |version| {
            let mut packet = vec![0; 40];
            packet[0] = kind_byte(MediaKind::Video, version);
            r.forward(1, packet.into()).0
        };
        let versions = |rx: &mut Waiting| {
            let all = std::iter::from_fn(|| rx.try_recv().ok());
            let all = all.filter_map(|m| match m {
                ServerMsg::VideoVersion { light, .. } => Some(light),
                _ => None,
            });
            all.collect::<Vec<_>>()
        };
        // B shows A in a strip, C as large as can be: a version for each
        r.set_sizes(2, vec![(a, 96), (c, 96)]);
        let small = worth(96);
        assert_eq!(
            video_versions(&mut told[0]),
            [(MAX_VIDEO - small, Some(small))]
        );
        assert_eq!(versions(&mut told[1]), [vec![a, c]]);
        assert!(versions(&mut told[2]).is_empty());
        assert_eq!(
            r.ours()[1].sizes,
            [(a, 96), (c, 96)],
            "for the other relays"
        );
        assert_eq!(gets(Version::Full), 1);
        assert_eq!(gets(Version::Light), 1);
        assert_eq!(gets(Version::Only), 2);
        let first = async |p: &clos_proto::tcp::TcpSession| {
            let d = p.recv_datagram().await.unwrap();
            clos_proto::media::unstamp(&d).unwrap().1[0]
        };
        assert_eq!((first(&ends[1]).await, first(&ends[2]).await), (0x22, 0x12));
        // what A shows in a strip says nothing of what it sends
        r.set_sizes(1, vec![(b, 96)]);
        assert!(video_caps(&mut told[0]).is_empty());
        // everyone shows it small: one version, as small
        r.set_sizes(3, vec![(a, 200)]);
        assert_eq!(video_versions(&mut told[0]), [(small, None)]);
        assert_eq!(versions(&mut told[1]), [vec![c]]);
        // B no longer shows it: its pictures stay away, and hold nobody back
        r.set_sizes(2, vec![(a, 0)]);
        r.set_sizes(3, vec![(a, 500)]);
        assert_eq!(video_versions(&mut told[0]), [(worth(500), None)]);
        assert_eq!(gets(Version::Only), 1);
        let sound = Bytes::from(vec![MediaKind::Sound as u8; 40]);
        assert_eq!(
            r.forward(1, sound).0,
            2,
            "the sound of a screen still comes"
        );
        // nobody does: the sound alone
        r.set_sizes(3, vec![(a, 0)]);
        assert_eq!(video_caps(&mut told[0]), [SOUND_ONLY]);
        // a list replaces the one before
        r.set_sizes(2, vec![]);
        r.set_sizes(3, vec![]);
        assert_eq!(video_caps(&mut told[0]), [MAX_VIDEO]);
        assert_eq!(gets(Version::Only), 2);
        r.set_sizes(9, vec![(a, 0)]);
        assert!(
            video_caps(&mut told[0]).is_empty(),
            "nobody has this number"
        );
        // no more names than a room has members
        let many = (0..=MAX_ROOM_SIZE).map(|i| ([i as u8; 32], 0));
        r.set_sizes(2, many.collect());
        assert_eq!(r.ours()[1].sizes.len(), MAX_ROOM_SIZE);
    }

    #[tokio::test]
    async fn what_small_videos_leave_of_a_downlink_goes_to_the_large_one() {
        let (r, mut told, _ends) = crowd(3);
        let (a, c) = ([1; 32], [3; 32]);
        let t = Instant::now();
        for who in [0, 2] {
            r.members.read()[who]
                .pace
                .showed_ms
                .store(10_000, Ordering::Relaxed);
        }
        // B has 600 kb/s for the videos of A and C
        r.members.read()[1].rate.lock().reported = Some((MAX_WIRE + 600_000, t));
        r.adapt_rates_at(t, 10_000);
        assert_eq!(
            video_versions(&mut told[0]).last().unwrap().1,
            Some(300_000)
        );
        assert_eq!(
            video_versions(&mut told[2]).last().unwrap().1,
            Some(300_000)
        );
        // and shows A small: a light version is enough for it
        r.members.read()[1].rate.lock().sizes = vec![(a, 96)];
        r.adapt_rates_at(t, 10_000);
        let small = worth(96);
        let offer = |rx: &mut Waiting| {
            let all = std::iter::from_fn(|| rx.try_recv().ok());
            let caps = all.filter_map(|m| match m {
                ServerMsg::RateCap {
                    light_video_bps,
                    one_video_bps,
                    ..
                } => Some((light_video_bps, one_video_bps)),
                _ => None,
            });
            caps.last()
        };
        // if A has no room for two versions, B takes its share of the only one
        assert_eq!(offer(&mut told[0]), Some((Some(small), 300_000)));
        assert!(
            video_versions(&mut told[2]).is_empty(),
            "nothing is saved yet"
        );
        // A makes two
        let mut light = vec![0; 40];
        light[0] = kind_byte(MediaKind::Video, Version::Light);
        r.forward_at(10_000, 1, light.into(), |_, _| ());
        assert!(r.ours()[0].two, "for the other relays");
        r.adapt_rates_at(t, 10_000);
        assert!(offer(&mut told[0]).is_none());
        assert_eq!(
            video_versions(&mut told[2]).last().unwrap().1,
            Some(600_000 - small)
        );
        // hidden, it takes its sound at most
        r.members.read()[1].rate.lock().sizes = vec![(a, 0), (c, 2_000)];
        r.adapt_rates_at(t, 10_000);
        assert_eq!(
            video_versions(&mut told[2]).last().unwrap().1,
            Some(600_000 - SOUND_ONLY)
        );
    }

    #[tokio::test]
    async fn in_a_crowd_only_who_talks_is_forwarded() {
        let talk = Pace::default();
        assert_eq!(talk.talks_since(1000), None);
        for (ms, since) in [(1000, None), (1020, None), (1040, Some(1000))] {
            talk.voice(ms);
            assert_eq!(talk.talks_since(ms), since);
        }
        assert_eq!(talk.talks_since(1240), Some(1000));
        assert_eq!(talk.talks_since(1241), None, "it stopped");

        let small = CROWD as u64;
        let (r, ..) = crowd(small);
        let sent = |r: &Room, ms, version| r.forward_at(ms, 1, voice(version), |_, _| ()).0;
        assert_eq!(sent(&r, 1000, Version::Only), small - 1, "no crowd");

        let (r, _told, ends) = crowd(small + 1);
        let sent = |ms, version| sent(&r, ms, version);
        // an open microphone in a silent room: two packets now and then
        for ms in [1000, 1020, 1420, 1440, 1840, 1860] {
            assert_eq!(sent(ms, Version::Only), 0);
        }
        // someone who talks: nothing of what they began with is lost
        assert_eq!(sent(1880, Version::Only), 3 * small);
        assert_eq!(sent(1900, Version::Only), small);
        let first = ends[1].recv_datagram().await.unwrap();
        assert_eq!(clos_proto::media::unstamp(&first).unwrap().0, 1880);
        // both versions of a voice wait, and each goes to those who get it
        r.members.read()[1]
            .pace
            .light_voice
            .store(true, Ordering::Relaxed);
        for ms in [3000, 3020] {
            assert_eq!(sent(ms, Version::Light), 0);
            assert_eq!(sent(ms, Version::Full), 0);
        }
        assert_eq!(sent(3040, Version::Light), 0);
        assert_eq!(sent(3040, Version::Full), 3 * small);
        assert_eq!(sent(3060, Version::Light), 1);
        // what waited since another time is of no use
        assert_eq!(sent(5000, Version::Only), 0);
        for ms in [6000, 6020] {
            r.members.read()[0].pace.voice(ms);
        }
        assert_eq!(sent(6040, Version::Only), small);
        // the relays with others in the room get what ours do
        let mut to_relays = vec![];
        for ms in [8000, 8020, 8040] {
            r.forward_at(ms, 1, voice(Version::Only), |from, d| {
                to_relays.push((*from, d.clone()));
            });
        }
        assert_eq!(to_relays, vec![([1; 32], voice(Version::Only)); 3]);
    }

    #[tokio::test]
    async fn a_crowd_hears_three_voices_at_once() {
        let (r, mut told, _ends) = crowd(CROWD as u64 + 1);
        let others = CROWD as u64;
        // each talks from when they began on, a packet every 20 ms: to how
        // many the last one goes, whether their queue has room for it or not
        let talks = |who: u64, began: u64, until: u64| {
            let mut to = 0;
            for ms in (began..=until).step_by(20) {
                let (sent, full) = r.forward_at(ms, who, voice(Version::Only), |_, _| ());
                to = sent + full;
            }
            to
        };
        assert_eq!(talks(1, 1000, 1100), others);
        assert_eq!(talks(2, 1010, 1110), others);
        assert_eq!(talks(3, 1020, 1120), others);
        // a fourth: who began first goes on, and so do the last two
        assert_eq!(talks(4, 1030, 1130), others);
        assert_eq!(talks(1, 1120, 1140), others, "has the floor");
        assert_eq!(talks(3, 1140, 1140), others);
        assert_eq!(talks(2, 1130, 1150), 0);
        assert_eq!(unheard(&mut told[1]), 1, "told once");
        assert_eq!(talks(2, 1170, 1290), 0, "alone by now, but for 200 ms");
        assert_eq!(unheard(&mut told[1]), 0, "not at each packet");
        // the others stopped: it is heard again
        assert_eq!(talks(2, 1310, 1350), others);
        assert!(told.iter_mut().all(|rx| unheard(rx) == 0));
        // told again after a while
        assert_eq!(talks(5, 4000, 4100), others);
        assert_eq!(talks(6, 4010, 4110), others);
        assert_eq!(talks(7, 4020, 4120), others);
        for ms in (4030..=4130).step_by(20) {
            r.members.read()[1].pace.voice(ms);
        }
        assert_eq!(talks(6, 4130, 4130), 0, "the second of four");
        assert_eq!(unheard(&mut told[5]), 1);
        // no voice has more of a downlink than three at once leave it
        let t = Instant::now();
        let now = 10_000;
        for m in r.members.read().iter() {
            m.pace.talked_ms.store(now, Ordering::Relaxed);
        }
        r.members.read()[0].rate.lock().reported = Some((90_000, t));
        r.adapt_rates_at(t, now);
        assert_eq!(voices(&mut told[1]).last(), Some(&(MAX_WIRE, Some(30_000))));
    }

    #[tokio::test]
    async fn who_talks_on_another_relay_counts_among_the_voices() {
        let rooms = rooms();
        let mut told = vec![];
        for (m, _end, rx) in (1..=4).map(member) {
            rooms.join(ROOM, m).unwrap();
            told.push(rx);
        }
        let r = rooms.get(&ROOM).unwrap();
        let theirs = |talking: bool| {
            let there = (10..16).map(|i| {
                let mut m = elsewhere(i, i, 0);
                m.talking = talking && i < 13;
                m
            });
            rooms.set_remote(0, 1, ROOM, there.collect());
        };
        theirs(true);
        let talks = |ms: u64| r.forward_at(ms, 1, voice(Version::Only), |_, _| ()).0;
        // three talk there since before: ours is the last one of four
        let now = now_ms() + 10_000;
        assert_eq!([talks(now), talks(now + 20), talks(now + 40)], [0, 0, 9]);
        // one of ours began before it
        for ms in [now + 10, now + 30, now + 50] {
            r.members.read()[1].pace.voice(ms);
        }
        assert_eq!(talks(now + 60), 3, "still among the last two");
        assert_eq!(unheard(&mut told[0]), 0);
        for ms in [now + 15, now + 35, now + 55] {
            r.members.read()[2].pace.voice(ms);
        }
        assert_eq!(talks(now + 60), 0, "no more");
        assert_eq!(unheard(&mut told[0]), 1);
        // they stop there
        theirs(false);
        assert_eq!(talks(now + 80), 3);
    }

    #[tokio::test]
    async fn what_comes_from_another_relay_goes_to_who_gets_that_version() {
        let rooms = rooms();
        let (a, _pa, _ra) = member(1);
        let (b, _pb, mut rb) = member(2);
        let r = rooms.join(ROOM, a).unwrap();
        rooms.join(ROOM, b).unwrap();
        let mut shows = elsewhere(7, 7, 0);
        shows.showing = true;
        rooms.set_remote(0, 1, ROOM, vec![shows.clone(), elsewhere(8, 8, 0)]);
        let gets = |from: u8, version| {
            let mut packet = vec![0; 40];
            packet[0] = kind_byte(MediaKind::Video, version);
            r.forward_remote(&[from; 32], packet.into()).0
        };
        r.set_sizes(2, vec![([7; 32], 96)]);
        let light = std::iter::from_fn(|| rb.try_recv().ok()).find_map(|m| match m {
            ServerMsg::VideoVersion { light, .. } => Some(light),
            _ => None,
        });
        assert_eq!(light, Some(vec![[7; 32]]));
        assert_eq!((gets(7, Version::Full), gets(7, Version::Light)), (1, 1));
        assert_eq!((gets(8, Version::Full), gets(8, Version::Light)), (2, 0));
        assert_eq!(gets(9, Version::Full), 2, "someone we were not told of");
        // who was there keeps its place when the others change
        let (c, _pc, _rc) = member(3);
        rooms.set_remote(0, 1, ROOM, vec![elsewhere(6, 6, 0), shows]);
        rooms.join(ROOM, c).unwrap();
        assert_eq!((gets(7, Version::Full), gets(7, Version::Light)), (2, 1));
        assert_eq!(gets(6, Version::Light), 0);
        let slots = |r: &Room| {
            let theirs = r.remote.read();
            let theirs = theirs.iter().flat_map(|r| &r.members).map(|m| m.slot);
            let mut all: Vec<u8> = r
                .members
                .read()
                .iter()
                .map(|m| m.slot)
                .chain(theirs)
                .collect();
            all.sort_unstable();
            all
        };
        assert_eq!(slots(&r), [0, 1, 2, 3, 4], "a place each");
        r.set_sizes(2, vec![([7; 32], 0)]);
        assert_eq!(gets(7, Version::Only), 2);
        assert_eq!(gets(6, Version::Only), 3);
    }
    #[tokio::test]
    async fn a_place_is_free_when_nobody_has_it_nor_keeps_it() {
        assert_eq!(places([1, 1, 3].into_iter()), 0b1010);
        let (mut a, ..) = member(1);
        a.slot = 0;
        let ours = std::slice::from_ref(&a);
        assert_eq!(free_slot(ours, &[], 0), 1);
        assert_eq!(free_slot(ours, &[], 0b111), 3);
        assert_eq!(free_slot(&[], &[], 0b101), 1);
        assert_eq!(free_slot(&[], &[], u64::MAX), SLOTS - 1, "all are taken");
    }

    #[test]
    fn who_does_not_look_at_a_video_says_nothing_of_its_worth() {
        let (a, mut b) = (elsewhere(1, 1, 0), elsewhere(2, 2, 0));
        b.sizes = vec![(a.id, 96)];
        assert_eq!(worth_most(&[a.clone(), b.clone()]), [worth(96), MAX_VIDEO]);
        b.video = Some(SOUND_ONLY);
        assert_eq!(worth_most(&[a, b]), [MAX_VIDEO; 2]);
    }

    #[test]
    fn a_downlink_is_shared_among_the_videos_that_come() {
        let (mut a, mut b, c) = (elsewhere(1, 1, 0), elsewhere(2, 2, 0), elsewhere(3, 3, 0));
        // C shows nothing, and would be small
        a.showing = true;
        a.sizes = vec![(c.id, 96)];
        b.sizes = vec![(c.id, 96)];
        b.video = Some(400_000);
        let all = [a, b, c];
        let most = worth_most(&all);
        assert_eq!(takes(&all, 1, &most), [400_000, 0, worth(96)]);
    }

    #[tokio::test]
    async fn who_is_on_another_relay_keeps_its_place_and_when_it_began() {
        let (r, ..) = crowd(2);
        let theirs = |id: u8| {
            let remote = r.remote.read();
            let mut all = remote.iter().flat_map(|n| &n.members);
            let m = all.find(|m| m.of.id == [id; 32])?;
            Some((m.slot, m.since))
        };
        let later = || std::thread::sleep(Duration::from_millis(5));
        let mut x = elsewhere(7, 7, 5);
        r.set_remote(0, 1, vec![x.clone()]);
        let (place, silent) = theirs(7).unwrap();
        assert_eq!(place, 2);
        // it talks from when the relay hears of it
        later();
        x.talking = true;
        r.set_remote(0, 1, vec![x.clone()]);
        let (_, began) = theirs(7).unwrap();
        assert!(began > silent);
        later();
        r.set_remote(0, 1, vec![elsewhere(8, 8, 5), x]);
        assert_eq!(theirs(7), Some((2, began)), "it goes on");
        assert_eq!(theirs(8).unwrap().0, 3);
        // the place of who left is free again
        r.set_remote(0, 1, vec![elsewhere(6, 6, 5)]);
        assert_eq!(theirs(6).unwrap().0, 2);
    }

    #[test]
    fn what_waits_of_a_voice_is_bounded_and_ends_with_a_silence() {
        let p = Pace::default();
        let packet = || voice(Version::Only);
        for ms in (1000..1160).step_by(20) {
            p.hold(packet(), ms);
        }
        assert_eq!(p.take_held(1340).len(), 6, "of 8, 200 ms after the last");
        p.hold(packet(), 2000);
        p.hold(packet(), 2200);
        assert_eq!(p.take_held(2200).len(), 2);
        p.hold(packet(), 3000);
        p.hold(packet(), 3201);
        assert_eq!(p.take_held(3201).len(), 1, "the first is from another time");
        p.hold(packet(), 4000);
        assert!(p.take_held(4201).is_empty());
    }

    #[test]
    fn a_change_of_any_cap_of_a_video_is_told() {
        let sent = Caps::default();
        assert!(!Caps::default().worth_telling(&sent));
        let video = Caps {
            video: 500_000,
            ..Caps::default()
        };
        let one = Caps {
            one_video: 500_000,
            ..Caps::default()
        };
        assert!(video.worth_telling(&sent));
        assert!(one.worth_telling(&sent));
    }

    #[tokio::test]
    async fn who_does_not_look_does_not_hold_the_only_version_back() {
        let (r, mut told, _ends) = crowd(4);
        let t = Instant::now();
        {
            let members = r.members.read();
            members[0].pace.showed_ms.store(10_000, Ordering::Relaxed);
            // B shows A small and D large: two versions
            members[1].rate.lock().sizes = vec![([1; 32], 96)];
            members[3].rate.lock().reported = Some((MAX_WIRE + 500_000, t));
            // C has little, and hears A without looking
            members[2].rate.lock().reported = Some((MAX_WIRE + 150_000, t));
            members[2].pace.looks_away.store(true, Ordering::Relaxed);
        }
        r.adapt_rates_at(t, 10_000);
        let all = std::iter::from_fn(|| told[0].try_recv().ok());
        let caps = all.filter_map(|m| match m {
            ServerMsg::RateCap {
                video_bps,
                light_video_bps,
                one_video_bps,
                ..
            } => Some((video_bps, light_video_bps, one_video_bps)),
            _ => None,
        });
        // if A makes one version only, it is the one that D has room for
        assert_eq!(caps.last(), Some((500_000, Some(worth(96)), 500_000)));
    }

    #[tokio::test]
    async fn only_a_crowd_counts_three_voices_at_most() {
        // four talk, and the last one, who listens, has less room than the
        // others: what the first is told to send
        let most = 2 * MAX_WIRE;
        let less = most / 5 * 4;
        let caps = |n: usize| {
            let (r, mut told, _ends) = crowd(n as u64);
            let t = Instant::now();
            for (i, m) in r.members.read().iter().enumerate() {
                if i < 4 {
                    m.pace.talked_ms.store(10_000, Ordering::Relaxed);
                }
                let bps = if i == n - 1 { less } else { most };
                m.rate.lock().reported = Some((bps, t));
            }
            r.adapt_rates_at(t, 10_000);
            *voices(&mut told[0]).last().unwrap()
        };
        // each voice has a fourth of who listens, and a third of those who
        // talk, who hear three: two versions
        assert_eq!(caps(CROWD), (most / 3, Some(less / 4)));
        // in a crowd, a third of each: a single one
        assert_eq!(caps(CROWD + 1), (less / 3, None));
    }
}
