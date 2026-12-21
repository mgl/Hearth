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
