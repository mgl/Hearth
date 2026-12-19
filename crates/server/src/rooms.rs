//! Call rooms: forward sealed media datagrams to the other members.

use bytes::Bytes;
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
    pub conn: web_transport_quinn::Session,
    pub tx: mpsc::Sender<ServerMsg>,
    pub pace: Pace,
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
}

fn now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64
}

impl Pace {
    /// Whether `len` more bytes fit the member's queue budget.
    fn admit(&self, conn: &web_transport_quinn::Session, len: usize) -> bool {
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
        let queued =
            crate::tls::DATAGRAM_SEND_BUFFER.saturating_sub(conn.datagram_send_buffer_space());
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
        for m in self.members.read().iter() {
            // Datagrams are unreliable by design; drop on any error or when
            // the member's queue already holds QUEUE_MS of audio.
            if m.conn_id != from_conn && m.pace.admit(&m.conn, data.len()) {
                let _ = m.conn.send_datagram(data.clone());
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
