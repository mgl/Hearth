//! The ids of QUIC connections, which clients put in each packet.
//!
//! quinn's own that can be recognised draw 3 bytes at random. Among those of
//! thousands of clients, the id that comes with the request for a proof of
//! address (`tasks::accept_quic`) is then now and then that of another
//! connection: it gets the packets of the new client, who is never answered.

use aws_lc_rs::hmac;
use hearth_crypto::prims::random;
use quinn::{ConnectionId, ConnectionIdGenerator};
use quinn_proto::InvalidCid;
use std::time::Duration;

/// Two in use are the same once in 10^12.
const DRAWN: usize = 5;
/// Tells ours from most of what is no packet of a client.
const TAG: usize = 3;

/// Ids that only who has the key recognises.
pub struct Ids(hmac::Key);

impl Ids {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(hmac::Key::new(hmac::HMAC_SHA256, key))
    }

    fn with_tag(&self, drawn: [u8; DRAWN]) -> ConnectionId {
        let tag = hmac::sign(&self.0, &drawn);
        let mut id = [0; DRAWN + TAG];
        id[..DRAWN].copy_from_slice(&drawn);
        id[DRAWN..].copy_from_slice(&tag.as_ref()[..TAG]);
        ConnectionId::new(&id)
    }
}

impl ConnectionIdGenerator for Ids {
    fn generate_cid(&mut self) -> ConnectionId {
        self.with_tag(random())
    }

    fn validate(&self, id: &ConnectionId) -> Result<(), InvalidCid> {
        let drawn = id.first_chunk().ok_or(InvalidCid)?;
        match self.with_tag(*drawn) == *id {
            true => Ok(()),
            false => Err(InvalidCid),
        }
    }

    fn cid_len(&self) -> usize {
        DRAWN + TAG
    }

    fn cid_lifetime(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn only_who_has_the_key_recognises_an_id() {
        let mut ids = Ids::new(&[1; 32]);
        let id = ids.generate_cid();
        assert_eq!(id.len(), ids.cid_len());
        assert!(Ids::new(&[1; 32]).validate(&id).is_ok(), "after a restart");
        assert!(Ids::new(&[2; 32]).validate(&id).is_err());
        for i in 0..id.len() {
            let mut other = id.to_vec();
            other[i] ^= 1;
            assert!(ids.validate(&ConnectionId::new(&other)).is_err());
            assert!(ids.validate(&ConnectionId::new(&id[..i])).is_err());
        }
        assert!(ids.cid_lifetime().is_none(), "as long as the connection");
    }

    #[test]
    fn those_of_many_clients_differ() {
        let mut ids = Ids::new(&[1; 32]);
        // with 3 bytes drawn, a dozen would be the same
        let all: HashSet<_> = (0..20_000).map(|_| ids.generate_cid()).collect();
        assert!(all.len() >= 19_999, "{}", all.len());
    }
}
