//! Per-connection protocol handling.

use crate::limits::*;
use crate::rooms::{Member, Room};
use crate::store::{OTK_LOW_WATERMARK, StoredBundle};
use crate::wire::Wire;
use crate::{Online, Shared};
use bytes::Bytes;
use hearth_crypto::devices::verify_record;
use hearth_crypto::identity::{verify, verify_identity_x};
use hearth_crypto::token::Grant;
use hearth_crypto::x3dh::verify_signed_prekey;
use hearth_proto::frame::{read_frame, write_frame};
use hearth_proto::*;
use opentelemetry::KeyValue;
use parking_lot::Mutex;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tracing::Instrument;
use web_transport_quinn::Session;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a client turned away has to read why.
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(2);
/// A TCP client silent this long is gone (it pings every 10 s).
const TCP_IDLE: Duration = Duration::from_secs(30);

pub fn ip_admit(shared: &Shared, ip: IpAddr) -> bool {
    let mut m = shared.per_ip.lock();
    let c = m.entry(ip).or_default();
    if *c >= shared.config.read().connections.per_ip {
        return false;
    }
    *c += 1;
    true
}

pub fn ip_release(shared: &Shared, ip: IpAddr) {
    let mut m = shared.per_ip.lock();
    if let Some(c) = m.get_mut(&ip) {
        *c -= 1;
        if *c == 0 {
            m.remove(&ip);
        }
    }
}

pub async fn handle(shared: Arc<Shared>, conn: quinn::Connection) {
    let remote = conn.remote_address();
    let web = conn
        .handshake_data()
        .and_then(|d| d.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .and_then(|d| d.protocol)
        .is_some_and(|p| p == WEB_ALPN);
    let session = if web {
        match tokio::time::timeout(HELLO_TIMEOUT, accept_web(conn.clone())).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                crate::telemetry::rejected("webtransport", "webtransport");
                tracing::debug!(%remote, "webtransport handshake failed: {e:#}");
                conn.close(1u32.into(), b"bad request");
                return;
            }
            Err(_) => {
                crate::telemetry::rejected("webtransport", "timeout");
                conn.close(1u32.into(), b"timeout");
                return;
            }
        }
    } else {
        Session::raw(conn.clone())
    };
    // native clients bind their signature to the TLS session
    let binding = if web { None } else { exporter(&conn) };
    let streams = tokio::time::timeout(HELLO_TIMEOUT, session.accept_bi()).await;
    let Ok(Ok((send, recv))) = streams else {
        session.close(1, b"no control stream");
        return;
    };
    let wire = Wire::Quic(Box::new(session));
    let transport = if web { "webtransport" } else { "quic" };
    let span = tracing::info_span!("relay.connection", transport);
    match run(shared, wire.clone(), send, recv, web, binding)
        .instrument(span)
        .await
    {
        Ok(()) => tracing::debug!(%remote, "connection closed"),
        Err(e) => {
            tracing::debug!(%remote, "connection error: {e:#}");
            wire.close(1, b"protocol error");
        }
    }
}

fn exporter(conn: &quinn::Connection) -> Option<[u8; 32]> {
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"")
        .ok()?;
    Some(binding)
}

/// A client whose network blocks UDP: the same protocol over one TLS/TCP
/// stream ([`hearth_proto::tcp`]), carried by a WebSocket for browsers.
pub async fn handle_tcp(
    shared: Arc<Shared>,
    tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    remote: std::net::SocketAddr,
) {
    let (_, session) = tls.get_ref();
    let web = match session.alpn_protocol() {
        Some(ALPN) => false,
        Some(crate::tls::WS_ALPN) => true,
        _ => {
            crate::telemetry::rejected("tcp", "protocol");
            tracing::debug!(%remote, "tcp: unexpected protocol");
            return;
        }
    };
    let mut binding = [0u8; 32];
    let binding = session
        .export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, Some(b""))
        .ok()
        .copied()
        .filter(|_| !web);
    let (session, send, recv) = if web {
        match tokio::time::timeout(HELLO_TIMEOUT, crate::websocket::accept(tls)).await {
            Ok(Ok(ws)) => hearth_proto::tcp::start(ws, crate::tls::DATAGRAM_SEND_BUFFER, TCP_IDLE),
            _ => {
                crate::telemetry::rejected("websocket", "websocket");
                tracing::debug!(%remote, "websocket handshake failed");
                return;
            }
        }
    } else {
        hearth_proto::tcp::start(tls, crate::tls::DATAGRAM_SEND_BUFFER, TCP_IDLE)
    };
    let wire = Wire::Tcp(session);
    let transport = if web { "websocket" } else { "tcp" };
    let span = tracing::info_span!("relay.connection", transport);
    let closing = shared.closing.clone();
    let run = run(shared, wire.clone(), send, recv, web, binding).instrument(span);
    tokio::pin!(run);
    // QUIC connections close with the endpoint; these are closed here, and
    // then end as a client that leaves
    let result = tokio::select! {
        r = &mut run => r,
        _ = closing.cancelled() => {
            wire.close(0, b"server shutdown");
            run.await
        }
    };
    match result {
        Ok(()) => tracing::debug!(%remote, "tcp connection closed"),
        Err(e) => {
            tracing::debug!(%remote, "tcp connection error: {e:#}");
            wire.close(1, b"protocol error");
        }
    }
}

/// HTTP/3 + WebTransport handshake of a browser session.
async fn accept_web(conn: quinn::Connection) -> anyhow::Result<Session> {
    let request = web_transport_quinn::Request::accept(conn).await?;
    if request.url.path() != WEB_PATH {
        let path = request.url.path().to_owned();
        request.reject(http::StatusCode::NOT_FOUND).await?;
        anyhow::bail!("unknown path {path}");
    }
    Ok(request.ok().await?)
}

fn verify_hello(binding: Option<[u8; 32]>, identity: &IdentityKey, sig: &[u8; 64]) -> bool {
    let Some(binding) = binding else {
        return false;
    };
    verify(identity, &[AUTH_SIGN_CONTEXT, &binding].concat(), sig).is_ok()
}

/// Authenticate the connection: TLS-exporter-bound signature for native clients,
/// nonce challenge bound to the relay's certificate or name for browsers.
/// `None`: an anonymous connection ([`ClientMsg::Anonymous`]).
async fn authenticate<W: AsyncWrite + Unpin, R: AsyncRead + Unpin>(
    shared: &Shared,
    binding: Option<[u8; 32]>,
    web: bool,
    send: &mut W,
    recv: &mut R,
    scratch: &mut Vec<u8>,
) -> anyhow::Result<Option<IdentityKey>> {
    let mut first: Option<ClientMsg> = read_frame(recv, scratch).await?;
    let mut nonce = None;
    if web && matches!(first, Some(ClientMsg::Challenge)) {
        let mut n = [0u8; 32];
        aws_lc_rs::rand::fill(&mut n).map_err(|_| anyhow::anyhow!("rng"))?;
        write_frame(send, &ServerMsg::Challenge { nonce: n }).await?;
        nonce = Some(n);
        first = read_frame(recv, scratch).await?;
    }
    let (version, identity, ok) = match (first, web, nonce) {
        (Some(ClientMsg::Anonymous { version }), _, None) => (version, None, true),
        (
            Some(ClientMsg::Hello {
                version,
                identity,
                sig,
            }),
            false,
            _,
        ) => (
            version,
            Some(identity),
            verify_hello(binding, &identity, &sig),
        ),
        (
            Some(ClientMsg::WebHello {
                version,
                identity,
                binding,
                sig,
            }),
            true,
            Some(n),
        ) => {
            let ok = shared.certs.binding_ok(&binding)
                && verify(&identity, &web_auth_message(&n, &binding), &sig).is_ok();
            (version, Some(identity), ok)
        }
        _ => anyhow::bail!("expected hello"),
    };
    let code = if version != PROTOCOL_VERSION {
        ErrorCode::VersionMismatch
    } else if !ok {
        ErrorCode::AuthFailed
    } else {
        return Ok(identity);
    };
    write_frame(send, &ServerMsg::Error { req: 0, code }).await?;
    // closing now would drop it: the client does, once it has read it
    let _ = tokio::time::timeout(REFUSAL_TIMEOUT, recv.read_u8()).await;
    anyhow::bail!("refused: {code:?}")
}

async fn run<W, R>(
    shared: Arc<Shared>,
    conn: Wire,
    mut send: W,
    mut recv: R,
    web: bool,
    binding: Option<[u8; 32]>,
) -> anyhow::Result<()>
where
    W: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send,
{
    let mut scratch = Vec::new();
    let metrics = &crate::telemetry::METRICS;
    let transport = [crate::telemetry::transport(
        web,
        matches!(conn, Wire::Tcp(_)),
    )];
    let identity = tokio::time::timeout(
        HELLO_TIMEOUT,
        authenticate(&shared, binding, web, &mut send, &mut recv, &mut scratch),
    )
    .await
    .map_err(anyhow::Error::from)
    .and_then(|r| r);
    let result = KeyValue::new("result", if identity.is_ok() { "ok" } else { "failed" });
    metrics.handshakes.add(1, &[transport[0].clone(), result]);
    let identity = identity?;
    metrics.connections.add(1, &transport);

    let conn_id = shared.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::channel::<ServerMsg>(OUTBOX);
    // attachment chunks: a separate, short queue, written after any control
    // frame waiting, so that a download never delays a message
    let (bulk_tx, mut bulk_rx) = mpsc::channel::<ServerMsg>(BULK_OUTBOX);

    // writer task: serialises frames onto the stream
    let writer = tokio::spawn(async move {
        let mut bulk_open = true;
        loop {
            let m = tokio::select! {
                biased;
                m = rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
                m = bulk_rx.recv(), if bulk_open => match m {
                    Some(m) => m,
                    None => {
                        bulk_open = false;
                        continue;
                    }
                },
            };
            if write_frame(&mut send, &m).await.is_err() {
                break;
            }
        }
        let _ = send.shutdown().await;
    });

    // register (replacing any previous connection of the same identity)
    let previous = identity.and_then(|identity| {
        shared.online.lock().insert(
            identity,
            Online {
                conn_id,
                tx: tx.clone(),
                conn: conn.clone(),
            },
        )
    });
    if let Some(prev) = previous {
        let _ = prev.tx.try_send(ServerMsg::Replaced);
        let c = prev.conn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            c.close(2, b"replaced");
        });
    }

    let (pending, otk, has_bundle) = match identity {
        Some(identity) => {
            let mut st = shared.store.lock();
            st.touch(&identity, now_millis());
            (
                st.pending(&identity),
                st.one_time_count(&identity) as u32,
                st.has_bundle(&identity),
            )
        }
        None => (Vec::new(), 0, false),
    };
    tx.send(ServerMsg::Welcome {
        one_time_remaining: otk,
        has_bundle,
    })
    .await?;
    if web {
        let hashes = shared.certs.web_hashes();
        if !hashes.is_empty() {
            tx.send(ServerMsg::WebCerts { hashes }).await?;
        }
    }
    for m in pending {
        tx.send(m).await?;
    }

    let room: Arc<Mutex<Option<Arc<Room>>>> = Arc::default();

    // media datagram loop
    let dgram_task = {
        let conn = conn.clone();
        let room = room.clone();
        tokio::spawn(async move {
            let mut bucket = TokenBucket::new(DATAGRAM_RATE.0, DATAGRAM_RATE.1);
            let m = &crate::telemetry::METRICS;
            while let Some(d) = conn.read_datagram().await {
                m.datagrams_in.add(1, &[]);
                let drop = if d.len() > media::MAX_MEDIA_PACKET {
                    Some("oversize")
                } else if !bucket.take(1.0) {
                    Some("rate_limit")
                } else {
                    None
                };
                if let Some(reason) = drop {
                    m.datagrams_dropped
                        .add(1, &[KeyValue::new("reason", reason)]);
                    continue;
                }
                let r = room.lock().clone();
                if let Some(r) = r {
                    r.forward(conn_id, d);
                }
            }
        })
    };

    let result = control_loop(
        &shared, &conn, identity, conn_id, &tx, &bulk_tx, &mut recv, &room,
    )
    .await;

    // cleanup
    dgram_task.abort();
    if let Some(r) = room.lock().take() {
        shared.rooms.leave(&r, conn_id);
    }
    if let Some(identity) = identity {
        let mut online = shared.online.lock();
        if online.get(&identity).is_some_and(|o| o.conn_id == conn_id) {
            online.remove(&identity);
        }
    }
    metrics.connections.add(-1, &transport);
    drop(tx);
    drop(bulk_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn control_loop<R: AsyncRead + Unpin>(
    shared: &Arc<Shared>,
    conn: &Wire,
    me: Option<IdentityKey>,
    conn_id: u64,
    tx: &mpsc::Sender<ServerMsg>,
    bulk_tx: &mpsc::Sender<ServerMsg>,
    recv: &mut R,
    room: &Arc<Mutex<Option<Arc<Room>>>>,
) -> anyhow::Result<()> {
    let mut frames = TokenBucket::new(CONTROL_RATE.0, CONTROL_RATE.1);
    let mut bytes = TokenBucket::new(BYTES_RATE.0, BYTES_RATE.1);
    let mut blob_bytes = TokenBucket::new(BLOB_RATE.0, BLOB_RATE.1);
    let mut scratch = Vec::with_capacity(4096);
    loop {
        let Some(msg) = read_frame::<_, ClientMsg>(recv, &mut scratch).await? else {
            return Ok(());
        };
        // attachment transfers are paced by their bytes instead
        let transfer = matches!(msg, ClientMsg::BlobPut { .. } | ClientMsg::BlobGet { .. });
        if !transfer && !frames.take(1.0) {
            reply(
                tx,
                ServerMsg::Error {
                    req: 0,
                    code: ErrorCode::RateLimited,
                },
            )?;
            continue;
        }
        // `me`: the identity of a signed-in connection, None on an anonymous
        // one. Sending, fetching bundles and files are for anonymous
        // connections only, so that clients never tell the relay who does
        // them; the rest acts as the connection's identity.
        match (msg, me) {
            (
                ClientMsg::Hello { .. }
                | ClientMsg::WebHello { .. }
                | ClientMsg::Challenge
                | ClientMsg::Anonymous { .. },
                _,
            ) => {
                anyhow::bail!("duplicate hello")
            }
            (ClientMsg::Ping { t }, _) => reply(tx, ServerMsg::Pong { t })?,
            (ClientMsg::FetchBundle { req, identity }, None) => {
                let (bundle, remaining) = shared.store.lock().fetch_bundle(&identity);
                if bundle.is_some()
                    && remaining < OTK_LOW_WATERMARK
                    && let Some(o) = shared.online.lock().get(&identity)
                {
                    let _ = o.tx.try_send(ServerMsg::OneTimeLow {
                        remaining: remaining as u32,
                    });
                }
                reply(
                    tx,
                    ServerMsg::Bundle {
                        req,
                        bundle: bundle.map(Box::new),
                    },
                )?;
            }
            (ClientMsg::Send { req, to, payload }, None) => {
                if payload.len() > MAX_PAYLOAD || to.len() > MAX_RECIPIENTS || to.is_empty() {
                    reply(
                        tx,
                        ServerMsg::Error {
                            req,
                            code: ErrorCode::TooLarge,
                        },
                    )?;
                    continue;
                }
                if !bytes.take((payload.len() * to.len()) as f64) {
                    reply(
                        tx,
                        ServerMsg::Error {
                            req,
                            code: ErrorCode::RateLimited,
                        },
                    )?;
                    continue;
                }
                let ts = now_millis();
                // one copy, whatever the number of recipients
                let payload = Bytes::from(payload);
                let mut deliveries = Vec::with_capacity(to.len());
                let mut failed = false;
                {
                    let mut st = shared.store.lock();
                    let mut seen = std::collections::HashSet::with_capacity(to.len());
                    for r in &to {
                        if !seen.insert(*r) {
                            continue;
                        }
                        match st.enqueue(*r, ts, payload.clone()) {
                            Ok(m) => deliveries.push((*r, m)),
                            Err(_) => failed = true,
                        }
                    }
                }
                let metrics = &crate::telemetry::METRICS;
                metrics
                    .message_bytes
                    .add((payload.len() * deliveries.len()) as u64, &[]);
                for (r, m) in deliveries {
                    let delivery = match shared.online.lock().get(&r) {
                        Some(o) if o.tx.try_send(m).is_ok() => "online",
                        Some(o) => {
                            // stuck reader: drop it, the message stays queued
                            o.conn.close(3, b"backpressure");
                            "queued"
                        }
                        None => "queued",
                    };
                    metrics
                        .messages
                        .add(1, &[KeyValue::new("delivery", delivery)]);
                }
                reply(
                    tx,
                    if failed {
                        ServerMsg::Error {
                            req,
                            code: ErrorCode::QueueFull,
                        }
                    } else {
                        ServerMsg::Sent { req }
                    },
                )?;
            }
            (ClientMsg::BlobGet { req, blob, index }, None) => {
                blob_bytes.take_when_ready(BLOB_CHUNK as f64).await;
                match shared.blobs.get(blob, index).await {
                    Ok(data) => {
                        crate::telemetry::METRICS
                            .blob_bytes
                            .add(data.len() as u64, &[KeyValue::new("direction", "download")]);
                        // waits while the reader is slow: backpressure on
                        // this connection only
                        bulk_tx.send(ServerMsg::BlobData { req, data }).await?;
                    }
                    Err(code) => reply(tx, ServerMsg::Error { req, code })?,
                }
            }
            (ClientMsg::GetTokens { req, blinded }, Some(me)) => {
                let (shared, now) = (shared.clone(), now_millis());
                let grant = tokio::task::spawn_blocking(move || {
                    let daily = shared.blobs.limits.read().daily_upload;
                    shared.tokens.grant(me, &blinded, daily, now)
                });
                let m = match grant.await? {
                    Ok(Grant { evaluated, proof }) => ServerMsg::Tokens {
                        req,
                        evaluated,
                        proof,
                    },
                    Err(code) => ServerMsg::Error { req, code },
                };
                reply(tx, m)?;
            }
            (ClientMsg::GetTokenKey { req }, None) => {
                let key = shared.tokens.key(now_millis());
                reply(tx, ServerMsg::TokenKey { req, key })?;
            }
            (ClientMsg::BlobCreate { req, size, tokens }, None) => {
                let m = match create_blob(shared, size, tokens, now_millis()).await? {
                    Ok(blob) => ServerMsg::BlobCreated { req, blob },
                    Err(code) => ServerMsg::Error { req, code },
                };
                reply(tx, m)?;
            }
            (ClientMsg::PutRecord { req, record, token }, None) => {
                let m = match put_record(shared, *record, token, now_millis()).await? {
                    Ok(()) => ServerMsg::RecordStored { req },
                    Err(code) => ServerMsg::Error { req, code },
                };
                reply(tx, m)?;
            }
            (ClientMsg::GetRecord { req, slot }, None) => {
                let data = shared.store.lock().record(&slot, now_millis());
                reply(tx, ServerMsg::Record { req, data })?;
            }
            (
                ClientMsg::BlobPut {
                    req,
                    blob,
                    index,
                    data,
                },
                None,
            ) => {
                let len = data.len().min(BLOB_CHUNK);
                blob_bytes.take_when_ready(len.max(1024) as f64).await;
                let m = match shared.blobs.put(blob, index, data, now_millis()).await {
                    Ok(()) => {
                        crate::telemetry::METRICS
                            .blob_bytes
                            .add(len as u64, &[KeyValue::new("direction", "upload")]);
                        ServerMsg::BlobStored { req }
                    }
                    Err(code) => ServerMsg::Error { req, code },
                };
                reply(tx, m)?;
            }
            (
                ClientMsg::PublishBundle {
                    identity_x,
                    identity_x_sig,
                    signed_prekey,
                },
                Some(me),
            ) => {
                if !signed_by(&me, &identity_x, &identity_x_sig, &signed_prekey) {
                    reply(
                        tx,
                        ServerMsg::Error {
                            req: 0,
                            code: ErrorCode::BadRequest,
                        },
                    )?;
                    continue;
                }
                shared.store.lock().publish_bundle(
                    me,
                    StoredBundle {
                        identity_x,
                        identity_x_sig,
                        spk: *signed_prekey,
                        last_seen: now_millis(),
                    },
                );
            }
            (ClientMsg::UploadOneTime { keys }, Some(me)) => {
                if keys.len() > MAX_ONE_TIME_PREKEYS {
                    reply(
                        tx,
                        ServerMsg::Error {
                            req: 0,
                            code: ErrorCode::TooLarge,
                        },
                    )?;
                    continue;
                }
                shared.store.lock().upload_one_time(me, keys);
            }
            (ClientMsg::Ack { ids }, Some(me)) => {
                if ids.len() <= 10_000 {
                    shared.store.lock().ack(&me, &ids);
                }
            }
            (
                ClientMsg::JoinRoom {
                    room: id,
                    member,
                    seat,
                },
                None,
            ) => {
                if let Some(old) = room.lock().take() {
                    shared.rooms.leave(&old, conn_id);
                }
                let member = Member {
                    conn_id,
                    id: member,
                    seat,
                    conn: conn.clone(),
                    tx: tx.clone(),
                    pace: Default::default(),
                    rate: Default::default(),
                };
                match shared.rooms.join(id, member) {
                    Some(r) => *room.lock() = Some(r),
                    None => reply(
                        tx,
                        ServerMsg::Error {
                            req: 0,
                            code: ErrorCode::RoomFull,
                        },
                    )?,
                }
            }
            (ClientMsg::LeaveRoom, None) => {
                if let Some(old) = room.lock().take() {
                    shared.rooms.leave(&old, conn_id);
                }
            }
            (ClientMsg::DownlinkBudget { bps }, None) => {
                if let Some(r) = room.lock().clone() {
                    r.set_downlink(conn_id, bps);
                }
            }
            // on the wrong kind of connection
            (_, _) => reply(
                tx,
                ServerMsg::Error {
                    req: 0,
                    code: ErrorCode::BadRequest,
                },
            )?,
        }
    }
}

/// Reserve a blob of `size` bytes, paid with `tokens`: spent only if there is
/// room for it.
async fn create_blob(
    shared: &Arc<Shared>,
    size: u64,
    tokens: Vec<Token>,
    now: u64,
) -> anyhow::Result<Result<BlobId, ErrorCode>> {
    let blob = match shared.blobs.create(size, now) {
        Ok(blob) => blob,
        Err(code) => return Ok(Err(code)),
    };
    let paid = tokens.len() == blob_tokens(size);
    let spending = shared.clone();
    let spent = tokio::task::spawn_blocking(move || {
        if paid {
            spending.tokens.spend(&tokens, now)
        } else {
            Err(ErrorCode::BadRequest)
        }
    });
    let spent = spent.await?;
    if spent.is_err() {
        shared.blobs.cancel(blob);
    }
    Ok(spent.map(|()| blob))
}

/// Keep `record`. A slot not used yet is paid with `token`, spent only if
/// there is room for it.
async fn put_record(
    shared: &Arc<Shared>,
    record: Record,
    token: Option<Token>,
    now: u64,
) -> anyhow::Result<Result<(), ErrorCode>> {
    if verify_record(&record).is_err() {
        return Ok(Err(ErrorCode::BadRequest));
    }
    let (new, room) = {
        let st = shared.store.lock();
        (!st.has_record(&record.slot), st.has_room_for_records())
    };
    if new {
        if !room {
            return Ok(Err(ErrorCode::QuotaExceeded));
        }
        let spending = shared.clone();
        let spent = tokio::task::spawn_blocking(move || match token {
            Some(t) => spending.tokens.spend(&[t], now),
            None => Err(ErrorCode::BadToken),
        });
        if let Err(code) = spent.await? {
            return Ok(Err(code));
        }
    }
    Ok(shared.store.lock().put_record(record, now))
}

fn reply(tx: &mpsc::Sender<ServerMsg>, m: ServerMsg) -> anyhow::Result<()> {
    if let ServerMsg::Error { code, .. } = &m {
        crate::telemetry::METRICS
            .refusals
            .add(1, &[KeyValue::new("code", format!("{code:?}"))]);
    }
    tx.try_send(m).map_err(|_| anyhow::anyhow!("outbox full"))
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
