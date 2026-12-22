//! What the relay sees of a call: a room, and a name for each member. Both
//! come from the call's id, which only those invited know: they recognise
//! each other by them, and the relay recognises nobody.

use crate::api::CallId;
use hearth_crypto::prims::{random, sha256};
use hearth_proto::{IdentityKey, MemberId, RoomId};

pub fn room(call: &CallId) -> RoomId {
    sha256(&[b"hearth-call-room-v1", call])[..16]
        .try_into()
        .unwrap()
}

/// A new name for `me` in this call: a nonce, and a hash only the others can
/// check. A group's calls all have the same id: the nonce keeps the relay
/// from recognising who comes back.
pub fn member(call: &CallId, me: &IdentityKey) -> MemberId {
    name(call, &random(), me)
}

pub fn is_member(call: &CallId, member: &MemberId, id: &IdentityKey) -> bool {
    name(call, member.first_chunk().unwrap(), id) == *member
}

fn name(call: &CallId, nonce: &[u8; 16], id: &IdentityKey) -> MemberId {
    let hash = sha256(&[b"hearth-call-member-v1", call, nonce, id]);
    let mut name = [0; 32];
    name[..16].copy_from_slice(nonce);
    name[16..].copy_from_slice(&hash[..16]);
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_who_knows_the_call_recognises_its_members() {
        let (call, other): (CallId, CallId) = (random(), random());
        let (me, peer) = (random(), random());
        let m = member(&call, &me);
        assert!(is_member(&call, &m, &me));
        assert!(!is_member(&call, &m, &peer));
        assert!(!is_member(&other, &m, &me));
        assert_ne!(member(&call, &me), m, "a new name each time");
        assert_ne!(room(&call), room(&other));
        assert_eq!(room(&call), room(&call));
        assert_ne!(room(&call)[..], call[..16]);
    }
}
