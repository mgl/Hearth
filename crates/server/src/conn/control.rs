//! What a client asks for on its control stream.

use super::CurrentRoom;
use crate::Shared;
use crate::cluster::front;
use crate::limits::*;
use crate::rooms::Member;
use crate::sessions::Session;
use crate::store::StoredBundle;
use crate::telemetry::METRICS;
use crate::wire::Wire;
use anyhow::{Result, anyhow, bail};
use hearth_crypto::identity::verify_identity_x;
use hearth_crypto::token::Grant;
use hearth_crypto::x3dh::verify_signed_prekey;
use hearth_proto::frame::read_frame;
use hearth_proto::*;
use opentelemetry::KeyValue;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::io::AsyncRead;
use tokio::sync::mpsc;

/// The acknowledgements taken in one frame.
const ACKS_MAX: usize = 10_000;

/// One connection, as its requests see it.
pub(super) struct Control<'a> {
    shared: &'a Arc<Shared>,
    conn: &'a Wire,
    conn_id: u64,
    tx: &'a mpsc::Sender<ServerMsg>,
    /// Attachment chunks, written after what waits in `tx`.
    bulk_tx: &'a mpsc::Sender<ServerMsg>,
    room: &'a CurrentRoom,
    /// Paces the messages sent, by their size for each recipient.
    bytes: TokenBucket,
    /// Paces the attachments, up and down together: requests wait rather than
    /// fail.
    blob_bytes: TokenBucket,
}

impl<'a> Control<'a> {
    pub(super) fn new(
        shared: &'a Arc<Shared>,
        conn: &'a Wire,
        conn_id: u64,
        tx: &'a mpsc::Sender<ServerMsg>,
        bulk_tx: &'a mpsc::Sender<ServerMsg>,
        room: &'a CurrentRoom,
    ) -> Self {
        let files = shared.blobs.limits.read().rate as f64;
        Self {
            shared,
            conn,
            conn_id,
            tx,
            bulk_tx,
            room,
            bytes: TokenBucket::new(BYTES_RATE.0, BYTES_RATE.1),
            blob_bytes: TokenBucket::new(files, files),
        }
    }

    /// Answer requests until the client leaves. `me`: the session of a
    /// signed-in connection, None on an anonymous one. Sending, fetching
    /// bundles and files are for anonymous connections only, so that clients
    /// never tell the relay who does them; the rest acts as the connection's
    /// identity.
    pub(super) async fn run<R: AsyncRead + Unpin>(
        mut self,
        me: Option<&Session>,
        recv: &mut R,
    ) -> Result<()> {
        let mut frames = TokenBucket::new(CONTROL_RATE.0, CONTROL_RATE.1);
        let mut scratch = Vec::with_capacity(4096);
        while let Some(msg) = read_frame::<_, ClientMsg>(recv, &mut scratch).await? {
            // attachment transfers are paced by their bytes instead
            let transfer = matches!(msg, ClientMsg::BlobPut { .. } | ClientMsg::BlobGet { .. });
            if !transfer && !frames.take(1.0) {
                self.refuse(0, ErrorCode::RateLimited)?;
                continue;
            }
            match (msg, me) {
                (
                    ClientMsg::Hello { .. }
                    | ClientMsg::WebHello { .. }
                    | ClientMsg::Challenge
                    | ClientMsg::Anonymous { .. },
                    _,
                ) => bail!("duplicate hello"),
                (ClientMsg::Ping { t }, _) => self.reply(ServerMsg::Pong { t })?,
                (msg, Some(me)) => self.signed_in(me, msg).await?,
                (msg, None) => self.anonymous(msg).await?,
            }
        }
        Ok(())
    }

    async fn signed_in(&self, me: &Session, msg: ClientMsg) -> Result<()> {
        match msg {
            ClientMsg::GetTokens { req, blinded } => {
                let granted = front::grant_tokens(self.shared, me.identity, blinded).await;
                let tokens = |Grant { evaluated, proof }| ServerMsg::Tokens {
                    req,
                    evaluated,
                    proof,
                };
                self.answer(req, granted.map(tokens))
            }
            ClientMsg::PublishBundle {
                identity_x,
                identity_x_sig,
                signed_prekey,
            } => {
                if !signed_by(&me.identity, &identity_x, &identity_x_sig, &signed_prekey) {
                    return self.refuse(0, ErrorCode::BadRequest);
                }
                let now = now_millis();
                let bundle = StoredBundle {
                    identity_x,
                    identity_x_sig,
                    spk: *signed_prekey,
                    published: now,
                    last_seen: now,
                };
                front::publish(self.shared, me.identity, bundle).await;
                Ok(())
            }
            ClientMsg::UploadOneTime { keys } => {
                if keys.len() > MAX_ONE_TIME_PREKEYS {
                    return self.refuse(0, ErrorCode::TooLarge);
                }
                front::upload_one_time(self.shared, me.identity, keys).await;
                Ok(())
            }
            ClientMsg::Ack { ids } => {
                if ids.len() <= ACKS_MAX {
                    front::acknowledged(self.shared, me, ids);
                }
                Ok(())
            }
            _ => self.refuse(0, ErrorCode::BadRequest),
        }
    }

    async fn anonymous(&mut self, msg: ClientMsg) -> Result<()> {
        match msg {
            ClientMsg::FetchBundle { req, identity } => {
                let bundle = front::fetch_bundle(self.shared, identity).await;
                self.reply(ServerMsg::Bundle { req, bundle })
            }
            ClientMsg::Send { req, to, payload } => {
                let sent = self.send(to, payload).await;
                self.answer(req, sent.map(|()| ServerMsg::Sent { req }))
            }
            ClientMsg::GetTokenKey { req } => {
                let key = self.shared.tokens.key(now_millis());
                self.reply(ServerMsg::TokenKey { req, key })
            }
            ClientMsg::PutRecord { req, record, token } => {
                let stored = front::put_record(self.shared, *record, token).await;
                self.answer(req, stored.map(|()| ServerMsg::RecordStored { req }))
            }
            ClientMsg::GetRecord { req, slot } => {
                let data = front::get_record(self.shared, slot).await;
                self.reply(ServerMsg::Record { req, data })
            }
            ClientMsg::BlobCreate { req, size, tokens } => {
                let blob = front::create_blob(self.shared, size, tokens).await;
                self.answer(req, blob.map(|blob| ServerMsg::BlobCreated { req, blob }))
            }
            ClientMsg::BlobPut {
                req,
                blob,
                index,
                data,
            } => {
                let len = data.len().min(BLOB_CHUNK);
                self.blob_bytes.take_when_ready(len.max(1024) as f64).await;
                let stored = front::put_blob(self.shared, blob, index, data).await;
                if stored.is_ok() {
                    count_blob_bytes(len, "upload");
                }
                self.answer(req, stored.map(|()| ServerMsg::BlobStored { req }))
            }
            ClientMsg::BlobGet { req, blob, index } => {
                self.blob_bytes.take_when_ready(BLOB_CHUNK as f64).await;
                match front::get_blob(self.shared, blob, index).await {
                    Ok(data) => {
                        count_blob_bytes(data.len(), "download");
                        // waits while the reader is slow: backpressure on
                        // this connection only
                        self.bulk_tx.send(ServerMsg::BlobData { req, data }).await?;
                        Ok(())
                    }
                    Err(code) => self.refuse(req, code),
                }
            }
            ClientMsg::JoinRoom { room, member, seat } => self.join(room, member, seat),
            ClientMsg::LeaveRoom => {
                self.leave();
                Ok(())
            }
            ClientMsg::DownlinkBudget { bps } => {
                if let Some(r) = self.room.lock().clone() {
                    r.set_downlink(self.conn_id, bps);
                }
                Ok(())
            }
            _ => self.refuse(0, ErrorCode::BadRequest),
        }
    }

    async fn send(&mut self, to: Vec<IdentityKey>, payload: Vec<u8>) -> Result<(), ErrorCode> {
        if payload.len() > MAX_PAYLOAD || to.len() > MAX_RECIPIENTS || to.is_empty() {
            return Err(ErrorCode::TooLarge);
        }
        if !self.bytes.take((payload.len() * to.len()) as f64) {
            return Err(ErrorCode::RateLimited);
        }
        let mut seen = HashSet::with_capacity(to.len());
        let to = to.into_iter().filter(|r| seen.insert(*r)).collect();
        front::send(self.shared, to, payload.into()).await
    }

    fn join(&self, room: RoomId, member: MemberId, seat: [u8; 16]) -> Result<()> {
        self.leave();
        let member = Member {
            conn_id: self.conn_id,
            id: member,
            seat,
            conn: self.conn.clone(),
            tx: self.tx.clone(),
            pace: Default::default(),
            rate: Default::default(),
            joined: now_millis(),
        };
        let Some(joined) = front::join(self.shared, room, member) else {
            return self.refuse(0, ErrorCode::RoomFull);
        };
        *self.room.lock() = Some(joined);
        Ok(())
    }

    fn leave(&self) {
        if let Some(old) = self.room.lock().take() {
            front::leave(self.shared, &old, self.conn_id);
        }
    }

    /// `answer`, or why the request `req` is refused.
    fn answer(&self, req: u32, answer: Result<ServerMsg, ErrorCode>) -> Result<()> {
        match answer {
            Ok(m) => self.reply(m),
            Err(code) => self.refuse(req, code),
        }
    }

    fn refuse(&self, req: u32, code: ErrorCode) -> Result<()> {
        let label = KeyValue::new("code", format!("{code:?}"));
        METRICS.refusals.add(1, &[label]);
        self.reply(ServerMsg::Error { req, code })
    }

    fn reply(&self, m: ServerMsg) -> Result<()> {
        self.tx.try_send(m).map_err(|_| anyhow!("outbox full"))
    }
}

fn count_blob_bytes(bytes: usize, direction: &'static str) {
    let direction = KeyValue::new("direction", direction);
    METRICS.blob_bytes.add(bytes as u64, &[direction]);
}

/// Whether `identity` signed both keys of a bundle: the relay serves no other.
fn signed_by(identity: &IdentityKey, x: &[u8; 32], x_sig: &[u8; 64], spk: &SignedPrekey) -> bool {
    verify_identity_x(identity, x, x_sig).is_ok() && verify_signed_prekey(identity, spk).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::identity::Identity;
    use hearth_crypto::x3dh::PrekeyStore;

    #[test]
    fn bundles_need_both_signatures() {
        let me = Identity::generate();
        let spk = PrekeyStore::new(0).signed_prekey(&me);
        let (x, x_sig) = (me.x.public, me.x_sig);
        assert!(signed_by(&me.public, &x, &x_sig, &spk));
        let mut bad_spk = spk.clone();
        bad_spk.sig[0] ^= 1;
        assert!(!signed_by(&me.public, &x, &x_sig, &bad_spk));
        let mut bad_x = x_sig;
        bad_x[0] ^= 1;
        assert!(!signed_by(&me.public, &x, &bad_x, &spk));
        let other = Identity::generate();
        assert!(!signed_by(&other.public, &x, &x_sig, &spk));
    }
}
