//! The little a session must offer the connection loop: one ordered control
//! stream and unreliable datagrams. Implemented by raw QUIC on the desktop and
//! by the browser's WebTransport.

use crate::rt::{MaybeSend, MaybeSync};
use anyhow::Result;
use bytes::Bytes;
use std::future::Future;

pub trait Link: Clone + MaybeSend + MaybeSync + 'static {
    type Send: ByteSink + 'static;
    type Recv: ByteSource + 'static;

    /// Never waits: a datagram is dropped when the path is congested.
    fn send_datagram(&self, d: Bytes) -> bool;
    fn recv_datagram(&self) -> impl Future<Output = Result<Bytes>> + MaybeSend;
    fn close(&self, code: u32, reason: &str);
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
