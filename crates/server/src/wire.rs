//! A client's connection, whatever carries it: QUIC (native or WebTransport)
//! or, when the client's network blocks UDP, one TLS/TCP stream
//! ([`hearth_proto::tcp`]).

use bytes::Bytes;
use hearth_proto::tcp::TcpSession;
use web_transport_quinn::Session;

#[derive(Clone)]
pub enum Wire {
    Quic(Box<Session>),
    Tcp(TcpSession),
}

impl Wire {
    /// Never waits; false when dropped.
    pub fn send_datagram(&self, d: Bytes) -> bool {
        match self {
            Wire::Quic(s) => s.send_datagram(d).is_ok(),
            Wire::Tcp(s) => s.send_datagram(d),
        }
    }

    /// Bytes of datagrams waiting to be sent.
    pub fn queued(&self) -> usize {
        match self {
            Wire::Quic(s) => {
                crate::tls::DATAGRAM_SEND_BUFFER.saturating_sub(s.datagram_send_buffer_space())
            }
            Wire::Tcp(s) => s.queued(),
        }
    }

    /// Packets sent and lost on the path so far; None over TCP, which loses
    /// nothing.
    pub fn packet_counters(&self) -> Option<(u64, u64)> {
        match self {
            Wire::Quic(s) => {
                let p = quinn::Connection::stats(s).path;
                Some((p.sent_packets, p.lost_packets))
            }
            Wire::Tcp(_) => None,
        }
    }

    pub async fn read_datagram(&self) -> Option<Bytes> {
        match self {
            Wire::Quic(s) => s.read_datagram().await.ok(),
            Wire::Tcp(s) => s.recv_datagram().await,
        }
    }

    pub fn close(&self, code: u32, reason: &[u8]) {
        match self {
            Wire::Quic(s) => s.close(code, reason),
            Wire::Tcp(s) => s.close(code, reason),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quinn::rustls::{RootCertStore, pki_types::PrivatePkcs8KeyDer};
    use std::sync::Arc;

    /// A QUIC connection as the relay has it, and as its client does.
    async fn quic() -> (Wire, quinn::Connection, [quinn::Endpoint; 2]) {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["relay".into()]).unwrap();
        let cert = cert.self_signed(&key).unwrap().der().clone();
        let mut roots = RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let key = PrivatePkcs8KeyDer::from(key.serialize_der());
        let mut config = quinn::ServerConfig::with_single_cert(vec![cert], key.into()).unwrap();
        config.transport_config(Arc::new(crate::tls::transport()));
        let any = "127.0.0.1:0".parse().unwrap();
        let relay = quinn::Endpoint::server(config, any).unwrap();
        let client = quinn::Endpoint::client(any).unwrap();
        let config = quinn::ClientConfig::with_root_certificates(Arc::new(roots)).unwrap();
        let there = client
            .connect_with(config, relay.local_addr().unwrap(), "relay")
            .unwrap();
        let here = async { relay.accept().await.unwrap().await.unwrap() };
        let (here, there) = tokio::join!(here, there);
        let wire = Wire::Quic(Box::new(Session::raw(here)));
        (wire, there.unwrap(), [relay, client])
    }

    #[tokio::test]
    async fn a_quic_connection_carries_datagrams_and_tells_about_its_path() {
        let (wire, client, _endpoints) = quic().await;
        let idle = wire.queued();
        assert!(idle < 100, "{idle}: what quinn counts for one datagram");
        for n in 0..3 {
            assert!(wire.send_datagram(Bytes::from(vec![n; 1000])));
        }
        // nothing left yet: the connection's task has not run
        let queued = wire.queued() - idle;
        assert!((3000..3300).contains(&queued), "{queued}");
        assert!(!wire.send_datagram(Bytes::from(vec![0; 60_000])), "too big");
        for n in 0..3 {
            assert_eq!(client.read_datagram().await.unwrap(), vec![n; 1000]);
        }
        assert_eq!(wire.queued(), idle);
        let (sent, lost) = wire.packet_counters().unwrap();
        assert!(sent > 1 && lost == 0, "{sent} sent, {lost} lost");

        client.send_datagram(Bytes::from_static(b"voice")).unwrap();
        assert_eq!(wire.read_datagram().await.unwrap(), "voice");
        client.close(0u32.into(), b"");
        assert_eq!(wire.read_datagram().await, None);
    }

    #[tokio::test]
    async fn a_tcp_connection_carries_datagrams() {
        let (a, b) = tokio::io::duplex(4096);
        let [a, b] = [a, b].map(|s| {
            let (s, send, recv) =
                hearth_proto::tcp::start(s, 4096, std::time::Duration::from_secs(30));
            (Wire::Tcp(s), send, recv)
        });
        assert!(a.0.send_datagram(Bytes::from_static(b"voice")));
        assert_eq!(a.0.queued(), 5);
        assert_eq!(b.0.read_datagram().await.unwrap(), "voice");
        assert_eq!(a.0.packet_counters(), None, "TCP loses nothing");
        a.0.close(0, b"bye");
        assert_eq!(b.0.read_datagram().await, None);
    }
}
