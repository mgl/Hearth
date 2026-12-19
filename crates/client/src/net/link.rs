//! The little a session must offer the connection loop: one ordered control
//! stream and unreliable datagrams. Implemented by raw QUIC on the desktop and
//! by the browser's WebTransport.

use crate::rt::{MaybeSend, MaybeSync};
use anyhow::Result;
use bytes::Bytes;
use std::future::Future;

/// What the transport knows about the path, for rate adaptation.
#[derive(Clone, Copy, Debug, Default)]
pub struct PathStats {
    pub rtt_ms: Option<u32>,
    pub min_rtt_ms: Option<u32>,
    pub sent_packets: u64,
    pub lost_packets: u64,
    /// Bytes of datagrams waiting to be sent.
    pub queued: usize,
}

pub trait Link: Clone + MaybeSend + MaybeSync + 'static {
    type Send: ByteSink + 'static;
    type Recv: ByteSource + 'static;

    /// Never waits: a datagram is dropped when the path is congested.
    fn send_datagram(&self, d: Bytes) -> bool;
    fn recv_datagram(&self) -> impl Future<Output = Result<Bytes>> + MaybeSend;
    fn close(&self, code: u32, reason: &str);
    /// Nothing known by default (the browser exposes no path statistics; it
    /// bounds its datagram queue itself, see `wt.rs`).
    fn path(&self) -> PathStats {
        PathStats::default()
    }
}

pub trait ByteSink: MaybeSend {
    fn write_all(&mut self, buf: &[u8]) -> impl Future<Output = Result<()>> + MaybeSend;
}

pub trait ByteSource: MaybeSend {
    /// `Ok(None)` at the end of the stream.
    fn read(&mut self, buf: &mut [u8]) -> impl Future<Output = Result<Option<usize>>> + MaybeSend;
}

#[cfg(not(target_arch = "wasm32"))]
mod quic {
    use super::*;
    use web_transport_quinn::{RecvStream, SendStream, Session};

    impl Link for Session {
        type Send = SendStream;
        type Recv = RecvStream;

        fn send_datagram(&self, d: Bytes) -> bool {
            Session::send_datagram(self, d).is_ok()
        }
        async fn recv_datagram(&self) -> Result<Bytes> {
            Ok(self.read_datagram().await?)
        }
        fn close(&self, code: u32, reason: &str) {
            Session::close(self, code, reason.as_bytes())
        }
        fn path(&self) -> PathStats {
            let c: &quinn::Connection = self;
            let p = c.stats().path;
            let probe = hearth_proto::quic::probe(c);
            PathStats {
                rtt_ms: probe
                    .as_ref()
                    .and_then(|p| p.rtt_ms())
                    .or(Some(c.rtt().as_millis().min(u32::MAX as u128) as u32)),
                min_rtt_ms: probe.and_then(|p| p.min_ms()),
                sent_packets: p.sent_packets,
                lost_packets: p.lost_packets,
                queued: crate::net::native::DATAGRAM_SEND_BUFFER
                    .saturating_sub(c.datagram_send_buffer_space()),
            }
        }
    }

    impl ByteSink for SendStream {
        async fn write_all(&mut self, buf: &[u8]) -> Result<()> {
            Ok(SendStream::write_all(self, buf).await?)
        }
    }

    impl ByteSource for RecvStream {
        async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
            Ok(RecvStream::read(self, buf).await?)
        }
    }
}
