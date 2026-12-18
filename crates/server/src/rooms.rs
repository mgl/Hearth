//! Call rooms: forward sealed media datagrams to the other members.

use bytes::Bytes;
use hearth_proto::{IdentityKey, MAX_ROOM_SIZE, RoomId, ServerMsg};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc;

pub struct Member {
    pub conn_id: u64,
    pub identity: IdentityKey,
    pub conn: web_transport_quinn::Session,
    pub tx: mpsc::Sender<ServerMsg>,
}

pub struct Room {
    pub id: RoomId,
    pub members: RwLock<Vec<Member>>,
}

impl Room {
    /// Hot path: one read lock, refcounted `Bytes` clones, no allocation.
    pub fn forward(&self, from_conn: u64, data: Bytes) {
        for m in self.members.read().iter() {
            if m.conn_id != from_conn {
                // Datagrams are unreliable by design; drop on any error/backpressure.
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
