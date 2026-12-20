//! The relay's UDP socket, wrapped so that shutdown can wait until it is
//! closed. quinn closes it from its own driver task once the last handle to
//! the endpoint is gone, some time after `Endpoint` is dropped; a relay that
//! restarts in place needs the port back before it binds again.

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Runtime, UdpPoller};
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::sync::oneshot;

/// Bind `addr` for quinn. The receiver completes once the socket is closed.
pub fn bind(
    addr: SocketAddr,
    runtime: &Arc<dyn Runtime>,
) -> io::Result<(Arc<dyn AsyncUdpSocket>, oneshot::Receiver<()>)> {
    let inner = runtime.wrap_udp_socket(std::net::UdpSocket::bind(addr)?)?;
    let (tx, rx) = oneshot::channel();
    let socket = Closing {
        inner: Some(inner),
        closed: Some(tx),
    };
    Ok((Arc::new(socket), rx))
}

struct Closing {
    inner: Option<Arc<dyn AsyncUdpSocket>>,
    closed: Option<oneshot::Sender<()>>,
}

impl Closing {
    fn inner(&self) -> &Arc<dyn AsyncUdpSocket> {
        self.inner.as_ref().expect("taken only on drop")
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        // the pollers that held the socket hold this wrapper too, and drop
        // their own share of the socket first (`Poller`): this is the last
        drop(self.inner.take());
        if let Some(tx) = self.closed.take() {
            let _ = tx.send(());
        }
    }
}

impl fmt::Debug for Closing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner().fmt(f)
    }
}

impl AsyncUdpSocket for Closing {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Poller {
            inner: self.inner().clone().create_io_poller(),
            _socket: self,
        })
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        self.inner().try_send(transmit)
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        self.inner().poll_recv(cx, bufs, meta)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner().local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.inner().max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner().max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.inner().may_fragment()
    }
}

/// Fields drop in order: the socket's poller, then the wrapper.
#[derive(Debug)]
struct Poller {
    inner: Pin<Box<dyn UdpPoller>>,
    _socket: Arc<Closing>,
}

impl UdpPoller for Poller {
    fn poll_writable(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_writable(cx)
    }
}
