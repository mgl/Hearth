//! The links between the relays of a cluster: a QUIC connection from each one
//! to each other, on the port clients use.
//!
//! Who connects checks that the other has the certificate that the secret
//! gives, and each proves to the other that it knows the secret, with a code
//! bound to the TLS session. Then: a stream per request, one stream each way for the
//! events, and the media of calls in datagrams. A link that breaks takes its
//! events with it; the next one starts by saying all that still matters.

use super::{ALPN, Cluster, Event, Reply, Request, Secret, front, owner};
use crate::Shared;
use crate::members;
use anyhow::{Context, Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use clos_crypto::prims::hmac256;
use clos_proto::frame::{read_frame, write_frame};
use clos_proto::{MAX_PAYLOAD, MemberId, RoomId};
use quinn::rustls::{self, pki_types::CertificateDer};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

/// A relay silent this long is gone.
const IDLE: Duration = Duration::from_secs(4);
const KEEP_ALIVE: Duration = Duration::from_secs(1);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Between two attempts to reach a relay.
const RETRY: Duration = Duration::from_millis(500);
/// Requests in progress on a link.
const REQUESTS: u32 = 1024;
/// Events waiting on a link. A relay that lets more pile up is cut off, and
/// starts over with a new link.
const EVENTS: usize = 16_384;
/// The largest request: what `repair` copies at once.
const MAX_REQUEST: usize = 4 * 1024 * 1024;
/// The largest reply: a full queue.
const MAX_REPLY: usize = crate::store::MAX_QUEUE_BYTES + MAX_REQUEST;
const _: () = assert!(
    MAX_REQUEST > 2 * (super::repair::BATCH + MAX_PAYLOAD)
        && MAX_REPLY > crate::store::MAX_QUEUE_BYTES
        && MAX_REPLY < 2 * crate::store::MAX_QUEUE_BYTES
);
const EXPORTER: &[u8] = b"EXPORTER-hearth-cluster-v1";
const VERSION: u16 = 1;

/// First frame of a link, answered by the proof of the relay that accepts.
#[derive(Serialize, Deserialize)]
struct Hello {
    version: u16,
    /// Who connects, as in `cluster.nodes`.
    node: String,
    proof: [u8; 32],
}

/// An established link, as either end has it.
pub struct Link {
    /// No other link of this relay has the same; never 0.
    pub id: u64,
    /// The relay at the other end, as in `cluster.nodes`.
    pub node: String,
    conn: quinn::Connection,
    events: mpsc::Sender<Event>,
}

impl Link {
    fn new(node: String, conn: quinn::Connection) -> (Arc<Self>, mpsc::Receiver<Event>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let (events, rx) = mpsc::channel(EVENTS);
        let link = Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            node,
            conn,
            events,
        };
        (Arc::new(link), rx)
    }

    /// Tell the other relay; false if the link is down.
    pub fn push(&self, event: Event) -> bool {
        let sent = self.events.try_send(event).is_ok();
        if !sent {
            self.close(b"too slow");
        }
        sent
    }

    /// Tell the other relay what may be lost: dropped if too much waits.
    pub fn offer(&self, event: Event) {
        let _ = self.events.try_send(event);
    }

    fn close(&self, why: &[u8]) {
        self.conn.close(1u32.into(), why);
    }

    pub async fn request(&self, request: &Request) -> Option<Reply> {
        let answer = async {
            let (mut send, mut recv) = self.conn.open_bi().await?;
            send.write_all(&postcard::to_allocvec(request)?).await?;
            send.finish()?;
            let reply = recv.read_to_end(MAX_REPLY).await?;
            anyhow::Ok(postcard::from_bytes(&reply)?)
        };
        match tokio::time::timeout(REQUEST_TIMEOUT, answer).await {
            Ok(Ok(reply)) => Some(reply),
            Ok(Err(e)) => {
                tracing::debug!("relay {}: {e:#}", self.node);
                None
            }
            Err(_) => {
                tracing::warn!("relay {} does not answer", self.node);
                self.close(b"no answer");
                None
            }
        }
    }

    /// What `from`, one of our members of `room`, sends to the others.
    pub fn send_media(&self, room: &RoomId, from: &MemberId, data: &[u8]) {
        let mut d = BytesMut::with_capacity(room.len() + from.len() + data.len());
        d.put_slice(room);
        d.put_slice(from);
        d.put_slice(data);
        let _ = self.conn.send_datagram(d.freeze());
    }
}

/// What the relay `node` shows to link over `conn`, or what the other one
/// `answers`: only who has the secret makes either, and neither is the other.
fn proof(secret: &Secret, conn: &quinn::Connection, node: &str, answers: bool) -> Result<[u8; 32]> {
    let mut session = [0; 32];
    conn.export_keying_material(&mut session, EXPORTER, b"")
        .map_err(|_| anyhow::anyhow!("exporter"))?;
    let key = secret.key("link", i64::from(answers));
    Ok(hmac256(&key, &[&session, node.as_bytes()].concat()))
}

/// Whether `answer` is that of a relay with our secret to the hello of `me`.
fn welcomed(
    secret: &Secret,
    conn: &quinn::Connection,
    me: &str,
    answer: Option<[u8; 32]>,
) -> Result<()> {
    let answer = answer.context("refused")?;
    let expected = proof(secret, conn, me, true)?;
    ensure!(
        aws_lc_rs::constant_time::verify_slices_are_equal(&expected, &answer).is_ok(),
        "the other relay has another cluster.secret"
    );
    Ok(())
}

/// Accept only the certificate that the secret gives: ours.
#[derive(Debug)]
struct SameCertificate {
    der: Vec<u8>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for SameCertificate {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if cert.as_ref() == self.der {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("another cluster.secret".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 not supported".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn client_config(certificate: Vec<u8>) -> Result<quinn::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(SameCertificate {
        der: certificate,
        provider: provider.clone(),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let tls = quinn::crypto::rustls::QuicClientConfig::try_from(tls)?;
    let mut config = quinn::ClientConfig::new(Arc::new(tls));
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(IDLE.try_into()?))
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_concurrent_bidi_streams(0u32.into())
        .max_concurrent_uni_streams(1u32.into());
    config.transport_config(Arc::new(t));
    Ok(config)
}

/// Keep a link to each of the other relays, until aborted.
pub async fn run(shared: Arc<Shared>, endpoint: quinn::Endpoint) -> Result<()> {
    let config = client_config(shared.certs.native_der.clone())?;
    let mut links = tokio::task::JoinSet::new();
    for n in shared.cluster.others() {
        links.spawn(keep(shared.clone(), endpoint.clone(), config.clone(), n));
    }
    while links.join_next().await.is_some() {}
    Ok(())
}

async fn keep(
    shared: Arc<Shared>,
    endpoint: quinn::Endpoint,
    config: quinn::ClientConfig,
    n: usize,
) {
    let node = &shared.cluster.nodes[n];
    let mut problem = String::new();
    loop {
        let attempt = connect(&shared.cluster, &endpoint, &config, n);
        // it is back: rather than wait for our packets to be sent again. Not
        // at once: two relays that call each other at the same time would
        // both give up, each time
        let back = async {
            tokio::time::sleep(RETRY).await;
            shared.cluster.peers[n].heard.notified().await;
        };
        let attempt = tokio::select! {
            a = attempt => a,
            () = tokio::time::sleep(CONNECT_TIMEOUT) => Err(anyhow::anyhow!("no answer")),
            () = back => continue,
        };
        match attempt {
            Ok(conn) => {
                tracing::info!("linked to relay {node}");
                problem.clear();
                let (link, events) = Link::new(node.clone(), conn);
                // before it can miss a change
                shared.cluster.set_link(n, Some(link.clone()));
                {
                    let _order = shared.cluster.telling.lock();
                    for (room, members) in shared.rooms.ours() {
                        link.push(Event::Room { room, members });
                    }
                }
                for event in members::all(&shared) {
                    link.push(event);
                }
                carry(&shared, &link, events).await;
                shared.cluster.set_link(n, None);
                shared.rooms.drop_relay(shared.cluster.me, n);
                tracing::warn!("lost the link to relay {node}");
            }
            Err(e) => {
                // each problem once, not at every attempt
                let now = format!("{e:#}");
                if now != problem {
                    tracing::warn!("cannot reach relay {node}: {now}");
                    problem = now;
                }
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn connect(
    cluster: &Cluster,
    endpoint: &quinn::Endpoint,
    config: &quinn::ClientConfig,
    n: usize,
) -> Result<quinn::Connection> {
    let node = &cluster.nodes[n];
    let addrs = tokio::net::lookup_host(node).await.context("resolve")?;
    let addrs: Vec<_> = addrs.collect();
    *cluster.peers[n].ips.lock() = addrs.iter().map(|a| a.ip().to_canonical()).collect();
    let v6 = endpoint.local_addr()?.is_ipv6();
    let mut error = anyhow::anyhow!("no address that `listen` can reach");
    for addr in addrs.into_iter().filter(|a| v6 || a.is_ipv4()) {
        let conn = async {
            anyhow::Ok(
                endpoint
                    .connect_with(config.clone(), addr, "localhost")?
                    .await?,
            )
        };
        let conn = match conn.await {
            Ok(conn) => conn,
            Err(e) => {
                error = e;
                continue;
            }
        };
        let me = &cluster.nodes[cluster.me];
        let secret = cluster.secret().context("no secret")?;
        let hello = Hello {
            version: VERSION,
            node: me.clone(),
            proof: proof(secret, &conn, me, false)?,
        };
        let (mut send, mut recv) = conn.open_bi().await?;
        write_frame(&mut send, &hello).await?;
        let answer = read_frame(&mut recv, &mut Vec::new()).await?;
        welcomed(secret, &conn, me, answer)?;
        return Ok(conn);
    }
    Err(error)
}

/// Another relay connected to this one.
pub async fn accept(shared: Arc<Shared>, conn: quinn::Connection) {
    let hello = tokio::time::timeout(CONNECT_TIMEOUT, check(&shared.cluster, &conn)).await;
    let node = match hello.unwrap_or_else(|_| Err(anyhow::anyhow!("timeout"))) {
        Ok(node) => node,
        Err(e) => {
            crate::telemetry::rejected("cluster", "protocol");
            tracing::warn!("refused a link from another relay: {e:#}");
            tracing::debug!("the refused link came from {}", conn.remote_address());
            conn.close(1u32.into(), b"refused");
            return;
        }
    };
    if let Some(n) = shared.cluster.number(&node)
        && shared.cluster.link(n).is_none()
    {
        shared.cluster.peers[n].heard.notify_one();
    }
    let (link, events) = Link::new(node, conn);
    tokio::select! {
        () = carry(&shared, &link, events) => {}
        () = requests(&shared, &link) => {}
        () = media(&shared, &link.conn) => {}
    }
    link.close(b"");
    owner::detach_all(&shared, &link);
}

async fn check(cluster: &Cluster, conn: &quinn::Connection) -> Result<String> {
    let (mut send, mut recv) = conn.accept_bi().await?;
    let hello: Hello = read_frame(&mut recv, &mut Vec::new())
        .await?
        .context("no hello")?;
    ensure!(hello.version == VERSION, "version {}", hello.version);
    let secret = cluster.secret().context("not in a cluster")?;
    let expected = proof(secret, conn, &hello.node, false)?;
    ensure!(
        aws_lc_rs::constant_time::verify_slices_are_equal(&expected, &hello.proof).is_ok(),
        "another cluster.secret"
    );
    conn.set_max_concurrent_bi_streams(REQUESTS.into());
    write_frame(&mut send, &proof(secret, conn, &hello.node, true)?).await?;
    Ok(hello.node)
}

/// Carry events both ways until the link is down.
async fn carry(shared: &Arc<Shared>, link: &Arc<Link>, mut events: mpsc::Receiver<Event>) {
    let send = async {
        let mut stream = link.conn.open_uni().await?;
        while let Some(e) = events.recv().await {
            write_frame(&mut stream, &e).await?;
        }
        anyhow::Ok(())
    };
    let receive = async {
        let mut stream = link.conn.accept_uni().await?;
        let mut scratch = Vec::new();
        while let Some(e) = read_frame(&mut stream, &mut scratch).await? {
            event(shared, link, e);
        }
        anyhow::Ok(())
    };
    let ended = tokio::select! {
        r = send => r,
        r = receive => r,
        e = link.conn.closed() => Err(e.into()),
    };
    if let Err(e) = ended {
        tracing::debug!("link with relay {}: {e:#}", link.node);
    }
    link.close(b"");
}

fn event(shared: &Arc<Shared>, link: &Arc<Link>, event: Event) {
    match event {
        Event::Detach { identity, conn } => owner::detach(shared, &link.node, &identity, conn),
        Event::Ack { identity, ids } => owner::ack(shared, identity, ids),
        Event::Room { room, members } => {
            let cluster = &shared.cluster;
            // unknown when the list is being changed: the relays restart
            let Some(n) = cluster.number(&link.node) else {
                return;
            };
            let lost = shared.rooms.set_remote(cluster.me, n, room, members);
            if lost && let Some(r) = shared.rooms.get(&room) {
                front::tell_room(shared, &r);
            }
        }
        Event::Deliver {
            identity,
            conn,
            message,
        } => front::deliver(shared, link, identity, conn, message),
        Event::Replaced { identity, conn } => shared.sessions.replaced(&identity, conn),
        Event::OneTimeLow {
            identity,
            conn,
            remaining,
        } => shared.sessions.one_time_low(&identity, conn, remaining),
        Event::Full(who) => owner::full(shared, &who),
        Event::Refused {
            identity,
            conn,
            count,
        } => shared.sessions.refused(&identity, conn, count),
        Event::Signal { to, payload } => owner::signal(shared, &to, &payload),
        Event::Signaled {
            identity,
            conn,
            payload,
        } => shared.sessions.signal(&identity, conn, payload),
        Event::Members(who) => members::learn(shared, who),
    }
}

/// Answer the requests of the relay that connected.
async fn requests(shared: &Arc<Shared>, link: &Arc<Link>) {
    while let Ok((mut send, mut recv)) = link.conn.accept_bi().await {
        let (shared, link) = (shared.clone(), link.clone());
        tokio::spawn(async move {
            let answer = async {
                let request = recv.read_to_end(MAX_REQUEST).await?;
                let request = postcard::from_bytes(&request)?;
                let reply = owner::serve(&shared, Some(&link), request).await;
                send.write_all(&postcard::to_allocvec(&reply)?).await?;
                anyhow::Ok(())
            };
            if let Err(e) = answer.await {
                tracing::debug!("request of relay {}: {e:#}", link.node);
            }
        });
    }
}

/// Forward what members connected to the other relay say.
async fn media(shared: &Shared, conn: &quinn::Connection) {
    while let Ok(d) = conn.read_datagram().await {
        let Some((room, rest)) = d.split_first_chunk::<16>() else {
            continue;
        };
        let Some((from, _)) = rest.split_first_chunk::<32>() else {
            continue;
        };
        if let Some(r) = shared.rooms.get(room) {
            r.forward_remote(from, Bytes::slice(&d, room.len() + from.len()..));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::tests::{relays, until};
    use clos_crypto::prims::random;

    #[tokio::test]
    async fn the_proof_is_of_the_secret_the_relay_and_the_connection() {
        let relays = relays(2).await;
        let [a, b] = [0, 1].map(|i| relays[i].shared.cluster.link(1 - i).unwrap());
        let [secret, other] = [(); 2].map(|_| Secret::new(&random::<32>()).unwrap());
        let of = |s, l: &Link, node| proof(s, &l.conn, node, false).unwrap();
        let good = of(&secret, &a, "a:1");
        assert_eq!(of(&secret, &a, "a:1"), good);
        assert_ne!(of(&other, &a, "a:1"), good);
        assert_ne!(of(&secret, &a, "b:1"), good);
        assert_ne!(of(&secret, &b, "a:1"), good);
        // what answers is another: a hello sent back proves nothing
        let answer = proof(&secret, &a.conn, "a:1", true).unwrap();
        assert_ne!(answer, good);
        assert!(welcomed(&secret, &a.conn, "a:1", Some(answer)).is_ok());
        for wrong in [None, Some(good), Some(random())] {
            assert!(welcomed(&secret, &a.conn, "a:1", wrong).is_err());
        }
        assert!(welcomed(&other, &a.conn, "a:1", Some(answer)).is_err());
        assert!(welcomed(&secret, &a.conn, "b:1", Some(answer)).is_err());
        assert!(welcomed(&secret, &b.conn, "a:1", Some(answer)).is_err());
    }

    #[tokio::test]
    async fn a_relay_that_accepts_proves_the_secret_too() {
        let relays = relays(2).await;
        let shared = &relays[1].shared;
        let (me, secret) = (&shared.cluster.nodes[1], shared.cluster.secret().unwrap());
        let config = client_config(shared.certs.native_der.clone()).unwrap();
        let endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let conn = endpoint.connect_with(config, relays[0].addr, "localhost");
        let conn = conn.unwrap().await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = Hello {
            version: VERSION,
            node: me.clone(),
            proof: proof(secret, &conn, me, false).unwrap(),
        };
        write_frame(&mut send, &hello).await.unwrap();
        let answer = read_frame(&mut recv, &mut Vec::new()).await.unwrap();
        assert!(welcomed(secret, &conn, me, answer).is_ok());
    }

    #[tokio::test]
    async fn a_relay_that_cannot_prove_who_it_is_is_refused() {
        let relays = relays(2).await;
        let shared = &relays[1].shared;
        let config = client_config(shared.certs.native_der.clone()).unwrap();
        let endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let conn = endpoint.connect_with(config, relays[0].addr, "localhost");
        let conn = conn.unwrap().await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = Hello {
            version: VERSION,
            node: shared.cluster.nodes[1].clone(),
            proof: random(),
        };
        write_frame(&mut send, &hello).await.unwrap();
        let answer = read_frame::<_, [u8; 32]>(&mut recv, &mut Vec::new()).await;
        assert!(!matches!(answer, Ok(Some(_))));
        assert!(matches!(
            conn.closed().await,
            quinn::ConnectionError::ApplicationClosed(_)
        ));
    }

    #[tokio::test]
    async fn a_link_that_is_closed_is_made_again() {
        let relays = relays(2).await;
        let cluster = &relays[0].shared.cluster;
        let link = cluster.link(1).unwrap();
        link.close(b"test");
        until(|| cluster.link(1).is_some_and(|l| l.id != link.id)).await;
    }
}
