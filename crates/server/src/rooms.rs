//! Call rooms: forward sealed media datagrams to the other members.

use bytes::Bytes;
use hearth_proto::rate::{MAX_WIRE, MIN_WIRE};
use hearth_proto::{IdentityKey, MAX_ROOM_SIZE, RoomId, ServerMsg};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use tokio::sync::mpsc;

pub struct Member {
    pub conn_id: u64,
    pub identity: IdentityKey,
    pub conn: crate::wire::Wire,
    pub tx: mpsc::Sender<ServerMsg>,
    pub pace: Pace,
    pub rate: Mutex<DownlinkRate>,
}

/// What a member's downlink can take, as it reported it
/// ([`ClientMsg::DownlinkBudget`](hearth_proto::ClientMsg)), and the cap last
/// sent to it as a sender.
pub struct DownlinkRate {
    reported: Option<(u32, Instant)>,
    cap_sent: u32,
}

impl Default for DownlinkRate {
    fn default() -> Self {
        Self {
            reported: None,
            cap_sent: MAX_WIRE,
        }
    }
}

/// A budget not refreshed for this long no longer holds (the member's
/// client reports changes, and at least every few seconds while capped).
const BUDGET_TTL: std::time::Duration = std::time::Duration::from_secs(10);

impl DownlinkRate {
    fn budget(&self, now: Instant) -> u32 {
        match self.reported {
            Some((bps, at)) if now.duration_since(at) < BUDGET_TTL => bps,
            _ => MAX_WIRE,
        }
    }
}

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
    /// When this member last sent media, ms.
    talked_ms: AtomicU64,
}

fn now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64
}

impl Pace {
    /// Whether `len` more bytes fit the member's queue budget.
    fn admit(&self, conn: &crate::wire::Wire, len: usize) -> bool {
        let now = now_ms();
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
        let budget = (rate * QUEUE_MS / 1000).max(MIN_QUEUE) as usize;
        let queued = conn.queued();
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
    pub fn forward(&self, from_conn: u64, data: Bytes) {
        // one timestamped copy, shared by every member
        let data = Bytes::from(hearth_proto::media::stamp(now_ms() as u32, &data));
        let (mut sent, mut paced) = (0, 0);
        for m in self.members.read().iter() {
            if m.conn_id == from_conn {
                m.pace.talked_ms.store(now_ms(), Ordering::Relaxed);
                continue;
            }
            // Datagrams are unreliable by design; drop on any error or when
            // the member's queue already holds QUEUE_MS of audio.
            if m.pace.admit(&m.conn, data.len()) {
                let _ = m.conn.send_datagram(data.clone());
                sent += 1;
            } else {
                paced += 1;
            }
        }
        let t = &crate::telemetry::METRICS;
        t.datagrams_out.add(sent, &[]);
        if paced > 0 {
            t.datagrams_dropped
                .add(paced, &[opentelemetry::KeyValue::new("reason", "pacing")]);
        }
    }

    /// A member's report of what its downlink can take.
    pub fn set_downlink(&self, conn_id: u64, bps: u32) {
        if let Some(m) = self.members.read().iter().find(|m| m.conn_id == conn_id) {
            m.rate.lock().reported = Some((bps.clamp(MIN_WIRE, MAX_WIRE), Instant::now()));
        }
        // the senders' caps at once, not at the next tick
        self.adapt_rates();
    }

    /// Tell each sender the most every other member can take from it: that
    /// member's downlink budget, shared among the members talking to it.
    fn adapt_rates(&self) {
        let members = self.members.read();
        let now = Instant::now();
        let now_ms = now_ms();
        let budgets: Vec<u32> = members.iter().map(|m| m.rate.lock().budget(now)).collect();
        let talking: Vec<bool> = members
            .iter()
            .map(|m| now_ms.saturating_sub(m.pace.talked_ms.load(Ordering::Relaxed)) < 1000)
            .collect();
        for (i, sender) in members.iter().enumerate() {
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
            let mut st = sender.rate.lock();
            // a message per real change, not per tick of a ramp
            if cap.abs_diff(st.cap_sent) >= 2_000 || (cap == MAX_WIRE) != (st.cap_sent == MAX_WIRE)
            {
                st.cap_sent = cap;
                let _ = sender.tx.try_send(ServerMsg::RateCap {
                    room: self.id,
                    bps: cap,
                });
            }
        }
    }

    fn broadcast_peers(&self) {
        let members = self.members.read();
        let peers: Vec<IdentityKey> = members.iter().map(|m| m.identity).collect();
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
            members.retain(|m| m.identity != member.identity);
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
