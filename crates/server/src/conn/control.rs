//! What a client asks for on its control stream.

use super::CurrentRoom;
use crate::Shared;
use crate::cluster::front;
use crate::limits::*;
use crate::networks::{MESSAGE_COST, Network};
use crate::rooms::Member;
use crate::sessions::Session;
use crate::store::StoredBundle;
use crate::telemetry::METRICS;
use crate::wire::Wire;
use anyhow::{Result, anyhow, bail};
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
/// So many cost as much as another request.
const ACKS_PER_FRAME: f64 = 100.0;

/// Who is at the other end.
#[derive(Clone, Copy)]
pub(super) struct Client {
    pub conn_id: u64,
    pub network: Network,
    /// Whether the relay has a bundle of the identity that signed in.
    pub published: bool,
}

/// One connection, as its requests see it.
pub(super) struct Control<'a> {
    shared: &'a Arc<Shared>,
    conn: &'a Wire,
    client: Client,
    tx: &'a mpsc::Sender<ServerMsg>,
    /// Attachment chunks, written after what waits in `tx`.
    bulk_tx: &'a mpsc::Sender<ServerMsg>,
    room: &'a CurrentRoom,
    /// Paces the requests.
    frames: TokenBucket,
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
        client: Client,
        tx: &'a mpsc::Sender<ServerMsg>,
        bulk_tx: &'a mpsc::Sender<ServerMsg>,
        room: &'a CurrentRoom,
    ) -> Self {
        let files = shared.blobs.limits.read().rate as f64;
        Self {
            shared,
            conn,
            client,
            tx,
            bulk_tx,
            room,
            frames: TokenBucket::new(CONTROL_RATE.0, CONTROL_RATE.1),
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
        let mut scratch = Vec::with_capacity(4096);
        while let Some(msg) = read_frame::<_, ClientMsg>(recv, &mut scratch).await? {
            // attachment transfers are paced by their bytes instead
            let transfer = matches!(msg, ClientMsg::BlobPut { .. } | ClientMsg::BlobGet { .. });
            if !transfer {
                // Later rather than never: a client may have hundreds of
                // messages to send at once, as when it leaves a call in a
                // large group. It is not read meanwhile, which slows it down.
                self.frames.take_when_ready(1.0).await;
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

    async fn signed_in(&mut self, me: &Session, msg: ClientMsg) -> Result<()> {
        match msg {
            ClientMsg::GetTokens { req, blinded } => {
                let granted = self.grant(me, blinded).await;
                let tokens = |Grant { evaluated, proof }| ServerMsg::Tokens {
                    req,
                    evaluated,
                    proof,
                };
                self.answer(req, granted.map(tokens))
            }
            ClientMsg::PublishBundle {
                key,
                signed_prekey,
                pass,
            } => {
                // the relay serves no other
                if verify_signed_prekey(&me.identity, &key, &signed_prekey).is_err() {
                    return self.refuse(0, ErrorCode::BadRequest);
                }
                let now = now_millis();
                if !self.client.published {
                    let config = self.shared.config.read().clone();
                    let new = self
                        .shared
                        .networks
                        .new_identity(self.client.network, &config, now);
                    if let Err(code) = new {
                        return self.refuse(0, code);
                    }
                    self.client.published = true;
                }
                let bundle = StoredBundle {
                    key: *key,
                    spk: *signed_prekey,
                    pass,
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
                if !self.client.published {
                    return self.refuse(0, ErrorCode::BadRequest);
                }
                front::upload_one_time(self.shared, me.identity, keys).await;
                Ok(())
            }
            ClientMsg::Ack { ids } => {
                if ids.len() <= ACKS_MAX {
                    // each is looked up
                    self.frames
                        .take_when_ready(ids.len() as f64 / ACKS_PER_FRAME)
                        .await;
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
                self.answer(req, sent.map(|full| ServerMsg::Sent { req, full }))
            }
            ClientMsg::Signal { to, payload } => self.signal(to, payload),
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
                    r.set_downlink(self.client.conn_id, bps);
                }
                Ok(())
            }
            _ => self.refuse(0, ErrorCode::BadRequest),
        }
    }

    /// Tokens for the identity, within what its network may have.
    async fn grant(&self, me: &Session, mut blinded: Vec<[u8; 32]>) -> Result<Grant, ErrorCode> {
        if blinded.is_empty() || blinded.len() > TOKEN_BATCH {
            return Err(ErrorCode::BadRequest);
        }
        let (networks, now) = (&self.shared.networks, now_millis());
        let config = self.shared.config.read().clone();
        let taken = networks.take_tokens(self.client.network, blinded.len(), &config, now);
        if taken == 0 {
            return Err(ErrorCode::NetworkLimit);
        }
        blinded.truncate(taken);
        let granted = front::grant_tokens(self.shared, me.identity, blinded).await;
        let got = granted.as_ref().map_or(0, |g| g.evaluated.len());
        networks.untake_tokens(self.client.network, taken.saturating_sub(got), now);
        granted
    }

    /// Who has no room for it.
    async fn send(
        &mut self,
        to: Vec<Recipient>,
        payload: Vec<u8>,
    ) -> Result<Vec<IdentityKey>, ErrorCode> {
        if payload.len() > MAX_PAYLOAD || to.len() > MAX_RECIPIENTS || to.is_empty() {
            return Err(ErrorCode::TooLarge);
        }
        let bytes = cost(&to, &payload);
        if !self.bytes.take(bytes as f64) {
            return Err(ErrorCode::RateLimited);
        }
        let (networks, now) = (&self.shared.networks, now_millis());
        if !networks.may_store(self.client.network, bytes, self.shared.store.free(), now) {
            return Err(ErrorCode::NetworkLimit);
        }
        let each = payload.len() as u64 + MESSAGE_COST;
        let sent = front::send(self.shared, distinct(to), payload.into()).await?;
        networks.stored(self.client.network, sent.waiting as u64 * each, now);
        Ok(sent.full)
    }

    fn signal(&mut self, to: Vec<Recipient>, payload: Vec<u8>) -> Result<()> {
        if payload.len() > MAX_SIGNAL || to.len() > MAX_RECIPIENTS {
            return self.refuse(0, ErrorCode::TooLarge);
        }
        if !self.bytes.take(cost(&to, &payload) as f64) {
            return self.refuse(0, ErrorCode::RateLimited);
        }
        front::signal(self.shared, distinct(to), &payload.into());
        Ok(())
    }

    fn join(&self, room: RoomId, member: MemberId, seat: [u8; 16]) -> Result<()> {
        self.leave();
        let member = Member {
            conn_id: self.client.conn_id,
            network: self.client.network,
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
            front::leave(self.shared, &old, self.client.conn_id);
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

fn distinct(to: Vec<Recipient>) -> Vec<Recipient> {
    let mut seen = HashSet::with_capacity(to.len());
    to.into_iter().filter(|r| seen.insert(r.who)).collect()
}

/// What `payload` takes, with a copy for each recipient.
fn cost(to: &[Recipient], payload: &[u8]) -> u64 {
    to.len() as u64 * (payload.len() as u64 + MESSAGE_COST)
}

fn count_blob_bytes(bytes: usize, direction: &'static str) {
    let direction = KeyValue::new("direction", direction);
    METRICS.blob_bytes.add(bytes as u64, &[direction]);
}
