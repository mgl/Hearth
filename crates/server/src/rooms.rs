//! Call rooms: forward sealed media datagrams to the other members.

use bytes::Bytes;
use hearth_proto::media::MediaKind;
use hearth_proto::rate::{LossMeter, MAX_CALL, MAX_VIDEO, MAX_WIRE, MIN_VIDEO, MIN_WIRE};
use hearth_proto::{MAX_ROOM_SIZE, MemberId, RoomId, ServerMsg};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use tokio::sync::mpsc;

pub struct Member {
    pub conn_id: u64,
    pub id: MemberId,
    /// Who joins with it again replaces this member.
    pub seat: [u8; 16],
    pub conn: crate::wire::Wire,
    pub tx: mpsc::Sender<ServerMsg>,
    pub pace: Pace,
    pub rate: Mutex<DownlinkRate>,
}

/// What a member's downlink can take, as it reported it
/// ([`ClientMsg::DownlinkBudget`](hearth_proto::ClientMsg)), the loss we
/// measure on it, and the cap and loss last sent to it as a sender.
pub struct DownlinkRate {
    reported: Option<(u32, Instant)>,
    /// The connection's packet counters at the last measure.
    counters: Option<(u64, u64)>,
    loss: LossMeter,
    cap_sent: u32,
    video_sent: u32,
    loss_sent: u32,
}

impl Default for DownlinkRate {
    fn default() -> Self {
        Self {
            reported: None,
            counters: None,
            loss: LossMeter::default(),
            cap_sent: MAX_WIRE,
            video_sent: MAX_VIDEO,
            loss_sent: 0,
        }
    }
}

/// A budget not refreshed for this long no longer holds (the member's
/// client reports changes, and at least every few seconds while capped).
const BUDGET_TTL: std::time::Duration = std::time::Duration::from_secs(10);

impl DownlinkRate {
    /// Feed the connection's packet counters (sent, lost) so far; the
    /// first ones are only a reference (the connection may predate the
    /// call).
    fn measure(&mut self, (sent, lost): (u64, u64)) {
        if let Some((s, l)) = self.counters.replace((sent, lost)) {
            self.loss
                .add(sent.saturating_sub(s), lost.saturating_sub(l));
        }
    }

    /// `None` when nothing limits it.
    fn limit(&self, now: Instant) -> Option<u32> {
        self.reported
            .filter(|(bps, at)| *bps != MAX_WIRE && now.duration_since(*at) < BUDGET_TTL)
            .map(|(bps, _)| bps)
    }

    /// What is there for voice.
    fn budget(&self, now: Instant) -> u32 {
        self.limit(now).map_or(MAX_WIRE, |bps| bps.min(MAX_WIRE))
    }

    /// What is there for videos, once voice has its share.
    fn video_budget(&self, now: Instant) -> u32 {
        self.limit(now)
            .map_or(MAX_VIDEOS, |bps| bps.saturating_sub(MAX_WIRE))
    }
}

/// Most video forwarded to one member, whoever sends it, b/s: what many
/// senders share.
const MAX_VIDEOS: u32 = 2 * MAX_VIDEO;
/// A member whose videos stopped gets them again once there is room for this
/// much of each, more than what stops them: they do not come and go.
const RESUME_VIDEO: u32 = MIN_VIDEO / 2 * 3;

/// Most audio a member's datagram queue may hold, in time: on a congested
/// downlink, newer packets are dropped (and rebuilt by the receiver's
/// FEC/DRED) instead of waiting for seconds behind older ones.
const QUEUE_MS: u64 = 150;
/// Floor of the queue budget, bytes: a few packets, whatever the rate.
const MIN_QUEUE: u64 = 1500;

/// Rate of what is forwarded to one member, measured over 1 s windows, to
/// turn [`QUEUE_MS`] into bytes. Relaxed atomics: an approximate rate is fine.
#[derive(Default)]
pub struct Pace {
    window_start_ms: AtomicU64,
    bytes: AtomicU64,
    /// Bytes per second over the last full window.
    rate: AtomicU64,
    pub dropped: AtomicU64,
    /// When this member last sent voice, and video, ms.
    talked_ms: AtomicU64,
    showed_ms: AtomicU64,
    /// Its downlink has no room for videos: it gets none, and does not hold
    /// back what the others get.
    no_video: AtomicBool,
}

fn now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64
}

impl Pace {
    /// Whether `len` more bytes fit the member's queue budget, with
    /// `queued` bytes already waiting; `now` in ms. Video only gets half of
    /// the queue, so that there is always room for voice, and little ahead
    /// of it.
    fn admit(&self, video: bool, queued: usize, len: usize, now: u64) -> bool {
        let bytes = self.bytes.fetch_add(len as u64, Ordering::Relaxed) + len as u64;
        let start = self.window_start_ms.load(Ordering::Relaxed);
        let elapsed = now.saturating_sub(start);
        if elapsed >= 1000 {
            self.window_start_ms.store(now, Ordering::Relaxed);
            self.bytes.store(0, Ordering::Relaxed);
            self.rate.store(bytes * 1000 / elapsed, Ordering::Relaxed);
        }
        // until a window is measured, a burst-sized budget
        // (or the current window's, once long enough, when a talker joins)
        let mut rate = match self.rate.load(Ordering::Relaxed) {
            0 => 16_000,
            r => r,
        };
        if (200..1000).contains(&elapsed) {
            rate = rate.max(bytes * 1000 / elapsed);
        }
        let share = if video { 2 } else { 1 };
        let budget = (rate * QUEUE_MS / 1000 / share).max(MIN_QUEUE) as usize;
        if queued + len > budget {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }
}

pub struct Room {
    pub id: RoomId,
    pub members: RwLock<Vec<Member>>,
}

impl Room {
    /// Hot path: one read lock, refcounted `Bytes` clones, no allocation.
    /// Returns how many members it was sent to, and how many it was dropped
    /// for (their queue was full).
    pub fn forward(&self, from_conn: u64, data: Bytes) -> (u64, u64) {
        let now = now_ms();
        let video = MediaKind::of(&data) == Some(MediaKind::Video);
        // one timestamped copy, shared by every member
        let data = Bytes::from(hearth_proto::media::stamp(now as u32, &data));
        let (mut sent, mut paced) = (0, 0);
        for m in self.members.read().iter() {
            if m.conn_id == from_conn {
                let last = if video {
                    &m.pace.showed_ms
                } else {
                    &m.pace.talked_ms
                };
                last.store(now, Ordering::Relaxed);
                continue;
            }
            if video && m.pace.no_video.load(Ordering::Relaxed) {
                continue;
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
            m.rate.lock().reported = Some((bps.clamp(MIN_WIRE, MAX_CALL), Instant::now()));
        }
        // the senders' caps at once, not at the next tick
        self.adapt_rates();
    }

    /// Tell each sender the most every other member can take from it: that
    /// member's downlink budget, shared among the members talking to it,
    /// voice first and then video; and the worst loss on their downlinks.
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
        let (budgets, losses): (Vec<u32>, Vec<u32>) = members
            .iter()
            .map(|m| {
                let r = m.rate.lock();
                (r.budget(now), r.loss.pct().min(100))
            })
            .unzip();
        let talking: Vec<bool> = members
            .iter()
            .map(|m| now_ms.saturating_sub(m.pace.talked_ms.load(Ordering::Relaxed)) < 1000)
            .collect();
        let showing: Vec<bool> = members
            .iter()
            .map(|m| now_ms.saturating_sub(m.pace.showed_ms.load(Ordering::Relaxed)) < 1000)
            .collect();
        // what each member can take of each video, if it gets any
        let videos: Vec<Option<u32>> = members
            .iter()
            .enumerate()
            .map(|(j, m)| {
                let senders = (0..members.len())
                    .filter(|&k| k != j && showing[k])
                    .count()
                    .max(1) as u32;
                let each = m.rate.lock().video_budget(now) / senders;
                let without = m.pace.no_video.load(Ordering::Relaxed);
                let enough = each >= if without { RESUME_VIDEO } else { MIN_VIDEO };
                m.pace.no_video.store(!enough, Ordering::Relaxed);
                enough.then_some(each)
            })
            .collect();
        for (i, sender) in members.iter().enumerate() {
            let video = (0..members.len())
                .filter(|&j| j != i)
                .filter_map(|j| videos[j])
                .min()
                // none can take any, or there is nobody
                .unwrap_or(if members.len() > 1 { 0 } else { MAX_VIDEO })
                .min(MAX_VIDEO);
            let cap = (0..members.len())
                .filter(|&j| j != i)
                .map(|j| {
                    let talkers = (0..members.len())
                        .filter(|&k| k != j && (talking[k] || k == i))
                        .count()
                        .max(1) as u32;
                    budgets[j] / talkers
                })
                .min()
                .unwrap_or(MAX_WIRE)
                .clamp(MIN_WIRE, MAX_WIRE);
            let loss = (0..members.len())
                .filter(|&j| j != i)
                .map(|j| losses[j])
                .max()
                .unwrap_or(0);
            let mut st = sender.rate.lock();
            // a message per real change, not per tick of a ramp
            if cap.abs_diff(st.cap_sent) >= 2_000
                || (cap == MAX_WIRE) != (st.cap_sent == MAX_WIRE)
                || video.abs_diff(st.video_sent) >= 20_000
                || (video == MAX_VIDEO) != (st.video_sent == MAX_VIDEO)
                || loss.abs_diff(st.loss_sent) >= 3
                || (loss == 0) != (st.loss_sent == 0)
            {
                st.cap_sent = cap;
                st.video_sent = video;
                st.loss_sent = loss;
                let _ = sender.tx.try_send(ServerMsg::RateCap {
                    room: self.id,
                    bps: cap,
                    video_bps: video,
                    loss_pct: loss as u8,
                });
            }
        }
    }

    fn broadcast_peers(&self) {
        let members = self.members.read();
        let peers: Vec<MemberId> = members.iter().map(|m| m.id).collect();
        for m in members.iter() {
            let _ = m.tx.try_send(ServerMsg::RoomPeers {
                room: self.id,
                peers: peers.clone(),
            });
        }
    }
}

#[derive(Default)]
pub struct Rooms {
    rooms: Mutex<HashMap<RoomId, Arc<Room>>>,
}

impl Rooms {
    /// Rooms in use, and their members all together.
    pub fn counts(&self) -> (usize, usize) {
        let rooms = self.rooms.lock();
        let members = rooms.values().map(|r| r.members.read().len()).sum();
        (rooms.len(), members)
    }

    /// Rate control tick for every call in progress.
    pub fn adapt_rates(&self) {
        let rooms: Vec<Arc<Room>> = self.rooms.lock().values().cloned().collect();
        for r in rooms {
            r.adapt_rates();
        }
    }

    pub fn join(&self, id: RoomId, member: Member) -> Option<Arc<Room>> {
        let room = {
            let mut rooms = self.rooms.lock();
            let room = rooms
                .entry(id)
                .or_insert_with(|| {
                    Arc::new(Room {
                        id,
                        members: RwLock::new(Vec::new()),
                    })
                })
                .clone();
            let mut members = room.members.write();
            members.retain(|m| m.seat != member.seat);
            if members.len() >= MAX_ROOM_SIZE {
                return None;
            }
            members.push(member);
            drop(members);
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
            let mut rooms = self.rooms.lock();
            if rooms
                .get(&room.id)
                .is_some_and(|r| Arc::ptr_eq(r, room) && r.members.read().is_empty())
            {
                rooms.remove(&room.id);
            }
        } else {
            room.broadcast_peers();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A member over an in-memory TLS/TCP session, the peer's end of that
    /// session, and what the relay sends it on its control channel.
    fn member(
        conn_id: u64,
    ) -> (
        Member,
        hearth_proto::tcp::TcpSession,
        mpsc::Receiver<ServerMsg>,
    ) {
        let (a, b) = tokio::io::duplex(1 << 20);
        let idle = Duration::from_secs(60);
        let (relay_end, ..) = hearth_proto::tcp::start(a, 1 << 20, idle);
        let (peer_end, ..) = hearth_proto::tcp::start(b, 1 << 20, idle);
        let (tx, rx) = mpsc::channel(64);
        let m = Member {
            conn_id,
            id: [conn_id as u8; 32],
            seat: [conn_id as u8; 16],
            conn: crate::wire::Wire::Tcp(relay_end),
            tx,
            pace: Pace::default(),
            rate: Mutex::new(DownlinkRate::default()),
        };
        (m, peer_end, rx)
    }

    fn room(members: Vec<Member>) -> Room {
        Room {
            id: [9; 16],
            members: RwLock::new(members),
        }
    }

    /// The caps sent so far, newest last.
    fn caps(rx: &mut mpsc::Receiver<ServerMsg>) -> Vec<u32> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|m| match m {
                ServerMsg::RateCap { bps, .. } => Some(bps),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_reported_budget_holds_for_ten_seconds() {
        let t0 = Instant::now();
        let mut r = DownlinkRate::default();
        assert_eq!(r.budget(t0), MAX_WIRE);
        r.reported = Some((30_000, t0));
        assert_eq!(r.budget(t0), 30_000);
        assert_eq!(r.budget(t0 + Duration::from_millis(9_999)), 30_000);
        assert_eq!(r.budget(t0 + Duration::from_secs(10)), MAX_WIRE);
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
    fn video_caps(rx: &mut mpsc::Receiver<ServerMsg>) -> Vec<u32> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|m| match m {
                ServerMsg::RateCap { video_bps, .. } => Some(video_bps),
                _ => None,
            })
            .collect()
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
        assert_eq!(video_caps(&mut ra), vec![600_000]);
        assert_eq!(video_caps(&mut rb), vec![600_000]);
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
        assert_eq!(video_caps(&mut ra), vec![300_000]);
        // the last step to no limit is always told
        limit(2, MAX_WIRE + 2 * MAX_VIDEO - 2);
        r.adapt_rates_at(t, 10_000);
        assert_eq!(video_caps(&mut ra), vec![MAX_VIDEO - 1]);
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
                .all(|m| m.rate.lock().cap_sent == MAX_WIRE)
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
        assert_eq!(video_caps(&mut ra), vec![MIN_VIDEO], "just enough");
        limit(1, MAX_WIRE + MIN_VIDEO - 1);
        assert_eq!(video_caps(&mut ra), vec![MAX_VIDEO], "C alone counts");
        let video = Bytes::from_static(&[MediaKind::Video as u8; 40]);
        let control = Bytes::from_static(&[MediaKind::Control as u8; 40]);
        assert_eq!(r.forward(1, video), (1, 0));
        assert_eq!(r.forward(1, control.clone()), (2, 0));
        for (p, kinds) in [(&pb, vec![3]), (&pc, vec![2, 3])] {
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
        assert_eq!(video_caps(&mut ra), vec![150_000]);
        // nobody can: the sender stops
        limit(1, 40_000);
        limit(2, 40_000);
        assert_eq!(video_caps(&mut ra).last(), Some(&0));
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
        assert_eq!(r.forward(1, Bytes::from_static(b"opus")), (2, 0));
        for p in [&pb, &pc] {
            let d = tokio::time::timeout(Duration::from_secs(5), p.recv_datagram())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(hearth_proto::media::unstamp(&d).unwrap().1, b"opus");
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
        // A: what B takes, A being its only talker
        assert_eq!(caps(&mut ra), vec![50_000]);
        // B: A's and C's downlinks, each shared by B and A
        assert_eq!(caps(&mut rb), vec![MAX_WIRE / 2]);
        // C: B's downlink, shared by C and A
        assert_eq!(caps(&mut rc), vec![25_000]);
        // the same again: no message
        r.adapt_rates_at(t, now);
        assert!(caps(&mut ra).is_empty() && caps(&mut rb).is_empty() && caps(&mut rc).is_empty());
        // C talks again: B's 50 kb/s is shared by A and C
        r.members.read()[2]
            .pace
            .talked_ms
            .store(now - 999, Ordering::Relaxed);
        r.adapt_rates_at(t, now);
        assert_eq!(caps(&mut ra), vec![25_000]);
        // B's report expires and nobody talks: no cap any more
        r.adapt_rates_at(t + Duration::from_secs(10), now + 5000);
        assert_eq!(caps(&mut ra), vec![MAX_WIRE]);
        assert_eq!(caps(&mut rc), vec![MAX_WIRE]);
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
    fn losses(rx: &mut mpsc::Receiver<ServerMsg>) -> Vec<u8> {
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
        let rooms = Rooms::default();
        assert_eq!(rooms.counts(), (0, 0));
        let (a, _pa, mut ra) = member(1);
        let (b, _pb, mut rb) = member(2);
        let (c, _pc, _rc) = member(3);
        let r = rooms.join([1; 16], a).unwrap();
        rooms.join([1; 16], b).unwrap();
        rooms.join([2; 16], c).unwrap();
        assert_eq!(rooms.counts(), (2, 3));
        // everyone learns who is in the room
        let peers = |rx: &mut mpsc::Receiver<ServerMsg>| {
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
        rooms.adapt_rates();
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
        let rooms = Rooms::default();
        let (m, _p, _rx) = member(1);
        let old = rooms.join([1; 16], m).unwrap();
        // the id now names another room, empty for the moment
        let other = Arc::new(Room {
            id: [1; 16],
            members: RwLock::new(Vec::new()),
        });
        rooms.rooms.lock().insert([1; 16], other.clone());
        rooms.leave(&old, 1);
        assert!(Arc::ptr_eq(&rooms.rooms.lock()[&[1; 16]], &other));
        rooms.leave(&other, 1);
        assert_eq!(rooms.counts(), (0, 0));
    }

    #[tokio::test]
    async fn rooms_are_bounded_and_rejoining_replaces() {
        let rooms = Rooms::default();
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
}
