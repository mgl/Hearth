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
    /// The fallback for networks that block UDP.
    fn over_tcp(&self) -> bool {
        false
    }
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
pub use native::{NativeLink, NativeRecv, NativeSend};

/// Desktop: raw QUIC, or the same protocol over TLS/TCP when the network
/// blocks UDP ([`hearth_proto::tcp`]).
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use hearth_proto::tcp::{ControlRecv, ControlSend, TcpSession};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use web_transport_quinn::{RecvStream, SendStream, Session};

    #[derive(Clone)]
    pub enum NativeLink {
        Quic(Box<Session>),
        Tcp(TcpSession),
    }

    pub enum NativeSend {
        Quic(SendStream),
        Tcp(ControlSend),
    }

    pub enum NativeRecv {
        Quic(RecvStream),
        Tcp(ControlRecv),
    }

    impl Link for NativeLink {
        type Send = NativeSend;
        type Recv = NativeRecv;

        fn send_datagram(&self, d: Bytes) -> bool {
            match self {
                NativeLink::Quic(s) => s.send_datagram(d).is_ok(),
                NativeLink::Tcp(s) => s.send_datagram(d),
            }
        }
        async fn recv_datagram(&self) -> Result<Bytes> {
            match self {
                NativeLink::Quic(s) => Ok(s.read_datagram().await?),
                NativeLink::Tcp(s) => s
                    .recv_datagram()
                    .await
                    .ok_or_else(|| anyhow::anyhow!("connection closed")),
            }
        }
        fn close(&self, code: u32, reason: &str) {
            match self {
                NativeLink::Quic(s) => s.close(code, reason.as_bytes()),
                NativeLink::Tcp(s) => s.close(code, reason.as_bytes()),
            }
        }
        fn over_tcp(&self) -> bool {
            matches!(self, NativeLink::Tcp(_))
        }
        fn path(&self) -> PathStats {
            let c: &quinn::Connection = match self {
                NativeLink::Quic(s) => s,
                // TCP hides its path: the RTT comes from pings, like in the
                // browser
                NativeLink::Tcp(s) => {
                    return PathStats {
                        queued: s.queued(),
                        ..PathStats::default()
                    };
                }
            };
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

    impl ByteSink for NativeSend {
        async fn write_all(&mut self, buf: &[u8]) -> Result<()> {
            match self {
                NativeSend::Quic(s) => Ok(SendStream::write_all(s, buf).await?),
                NativeSend::Tcp(s) => Ok(AsyncWriteExt::write_all(s, buf).await?),
            }
        }
    }

    impl ByteSource for NativeRecv {
        async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
            match self {
                NativeRecv::Quic(s) => Ok(RecvStream::read(s, buf).await?),
                NativeRecv::Tcp(s) => match AsyncReadExt::read(s, buf).await? {
                    0 if !buf.is_empty() => Ok(None),
                    n => Ok(Some(n)),
                },
            }
        }
    }
}

/// Two ends of a session over TCP, through a pipe that holds `pipe` bytes.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn tcp_pair(pipe: usize) -> [(NativeLink, NativeSend, NativeRecv); 2] {
    let (a, b) = tokio::io::duplex(pipe);
    [a, b].map(|s| {
        let (link, send, recv) =
            hearth_proto::tcp::start(s, 64 * 1024, std::time::Duration::from_secs(30));
        (
            NativeLink::Tcp(link),
            NativeSend::Tcp(send),
            NativeRecv::Tcp(recv),
        )
    })
}

#[cfg(target_arch = "wasm32")]
pub use web::{WebLink, WebRecv, WebSend};

/// Browser: WebTransport, or a WebSocket when the network blocks UDP.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use crate::net::ws::{WsLink, WsRecv, WsSend};
    use crate::net::wt::{WebTransport, WtRecv, WtSend};

    #[derive(Clone)]
    pub enum WebLink {
        Wt(WebTransport),
        Ws(WsLink),
    }

    pub enum WebSend {
        Wt(WtSend),
        Ws(WsSend),
    }

    pub enum WebRecv {
        Wt(WtRecv),
        Ws(WsRecv),
    }

    impl Link for WebLink {
        type Send = WebSend;
        type Recv = WebRecv;

        fn send_datagram(&self, d: Bytes) -> bool {
            match self {
                WebLink::Wt(s) => s.send_datagram(d),
                WebLink::Ws(s) => s.send_datagram(d),
            }
        }
        async fn recv_datagram(&self) -> Result<Bytes> {
            match self {
                WebLink::Wt(s) => s.recv_datagram().await,
                WebLink::Ws(s) => s.recv_datagram().await,
            }
        }
        fn close(&self, code: u32, reason: &str) {
            match self {
                WebLink::Wt(s) => s.close(code, reason),
                WebLink::Ws(s) => s.close(code, reason),
            }
        }
        fn over_tcp(&self) -> bool {
            matches!(self, WebLink::Ws(_))
        }
        fn path(&self) -> PathStats {
            match self {
                WebLink::Wt(s) => s.path(),
                WebLink::Ws(s) => s.path(),
            }
        }
    }

    impl ByteSink for WebSend {
        async fn write_all(&mut self, buf: &[u8]) -> Result<()> {
            match self {
                WebSend::Wt(s) => s.write_all(buf).await,
                WebSend::Ws(s) => s.write_all(buf).await,
            }
        }
    }

    impl ByteSource for WebRecv {
        async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
            match self {
                WebRecv::Wt(s) => s.read(buf).await,
                WebRecv::Ws(s) => s.read(buf).await,
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_tcp_session_carries_both_streams_until_closed() {
        let [(a, mut send, _a), (b, _b, mut recv)] = tcp_pair(4096);
        assert!(a.over_tcp());
        assert!(a.send_datagram(Bytes::from_static(b"voice")));
        assert_eq!(b.recv_datagram().await.unwrap(), "voice");
        send.write_all(b"control").await.unwrap();
        let mut buf = [0u8; 16];
        assert_eq!(recv.read(&mut []).await.unwrap(), Some(0));
        assert_eq!(recv.read(&mut buf).await.unwrap(), Some(7));
        assert_eq!(&buf[..7], b"control");
        a.close(0, "bye");
        // well before the idle timeout would end the session
        let end = std::time::Duration::from_secs(5);
        let end = tokio::time::timeout(end, b.recv_datagram()).await;
        assert!(end.expect("told at once").is_err());
        assert_eq!(recv.read(&mut buf).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_tcp_session_tells_what_waits_to_be_sent() {
        // nobody reads the other end of the pipe
        let (pipe, _held) = tokio::io::duplex(16);
        let (s, _send, _recv) =
            hearth_proto::tcp::start(pipe, 64 * 1024, std::time::Duration::from_secs(30));
        let link = NativeLink::Tcp(s);
        assert_eq!(link.path().queued, 0);
        assert!(link.send_datagram(Bytes::from(vec![0; 300])));
        assert_eq!(link.path().queued, 300);
        assert_eq!(link.path().rtt_ms, None, "TCP hides its path");
    }
}
