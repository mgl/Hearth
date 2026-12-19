//! Per-connection protocol handling.

use crate::limits::*;
use crate::rooms::{Member, Room};
use crate::store::{OTK_LOW_WATERMARK, StoredBundle};
use crate::{Online, Shared};
use hearth_crypto::identity::{verify, verify_identity_x};
use hearth_proto::frame::{read_frame, write_frame};
use hearth_proto::*;
use parking_lot::Mutex;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::mpsc;
use web_transport_quinn::{RecvStream, SendStream, Session};

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

pub fn ip_admit(shared: &Shared, ip: IpAddr) -> bool {
    let mut m = shared.per_ip.lock();
    let c = m.entry(ip).or_default();
    if *c >= shared.config.max_connections_per_ip {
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
                tracing::debug!(%remote, "webtransport handshake failed: {e:#}");
                conn.close(1u32.into(), b"bad request");
                return;
            }
            Err(_) => {
                conn.close(1u32.into(), b"timeout");
                return;
            }
        }
    } else {
        Session::raw(conn)
    };
    match run(shared, session.clone(), web).await {
        Ok(()) => tracing::debug!(%remote, "connection closed"),
        Err(e) => {
            tracing::debug!(%remote, "connection error: {e:#}");
            session.close(1, b"protocol error");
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

fn verify_hello(conn: &quinn::Connection, identity: &IdentityKey, sig: &[u8; 64]) -> bool {
    let mut binding = [0u8; 32];
    if conn
        .export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"")
        .is_err()
    {
        return false;
    }
    verify(identity, &[AUTH_SIGN_CONTEXT, &binding].concat(), sig).is_ok()
}

/// Authenticate the connection: TLS-exporter-bound signature for native clients,
/// nonce challenge bound to the relay's certificate or name for browsers.
async fn authenticate(
    shared: &Shared,
    conn: &Session,
    web: bool,
    send: &mut SendStream,
    recv: &mut RecvStream,
    scratch: &mut Vec<u8>,
) -> anyhow::Result<IdentityKey> {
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
        (
            Some(ClientMsg::Hello {
                version,
                identity,
                sig,
            }),
            false,
            _,
        ) => (version, identity, verify_hello(conn, &identity, &sig)),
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
            (version, identity, ok)
        }
        _ => anyhow::bail!("expected hello"),
    };
    if version != PROTOCOL_VERSION {
        write_frame(
            send,
            &ServerMsg::Error {
                req: 0,
                code: ErrorCode::VersionMismatch,
            },
        )
        .await?;
        anyhow::bail!("version mismatch");
    }
    if !ok {
        write_frame(
            send,
            &ServerMsg::Error {
                req: 0,
                code: ErrorCode::AuthFailed,
            },
        )
        .await?;
        anyhow::bail!("auth failed");
    }
    Ok(identity)
}

async fn run(shared: Arc<Shared>, conn: Session, web: bool) -> anyhow::Result<()> {
    let (mut send, mut recv) = tokio::time::timeout(HELLO_TIMEOUT, conn.accept_bi()).await??;
    let mut scratch = Vec::new();
    let identity = tokio::time::timeout(
        HELLO_TIMEOUT,
        authenticate(&shared, &conn, web, &mut send, &mut recv, &mut scratch),
    )
    .await??;

    let conn_id = shared.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::channel::<ServerMsg>(OUTBOX);

    // writer task: serialises frames onto the stream
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if write_frame(&mut send, &m).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    });

    // register (replacing any previous connection of the same identity)
    let previous = shared.online.lock().insert(
        identity,
        Online {
            conn_id,
            tx: tx.clone(),
            conn: conn.clone(),
        },
    );
    if let Some(prev) = previous {
        let _ = prev.tx.try_send(ServerMsg::Replaced);
        let c = prev.conn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            c.close(2, b"replaced");
        });
    }

    let (pending, otk, has_bundle) = {
        let mut st = shared.store.lock();
        st.touch(&identity, now_millis());
        (
            st.pending(&identity),
            st.one_time_count(&identity) as u32,
            st.has_bundle(&identity),
        )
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
            while let Ok(d) = conn.read_datagram().await {
                if d.len() > media::MAX_MEDIA_PACKET || !bucket.take(1.0) {
                    continue;
                }
                let r = room.lock().clone();
                if let Some(r) = r {
                    r.forward(conn_id, d);
                }
            }
        })
    };

    let result = control_loop(&shared, &conn, identity, conn_id, &tx, &mut recv, &room).await;

    // cleanup
    dgram_task.abort();
    if let Some(r) = room.lock().take() {
        shared.rooms.leave(&r, conn_id);
    }
    {
        let mut online = shared.online.lock();
        if online.get(&identity).is_some_and(|o| o.conn_id == conn_id) {
            online.remove(&identity);
        }
    }
    drop(tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    result
}

async fn control_loop(
    shared: &Arc<Shared>,
    conn: &Session,
    me: IdentityKey,
    conn_id: u64,
    tx: &mpsc::Sender<ServerMsg>,
    recv: &mut RecvStream,
    room: &Arc<Mutex<Option<Arc<Room>>>>,
) -> anyhow::Result<()> {
    let mut frames = TokenBucket::new(CONTROL_RATE.0, CONTROL_RATE.1);
    let mut bytes = TokenBucket::new(BYTES_RATE.0, BYTES_RATE.1);
    let mut scratch = Vec::with_capacity(4096);
    loop {
        let Some(msg) = read_frame::<_, ClientMsg>(recv, &mut scratch).await? else {
            return Ok(());
        };
        if !frames.take(1.0) {
            reply(
                tx,
                ServerMsg::Error {
                    req: 0,
                    code: ErrorCode::RateLimited,
                },
            )?;
            continue;
        }
        match msg {
            ClientMsg::Hello { .. } | ClientMsg::WebHello { .. } | ClientMsg::Challenge => {
                anyhow::bail!("duplicate hello")
            }
            ClientMsg::Ping { t } => reply(tx, ServerMsg::Pong { t })?,
            ClientMsg::PublishBundle {
                identity_x,
                identity_x_sig,
                signed_prekey,
            } => {
                let spk_msg = [
                    b"hearth-signed-prekey-v1".as_slice(),
                    &signed_prekey.id.to_be_bytes(),
                    &signed_prekey.key,
                ]
                .concat();
                if verify_identity_x(&me, &identity_x, &identity_x_sig).is_err()
                    || verify(&me, &spk_msg, &signed_prekey.sig).is_err()
                {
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
                        spk: signed_prekey,
                        last_seen: now_millis(),
                    },
                );
            }
            ClientMsg::UploadOneTime { keys } => {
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
            ClientMsg::FetchBundle { req, identity } => {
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
            ClientMsg::Send { req, to, payload } => {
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
                let mut deliveries = Vec::with_capacity(to.len());
                let mut failed = false;
                {
                    let mut st = shared.store.lock();
                    let mut seen = std::collections::HashSet::with_capacity(to.len());
                    for r in &to {
                        if !seen.insert(*r) {
                            continue;
                        }
                        match st.enqueue(*r, me, ts, payload.clone()) {
                            Ok(m) => deliveries.push((*r, m)),
                            Err(_) => failed = true,
                        }
                    }
                }
                {
                    let online = shared.online.lock();
                    for (r, m) in deliveries {
                        if let Some(o) = online.get(&r)
                            && o.tx.try_send(m).is_err()
                        {
                            // stuck reader: drop it, the message stays queued
                            o.conn.close(3, b"backpressure");
                        }
                    }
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
            ClientMsg::Ack { ids } => {
                if ids.len() <= 10_000 {
                    shared.store.lock().ack(&me, &ids);
                }
            }
            ClientMsg::JoinRoom { room: id } => {
                if let Some(old) = room.lock().take() {
                    shared.rooms.leave(&old, conn_id);
                }
                let member = Member {
                    conn_id,
                    identity: me,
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
            ClientMsg::LeaveRoom => {
                if let Some(old) = room.lock().take() {
                    shared.rooms.leave(&old, conn_id);
                }
            }
            ClientMsg::DownlinkBudget { bps } => {
                if let Some(r) = room.lock().clone() {
                    r.set_downlink(conn_id, bps);
                }
            }
        }
    }
}

fn reply(tx: &mpsc::Sender<ServerMsg>, m: ServerMsg) -> anyhow::Result<()> {
    tx.try_send(m).map_err(|_| anyhow::anyhow!("outbox full"))
}
