//! The door of a private relay (`members`): who is let in, and how the others
//! ask.
//!
//! Anyone can come here, and many at once to do harm. They cost the relay a
//! part of its connections, some small frames at a slow pace, and no work but
//! what is here.

use crate::Shared;
use crate::limits::{STRANGER_FRAME, TokenBucket};
use crate::members::{self, AtTheDoor};
use crate::networks::Network;
use crate::outbox::Outbox;
use crate::telemetry::rejected;
use anyhow::{Result, anyhow, bail};
use hearth_proto::frame::read_small_frame;
use hearth_proto::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::time::{Instant, sleep_until, timeout};

/// What someone who is not let in says, per second (burst).
const RATE: (f64, f64) = (0.5, 10.0);
/// Requests, tickets and entries that are not good, after which they have to
/// connect again, as slowly as their network may.
const TRIES: u32 = 5;
/// How long those who do not wait for an answer stay: to write a request.
const STAY: Duration = Duration::from_secs(600);
/// How long a frame takes once it started.
const FRAME: Duration = Duration::from_secs(10);

fn place<'a>(shared: &'a Shared, network: Network) -> Option<AtTheDoor<'a>> {
    let config = shared.config.read();
    let place = shared.members.at_the_door(network, &config.connections);
    if place.is_none() {
        rejected("door", "limit");
    }
    place
}

/// Returns once `id` is let in, which may take days, or with an error when the
/// client leaves. Nothing read after that is lost.
pub(super) async fn wait<R: AsyncRead + Unpin>(
    shared: &Arc<Shared>,
    (network, conn_id): (Network, u64),
    id: IdentityKey,
    tx: &Outbox,
    recv: &mut R,
) -> Result<()> {
    let mut changes = shared.members.changes();
    if shared.members.outside(&id).is_none() {
        return Ok(());
    }
    let outside = |state| ServerMsg::Outside {
        name: shared.config.read().name.clone(),
        state,
    };
    let Some(_place) = place(shared, network) else {
        tx.try_send(outside(Outside::Crowded))?;
        bail!("too many others are not let in");
    };
    let caller = shared.members.caller(id, conn_id);
    let mut pace = TokenBucket::new(RATE.0, RATE.1);
    let mut scratch = Vec::new();
    let mut told = None;
    let mut tries = 0;
    let over = Instant::now() + STAY;
    loop {
        changes.mark_unchanged();
        let Some(state) = shared.members.outside(&id) else {
            match caller.is_last() {
                true => return Ok(()),
                false => bail!("came back on another connection"),
            }
        };
        if told != Some(state) {
            told = Some(state);
            tx.try_send(outside(state))?;
        }
        // one byte at most is read when we stop waiting for it: none is lost
        let first = tokio::select! {
            first = recv.read_u8() => [first?],
            _ = changes.changed() => continue,
            _ = sleep_until(over), if state != Outside::Waiting => bail!("asks nothing"),
        };
        let mut frame = first.chain(&mut *recv);
        let frame = read_small_frame(&mut frame, &mut scratch, STRANGER_FRAME);
        let msg = timeout(FRAME, frame).await??;
        pace.take_when_ready(1.0).await;
        let done = match msg.ok_or_else(|| anyhow!("gone"))? {
            ClientMsg::Ping { t } => {
                tx.try_send(ServerMsg::Pong { t })?;
                continue;
            }
            ClientMsg::AskToJoin { name, note } => {
                members::ask(shared, network, id, &name, &note).await
            }
            ClientMsg::Vouched { ticket } => match members::guest(shared, id, &ticket).await {
                true => Ok(()),
                false => Err(ErrorCode::BadToken),
            },
            _ => bail!("not let in"),
        };
        if let Err(code) = done {
            tx.try_send(ServerMsg::Error { req: 0, code })?;
            tries += 1;
            if tries == TRIES {
                bail!("too many tries");
            }
        }
    }
}

/// Lets an anonymous connection in once it shows an entry. Returns as of when
/// that was good, or `None` if the relay is not private.
pub(super) async fn enter<R: AsyncRead + Unpin>(
    shared: &Arc<Shared>,
    network: Network,
    mut entry: Option<Token>,
    tx: &Outbox,
    recv: &mut R,
) -> Result<Option<u64>> {
    if !shared.members.private() {
        return Ok(None);
    }
    let Some(_place) = place(shared, network) else {
        bail!("too many others are not let in");
    };
    let mut scratch = Vec::new();
    let mut pace = TokenBucket::new(RATE.0, RATE.1);
    let asking = async {
        for _ in 0..TRIES {
            if !shared.members.private() {
                return Ok(None);
            }
            if let Some(token) = entry.take()
                && let Some(as_of) = check(shared, token).await
            {
                return Ok(Some(as_of));
            }
            let key = shared.members.entry_key();
            tx.try_send(ServerMsg::Entry { key })?;
            entry = loop {
                let msg = read_small_frame(recv, &mut scratch, STRANGER_FRAME).await?;
                pace.take_when_ready(1.0).await;
                match msg {
                    Some(ClientMsg::Enter { token }) => break Some(token),
                    Some(ClientMsg::Ping { t }) => tx.try_send(ServerMsg::Pong { t })?,
                    _ => bail!("not a member"),
                }
            };
        }
        bail!("too many tries")
    };
    timeout(Duration::from_secs(ENTRY_GRACE_SECS), asking).await?
}

/// Spend `token`: as of when it is good, if it is.
pub(super) async fn check(shared: &Arc<Shared>, token: Token) -> Option<u64> {
    let shared = shared.clone();
    let check = move || shared.members.enter(token);
    tokio::task::spawn_blocking(check).await.ok()?
}
