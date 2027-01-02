//! What a client asks for on its control stream.

use super::files::{Chunk, Files};
use super::{CurrentRoom, door};
use crate::Shared;
use crate::cluster::front;
use crate::conduct::{Faults, weight};
use crate::limits::*;
use crate::members;
use crate::networks::Network;
use crate::outbox::Outbox;
use crate::rooms::Member;
use crate::sessions::Session;
use crate::store::StoredBundle;
use crate::telemetry::METRICS;
use crate::wire::Wire;
use anyhow::{Result, bail};
use clos_crypto::token::Grant;
use clos_crypto::x3dh::verify_signed_prekey;
use clos_proto::frame::read_frame;
use clos_proto::lists::Lists;
use clos_proto::*;
use opentelemetry::KeyValue;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;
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
    tx: &'a Outbox,
    /// Attachment chunks, written after what waits in `tx`.
    bulk_tx: &'a mpsc::Sender<ServerMsg>,
    room: &'a CurrentRoom,
    /// From the first request for a chunk on.
    files: Option<Files>,
    /// Paces the requests.
    frames: TokenBucket,
    /// Paces the messages sent, by their size for each recipient.
    bytes: TokenBucket,
    /// Whether requests have a weight, and faults count.
    checks: bool,
    faults: Faults,
    /// The recipients of its last messages.
    lists: Lists,
}

impl<'a> Control<'a> {
    pub(super) fn new(
        shared: &'a Arc<Shared>,
        conn: &'a Wire,
        client: Client,
        tx: &'a Outbox,
        bulk_tx: &'a mpsc::Sender<ServerMsg>,
        room: &'a CurrentRoom,
    ) -> Self {
        let checks = shared.config.read().connections.check_clients;
        Self {
            shared,
            conn,
            client,
            tx,
            bulk_tx,
            room,
            files: None,
            frames: TokenBucket::new(CONTROL_RATE.0, CONTROL_RATE.1),
            bytes: TokenBucket::new(BYTES_RATE.0, BYTES_RATE.1),
            checks,
            faults: Faults::new(checks),
            lists: Lists::default(),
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
                let weight = if self.checks { weight(&msg) } else { 1.0 };
                self.frames.take_when_ready(weight).await;
            }
            let (kind, started) = (timed(&msg), Instant::now());
            self.handle(me, msg).await?;
            self.faults.check()?;
            if let Some(kind) = kind {
                let (kind, took) = (KeyValue::new("request", kind), started.elapsed());
                METRICS.request_time.record(took.as_secs_f64(), &[kind]);
                self.shared.health.requests.request(took);
            }
        }
        Ok(())
    }

    async fn handle(&mut self, me: Option<&Session>, msg: ClientMsg) -> Result<()> {
        match (msg, me) {
            (
                ClientMsg::Hello { .. }
                | ClientMsg::WebHello { .. }
                | ClientMsg::Challenge
                | ClientMsg::Anonymous { .. },
                _,
            ) => bail!("duplicate hello"),
            (ClientMsg::Ping { t }, _) => self.reply(ServerMsg::Pong { t }),
            (msg, Some(me)) => self.signed_in(me, msg).await,
            (msg, None) => self.anonymous(msg).await,
        }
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
            ClientMsg::GetEntries { req, blinded } => {
                // there are none at a relay that is not private
                if me.standing().is_none() {
                    return self.refuse(req, ErrorCode::BadRequest);
                }
                let granted = front::grant_tokens(self.shared, me.identity, blinded, true).await;
                let tokens = |Grant { evaluated, proof }| ServerMsg::Tokens {
                    req,
                    evaluated,
                    proof,
                };
                self.answer(req, granted.map(tokens))
            }
            ClientMsg::MyDevices { devices, ticket } => {
                // as for a person, at a relay that is not private
                if me.standing().is_none() {
                    return Ok(());
                }
                let vouched = members::vouch(self.shared, &me.identity, &devices, ticket).await;
                vouched.or_else(|code| self.refuse(0, code))
            }
            ClientMsg::GetMembers { req, after } => {
                if me.standing() != Some(Standing::Operator) {
                    return self.refuse(req, ErrorCode::NotOperator);
                }
                let (members, more) = self.shared.members.page(after.as_ref());
                self.reply(ServerMsg::Members { req, members, more })
            }
            ClientMsg::Decide { req, who, what } => {
                if me.standing() != Some(Standing::Operator) {
                    return self.refuse(req, ErrorCode::NotOperator);
                }
                let decided = members::decide(self.shared, Some(&me.identity), who, what).await;
                self.answer(req, decided.map(|()| ServerMsg::Decided { req }))
            }
            ClientMsg::RefuseAll { req } => {
                if me.standing() != Some(Standing::Operator) {
                    return self.refuse(req, ErrorCode::NotOperator);
                }
                let refused = members::refuse_all(self.shared).await;
                self.answer(req, refused.map(|_| ServerMsg::Decided { req }))
            }
            ClientMsg::PublishBundle {
                key,
                signed_prekey,
                pass,
                wake,
            } => {
                // the relay serves no other
                if verify_signed_prekey(&me.identity, &key, &signed_prekey).is_err() {
                    return self.fault(ErrorCode::BadRequest);
                }
                let now = now_millis();
                if !self.client.published {
                    let networks = &self.shared.networks;
                    let new = {
                        let config = self.shared.config.read();
                        networks.new_identity(self.client.network, &config, now)
                    };
                    if let Err(code) = new {
                        return self.refuse(0, code);
                    }
                    self.client.published = true;
                }
                let known = wake.as_ref().is_none_or(|w| self.shared.waker.takes(w));
                let bundle = StoredBundle {
                    key: *key,
                    spk: *signed_prekey,
                    pass,
                    published: now,
                    last_seen: now,
                    wake: wake.filter(|_| known),
                };
                front::publish(self.shared, me.identity, bundle).await;
                match known {
                    true => Ok(()),
                    false => self.refuse(0, ErrorCode::NoWaking),
                }
            }
            ClientMsg::UploadOneTime { keys } => {
                if keys.len() > MAX_ONE_TIME_PREKEYS {
                    return self.fault(ErrorCode::TooLarge);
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
                    self.frames.take_when_ready(ack_cost(ids.len())).await;
                    front::acknowledged(self.shared, me, ids);
                }
                Ok(())
            }
            _ => self.fault(ErrorCode::BadRequest),
        }
    }

    async fn anonymous(&mut self, msg: ClientMsg) -> Result<()> {
        match msg {
            // only when it was asked to: looking at a token takes a while
            ClientMsg::Enter { .. } if !self.shared.members.asked(self.client.conn_id) => Ok(()),
            ClientMsg::Enter { token } => match door::check(self.shared, token).await {
                Some(as_of) => {
                    self.shared.members.came_again(self.client.conn_id, as_of);
                    Ok(())
                }
                None => {
                    let key = self.shared.members.entry_key();
                    self.reply(ServerMsg::Entry { key })
                }
            },
            ClientMsg::FetchBundle { req, identity } => {
                let bundle = front::fetch_bundle(self.shared, identity).await;
                self.reply(ServerMsg::Bundle { req, bundle })
            }
            ClientMsg::Send { req, to, payload } => {
                self.lists.keep(req, to.iter().map(Recipient::address));
                let sent = self.send(to, payload).await;
                self.answer(req, sent.map(|full| ServerMsg::Sent { req, full }))
            }
            ClientMsg::SendAgain {
                req,
                list,
                tags,
                payload,
            } => {
                let Some(to) = self.lists.again(list) else {
                    // it served too long ago: no fault of the app
                    return self.refuse(req, ErrorCode::NotFound);
                };
                if to.len() != tags.len() {
                    self.faults.add();
                    return self.refuse(req, ErrorCode::BadRequest);
                }
                let to = to.iter().zip(tags).map(|(a, tag)| a.with(tag)).collect();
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
                if data.len() > BLOB_CHUNK {
                    self.faults.add();
                }
                let put = Chunk::Put {
                    req,
                    blob,
                    index,
                    data,
                };
                self.files().ask(put).await
            }
            ClientMsg::BlobGet { req, blob, index } => {
                self.files().ask(Chunk::Get { req, blob, index }).await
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
            ClientMsg::WatchVideos(on) => {
                if let Some(r) = self.room.lock().clone() {
                    r.set_watching(self.client.conn_id, on);
                }
                Ok(())
            }
            ClientMsg::VideoSizes(sizes) => {
                // no app names more members than a room holds
                if sizes.len() > MAX_ROOM_SIZE {
                    self.faults.add();
                }
                if let Some(r) = self.room.lock().clone() {
                    r.set_sizes(self.client.conn_id, sizes);
                }
                Ok(())
            }
            _ => self.fault(ErrorCode::BadRequest),
        }
    }

    /// Tokens for the identity, within what its network may have.
    async fn grant(
        &mut self,
        me: &Session,
        mut blinded: Vec<[u8; 32]>,
    ) -> Result<Grant, ErrorCode> {
        if blinded.is_empty() || blinded.len() > TOKEN_BATCH {
            self.faults.add();
            return Err(ErrorCode::BadRequest);
        }
        let (networks, now) = (&self.shared.networks, now_millis());
        let taken = {
            let config = self.shared.config.read();
            networks.take_tokens(self.client.network, blinded.len(), &config, now)
        };
        if taken == 0 {
            return Err(ErrorCode::NetworkLimit);
        }
        blinded.truncate(taken);
        let granted = front::grant_tokens(self.shared, me.identity, blinded, false).await;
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
            self.faults.add();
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
        let each = (payload.len() + MESSAGE_COST) as u64;
        let sent = front::send(self.shared, distinct(to), payload.into()).await?;
        networks.stored(self.client.network, sent.waiting as u64 * each, now);
        Ok(sent.full)
    }

    fn signal(&mut self, to: Vec<Recipient>, payload: Vec<u8>) -> Result<()> {
        if payload.len() > MAX_SIGNAL || to.len() > MAX_RECIPIENTS {
            return self.fault(ErrorCode::TooLarge);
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
            slot: 0,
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

    fn files(&mut self) -> &Files {
        self.files.get_or_insert_with(|| {
            let (tx, bulk_tx) = (self.tx.clone(), self.bulk_tx.clone());
            Files::start(self.shared.clone(), tx, bulk_tx)
        })
    }

    fn answer(&self, req: u32, result: Result<ServerMsg, ErrorCode>) -> Result<()> {
        answer(self.tx, req, result)
    }

    /// Refuse what no app of ours asks for.
    fn fault(&mut self, code: ErrorCode) -> Result<()> {
        self.faults.add();
        self.refuse(0, code)
    }

    fn refuse(&self, req: u32, code: ErrorCode) -> Result<()> {
        answer(self.tx, req, Err(code))
    }

    fn reply(&self, m: ServerMsg) -> Result<()> {
        reply(self.tx, m)
    }
}

/// Send `result`, or why the request `req` is refused.
pub(super) fn answer(tx: &Outbox, req: u32, result: Result<ServerMsg, ErrorCode>) -> Result<()> {
    let m = result.unwrap_or_else(|code| {
        let label = KeyValue::new("code", format!("{code:?}"));
        METRICS.refusals.add(1, &[label]);
        ServerMsg::Error { req, code }
    });
    reply(tx, m)
}

fn reply(tx: &Outbox, m: ServerMsg) -> Result<()> {
    Ok(tx.try_send(m)?)
}

/// What the metrics call a request whose time says how the relay does: not
/// those that wait for the client's own rate, nor those done later.
fn timed(msg: &ClientMsg) -> Option<&'static str> {
    Some(match msg {
        ClientMsg::Send { .. } | ClientMsg::SendAgain { .. } => "send",
        ClientMsg::FetchBundle { .. } => "fetch_bundle",
        ClientMsg::PublishBundle { .. } => "publish_bundle",
        ClientMsg::UploadOneTime { .. } => "upload_one_time",
        ClientMsg::GetTokens { .. } => "get_tokens",
        ClientMsg::PutRecord { .. } => "put_record",
        ClientMsg::GetRecord { .. } => "get_record",
        ClientMsg::BlobCreate { .. } => "create_file",
        ClientMsg::JoinRoom { .. } => "join_call",
        ClientMsg::Hello { .. }
        | ClientMsg::WebHello { .. }
        | ClientMsg::Challenge
        | ClientMsg::Anonymous { .. }
        | ClientMsg::Ping { .. }
        | ClientMsg::Ack { .. }
        | ClientMsg::Signal { .. }
        | ClientMsg::GetTokenKey { .. }
        | ClientMsg::BlobPut { .. }
        | ClientMsg::BlobGet { .. }
        | ClientMsg::LeaveRoom
        | ClientMsg::DownlinkBudget { .. }
        | ClientMsg::WatchVideos(_)
        | ClientMsg::VideoSizes(_)
        | ClientMsg::Enter { .. }
        | ClientMsg::GetEntries { .. }
        | ClientMsg::AskToJoin { .. }
        | ClientMsg::Vouched { .. }
        | ClientMsg::MyDevices { .. }
        | ClientMsg::GetMembers { .. }
        | ClientMsg::Decide { .. }
        | ClientMsg::RefuseAll { .. } => return None,
    })
}

fn distinct(to: Vec<Recipient>) -> Vec<Recipient> {
    let mut seen = HashSet::with_capacity(to.len());
    to.into_iter().filter(|r| seen.insert(r.who)).collect()
}

/// What so many acknowledgements take of the pace of requests.
fn ack_cost(ids: usize) -> f64 {
    ids as f64 / ACKS_PER_FRAME
}

/// What `payload` takes, with a copy for each recipient.
fn cost(to: &[Recipient], payload: &[u8]) -> u64 {
    (to.len() * (payload.len() + MESSAGE_COST)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_acknowledgements_cost_as_much_as_other_requests() {
        assert_eq!(ack_cost(1), 0.01);
        assert_eq!(ack_cost(ACKS_MAX), 100.0);
    }

    #[test]
    fn a_message_costs_a_copy_for_each_recipient() {
        let to = [Recipient::from([1; 32]); 3];
        assert_eq!(cost(&to, &[0; 10]), 3 * (10 + MESSAGE_COST as u64));
    }
}
