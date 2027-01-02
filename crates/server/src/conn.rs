//! The life of a connection, from its handshake to its end.

mod auth;
mod control;
mod door;
mod files;

use crate::Shared;
use crate::cluster::{self, front};
use crate::conduct::CallCheck;
use crate::limits::*;
use crate::networks::Network;
use crate::outbox::{Waiting, outbox};
use crate::rooms::Room;
use crate::sessions::Session as SignedIn;
use crate::telemetry::{self, METRICS, rejected};
use crate::wire::Wire;
use auth::{Who, authenticate};
use clos_proto::frame::write_frame;
use clos_proto::rate::MAX_VIDEO;
use clos_proto::*;
use control::{Client, Control};
use opentelemetry::KeyValue;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tracing::Instrument;
use web_transport_quinn::{RecvStream, SendStream, Session};

/// The call this connection is in.
type CurrentRoom = Arc<Mutex<Option<Arc<Room>>>>;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// A TCP client silent this long is gone (it pings every 15 s).
const TCP_IDLE: Duration = Duration::from_secs(30);

pub async fn handle(shared: Arc<Shared>, conn: quinn::Connection, over: Option<&'static str>) {
    let remote = conn.remote_address();
    let protocol = conn
        .handshake_data()
        .and_then(|d| d.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .and_then(|d| d.protocol);
    if protocol.as_deref() == Some(cluster::ALPN) {
        return cluster::link::accept(shared, conn).await;
    }
    // a client at the address of another relay
    if let Some(limit) = over {
        rejected("quic", limit);
        conn.close(1u32.into(), b"limit");
        return;
    }
    shared.cluster.ready().await;
    let opened = tokio::time::timeout(HELLO_TIMEOUT, open(&conn)).await;
    let (session, send, recv, web) = match opened {
        Ok(Ok(opened)) => opened,
        Ok(Err(e)) => {
            rejected("quic", "protocol");
            tracing::debug!(%remote, "quic: no control stream: {e:#}");
            conn.close(1u32.into(), b"bad request");
            return;
        }
        Err(_) => {
            rejected("quic", "timeout");
            conn.close(1u32.into(), b"timeout");
            return;
        }
    };
    // native clients bind their signature to the TLS session
    let binding = if web { None } else { exporter(&conn) };
    let wire = Wire::Quic(Box::new(session));
    let transport = if web { "webtransport" } else { "quic" };
    let span = tracing::info_span!("relay.connection", transport);
    let network = remote.ip().into();
    match run(shared, network, wire.clone(), send, recv, web, binding)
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
/// stream ([`clos_proto::tcp`]), carried by a WebSocket for browsers.
pub async fn handle_tcp(
    shared: Arc<Shared>,
    tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    remote: std::net::SocketAddr,
) {
    shared.cluster.ready().await;
    let (_, session) = tls.get_ref();
    let Some(protocol) = session.alpn_protocol() else {
        rejected("tcp", "protocol");
        tracing::debug!(%remote, "tcp: no protocol");
        return;
    };
    // the only one that the relay speaks with browsers
    let web = protocol == TCP_ALPN[1];
    let mut binding = [0u8; 32];
    let binding = session
        .export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, Some(b""))
        .ok()
        .copied()
        .filter(|_| !web);
    let (session, send, recv) = if web {
        match tokio::time::timeout(HELLO_TIMEOUT, crate::websocket::accept(tls)).await {
            Ok(Ok(ws)) => clos_proto::tcp::start(ws, crate::tls::DATAGRAM_SEND_BUFFER, TCP_IDLE),
            _ => {
                rejected("websocket", "websocket");
                tracing::debug!(%remote, "websocket handshake failed");
                return;
            }
        }
    } else {
        clos_proto::tcp::start(tls, crate::tls::DATAGRAM_SEND_BUFFER, TCP_IDLE)
    };
    let wire = Wire::Tcp(session);
    let transport = if web { "websocket" } else { "tcp" };
    let span = tracing::info_span!("relay.connection", transport);
    let closing = shared.closing.clone();
    let network = remote.ip().into();
    let run = run(shared, network, wire.clone(), send, recv, web, binding).instrument(span);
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

/// The session of a client, with its control stream, and whether it is a
/// browser. Both say that they speak HTTP/3. A browser begins with its settings
/// and waits for ours before it asks for a page; an app opens its stream at once.
async fn open(conn: &quinn::Connection) -> anyhow::Result<(Session, SendStream, RecvStream, bool)> {
    let app = Session::raw(conn.clone());
    // in this order, or the page asked for would be taken for an app's stream
    let (send, recv) = tokio::select! {
        biased;
        browser = accept_web(conn.clone()) => {
            let browser = browser?;
            let (send, recv) = browser.accept_bi().await?;
            return Ok((browser, send, recv, true));
        }
        streams = app.accept_bi() => streams?,
    };
    Ok((app, send, recv, false))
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

async fn run<W, R>(
    shared: Arc<Shared>,
    network: Network,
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
    let transport = [telemetry::transport(web, matches!(conn, Wire::Tcp(_)))];
    let who = tokio::time::timeout(
        HELLO_TIMEOUT,
        authenticate(&shared, binding, web, &mut send, &mut recv, &mut scratch),
    )
    .await
    .map_err(anyhow::Error::from)
    .and_then(|r| r);
    let result = KeyValue::new("result", if who.is_ok() { "ok" } else { "failed" });
    METRICS.handshakes.add(1, &[transport[0].clone(), result]);

    let conn_id = shared.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = outbox();
    // attachment chunks: a separate, short queue, written after any control
    // frame waiting, so that a download never delays a message
    let (bulk_tx, bulk_rx) = mpsc::channel::<ServerMsg>(BULK_OUTBOX);

    let writer = tokio::spawn(write_frames(send, rx, bulk_rx));

    let admitted = match who? {
        Who::Identity(id) => {
            let let_in = door::wait(&shared, (network, conn_id), id, &tx, &mut recv);
            let_in.await.map(|()| Ok(id))
        }
        Who::Anonymous(entry) => {
            let entered = door::enter(&shared, network, entry, &tx, &mut recv);
            entered.await.map(Err)
        }
    };
    let identity = match admitted {
        Ok(Ok(id)) => Some(id),
        Ok(Err(entered)) => {
            shared.members.came(conn_id, &tx, &conn, entered);
            None
        }
        Err(e) => {
            drop((tx, bulk_tx));
            let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
            return Err(e);
        }
    };
    METRICS.connections.add(1, &transport);

    // in place of any previous connection of the same identity
    let session = identity.map(|identity| {
        let twice = !shared.cluster.alone();
        let (tx, conn) = (tx.clone(), conn.clone());
        let standing = shared.members.welcome(&identity);
        let now = now_millis();
        let session = SignedIn::new(identity, conn_id, now, tx, conn, twice, standing);
        shared.sessions.open(&session);
        // it may have changed before the session was there to be told
        shared.members.tell(&session, 0);
        session
    });
    let standing = session.as_ref().and_then(|s| s.standing());
    let mailbox = match &session {
        Some(session) => front::sign_in(&shared, session).await,
        None => Default::default(),
    };
    let max_file = shared.blobs.limits.read().max_size;
    let (keep_messages, keep_files, name) = {
        let config = shared.config.read();
        let (messages, files) = (config.messages.keep, config.files.keep);
        (messages.as_secs(), files.as_secs(), config.name.clone())
    };
    let published = mailbox.bundle.is_some();
    let greeting = async {
        tx.send(ServerMsg::Welcome {
            one_time_remaining: mailbox.one_time,
            signed_prekey: mailbox.bundle.as_ref().map(|b| b.signed_prekey),
            pass: mailbox.bundle.as_ref().map(|b| b.pass),
            max_file,
            keep_messages,
            keep_files,
            name,
            wake_key: shared.waker.key(),
            wake: mailbox.bundle.and_then(|b| b.wake),
            standing,
        })
        .await?;
        if standing == Some(Standing::Operator) {
            let waiting = shared.members.waiting();
            tx.send(ServerMsg::Asking { waiting }).await?;
        }
        if web {
            let hashes = shared.certs.web_hashes();
            if !hashes.is_empty() {
                tx.send(ServerMsg::WebCerts { hashes }).await?;
            }
        }
        let health = shared.health.told();
        let Some(session) = &session else {
            return Ok(());
        };
        if health != Health::default() {
            tx.send(ServerMsg::Health(health.clone())).await?;
        }
        session.catch_up(mailbox.pending).await?;
        // it is told of the changes from now on
        let now = shared.health.told();
        if now != health {
            session.tell_health(&now);
        }
        Ok(())
    };
    let greeted = greeting.await;

    let room = CurrentRoom::default();
    let media = forward_media(shared.clone(), conn.clone(), conn_id, room.clone());
    let media = tokio::spawn(media);

    let result = match greeted {
        Ok(()) => {
            let client = Client {
                conn_id,
                network,
                published,
            };
            let control = Control::new(&shared, &conn, client, &tx, &bulk_tx, &room);
            control.run(session.as_deref(), &mut recv).await
        }
        Err(e) => Err(e),
    };

    // cleanup
    media.abort();
    if let Some(r) = room.lock().take() {
        front::leave(&shared, &r, conn_id);
    }
    // with its share of `tx`, which the writer waits to see gone
    match session {
        Some(session) => front::sign_out(&shared, &session),
        None => shared.members.gone(conn_id),
    }
    METRICS.connections.add(-1, &transport);
    drop(tx);
    drop(bulk_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    result
}

/// Writes to the stream what waits in `rx`, then in `bulk`, until `rx` ends.
async fn write_frames<W: AsyncWrite + Unpin>(
    mut send: W,
    mut rx: Waiting,
    mut bulk: mpsc::Receiver<ServerMsg>,
) {
    let mut bulk_open = true;
    loop {
        let m = tokio::select! {
            biased;
            m = rx.recv() => match m {
                Some(m) => m,
                None => break,
            },
            m = bulk.recv(), if bulk_open => match m {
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
}

/// Hands the media packets of a connection to the call it is in.
async fn forward_media(shared: Arc<Shared>, conn: Wire, conn_id: u64, room: CurrentRoom) {
    let mut bucket = TokenBucket::new(DATAGRAM_RATE.0, DATAGRAM_RATE.1);
    let checks = shared.config.read().connections.check_clients;
    let mut check = checks.then(|| CallCheck::new(MAX_VIDEO));
    while let Some(d) = conn.read_datagram().await {
        METRICS.datagrams_in.add(1, &[]);
        let r = room.lock().clone();
        let mut drop = if d.len() > media::MAX_MEDIA_PACKET {
            Some("oversize")
        } else if !bucket.take(1.0) {
            Some("rate_limit")
        } else {
            None
        };
        if let (None, Some(check)) = (drop, &mut check) {
            let most = r.as_ref().map_or(MAX_VIDEO, |r| r.most_video());
            drop = match check.refuses(&d, most) {
                Ok(refused) => refused,
                Err(e) => {
                    tracing::debug!("closed: {e:#}");
                    return conn.close(1, b"not a Clos app");
                }
            };
        }
        if let Some(reason) = drop {
            let reason = KeyValue::new("reason", reason);
            METRICS.datagrams_dropped.add(1, &[reason]);
            continue;
        }
        if let Some(r) = r {
            r.forward_all(conn_id, d, |from, d| {
                r.each_relay(|n| shared.cluster.send_media(n, &r.id, from, d));
            });
        }
    }
}
