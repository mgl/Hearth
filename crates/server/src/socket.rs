//! The relay's sockets: UDP and TCP on the same port. The UDP one is
//! wrapped so that shutdown can wait until it is closed. quinn closes it from
//! its own driver task once the last handle to the endpoint is gone, some time
//! after `Endpoint` is dropped; a relay that restarts in place needs the port
//! back before it binds again. And its tasks can be ended ([`Tasks`]).

use hearth_crypto::prims::random;
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Runtime, UdpPoller};
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Attempts to bind: a port may be free for one protocol only.
const PORT_TRIES: usize = 100;
/// The first of the ports for anyone's use, which go up to the last.
const DYNAMIC_PORTS: u16 = 49152;
/// Bytes of packets that wait to be read, and as many to be sent: the first
/// that the system takes.
const SIZES: [usize; 4] = [8 << 20, 4 << 20, 1 << 20, 1 << 18];
/// With less, the log says how to have more.
const ENOUGH: usize = 2 << 20;

/// Runs quinn's tasks until the token is cancelled. quinn has no other way to
/// end them, and keeps for 30 s a connection whose first packet to arrive
/// closes it: its client gave up, and the packets before were lost.
#[derive(Debug)]
pub struct Tasks(pub CancellationToken);

impl Runtime for Tasks {
    fn new_timer(&self, i: std::time::Instant) -> Pin<Box<dyn quinn::AsyncTimer>> {
        quinn::TokioRuntime.new_timer(i)
    }

    fn spawn(&self, task: Pin<Box<dyn Future<Output = ()> + Send>>) {
        tokio::spawn(self.0.clone().run_until_cancelled_owned(task));
    }

    fn wrap_udp_socket(&self, t: std::net::UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        quinn::TokioRuntime.wrap_udp_socket(t)
    }
}

pub struct Bound {
    /// The UDP socket, for quinn.
    pub udp: Arc<dyn AsyncUdpSocket>,
    /// Completes once the UDP socket is closed.
    pub udp_closed: oneshot::Receiver<()>,
    /// Another service may hold the TCP side of a port set by the operator.
    pub tcp: io::Result<TcpListener>,
}

/// Bind `addr` for UDP and TCP. With port 0, the port is free for both, and
/// drawn at random: the system gives neighbours in turn, and Windows keeps
/// whole ranges of UDP ports for itself, so that all attempts could fail.
pub async fn bind(addr: SocketAddr, runtime: &Arc<dyn Runtime>) -> io::Result<Bound> {
    let mut error = None;
    for _ in 0..PORT_TRIES {
        let port = match addr.port() {
            0 => u16::from_be_bytes(random()) | DYNAMIC_PORTS,
            chosen => chosen,
        };
        let at = SocketAddr::new(addr.ip(), port);
        let tcp = TcpListener::bind(at).await;
        match std::net::UdpSocket::bind(at) {
            Ok(udp) if addr.port() != 0 || tcp.is_ok() => {
                widen(&udp);
                let (udp, udp_closed) = wrap(runtime.wrap_udp_socket(udp)?);
                return Ok(Bound {
                    udp,
                    udp_closed,
                    tcp,
                });
            }
            Ok(_) => error = tcp.err(),
            Err(e) => error = Some(e),
        }
    }
    Err(error.expect("tried at least once"))
}

/// Have the system keep more of the packets that arrive while the relay is
/// busy, as when many clients come back at once: with the usual 200 KiB, most
/// are lost, and those clients wait for seconds. It may allow less.
fn widen(udp: &std::net::UdpSocket) {
    let socket = socket2::SockRef::from(udp);
    // some systems refuse what is too much, others give what they can
    let _ = SIZES
        .iter()
        .find(|b| socket.set_recv_buffer_size(**b).is_ok());
    let _ = SIZES
        .iter()
        .find(|b| socket.set_send_buffer_size(**b).is_ok());
    let got = socket.recv_buffer_size().unwrap_or(0);
    if got < ENOUGH {
        tracing::info!(
            "the system keeps {} KiB of incoming packets: for thousands of clients, \
             raise its limit (net.core.rmem_max on Linux)",
            got / 1024
        );
    }
}

/// The wrapper around `inner`, and its signal.
fn wrap(inner: Arc<dyn AsyncUdpSocket>) -> (Arc<dyn AsyncUdpSocket>, oneshot::Receiver<()>) {
    let (tx, rx) = oneshot::channel();
    let socket = Closing {
        inner: Some(inner),
        closed: Some(tx),
    };
    (Arc::new(socket), rx)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A socket that answers with values of its own and records its drop.
    #[derive(Debug)]
    struct Fake {
        fragment: bool,
        dropped: Arc<AtomicBool>,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    #[derive(Debug)]
    struct Busy(#[allow(dead_code)] Arc<Fake>);

    impl UdpPoller for Busy {
        fn poll_writable(self: Pin<&mut Self>, _: &mut Context) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    impl AsyncUdpSocket for Fake {
        fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
            Box::pin(Busy(self))
        }
        fn try_send(&self, _: &Transmit) -> io::Result<()> {
            Err(io::ErrorKind::WouldBlock.into())
        }
        fn poll_recv(
            &self,
            _: &mut Context,
            _: &mut [IoSliceMut<'_>],
            _: &mut [RecvMeta],
        ) -> Poll<io::Result<usize>> {
            Poll::Pending
        }
        fn local_addr(&self) -> io::Result<SocketAddr> {
            Ok("192.0.2.1:7".parse().unwrap())
        }
        fn max_transmit_segments(&self) -> usize {
            7
        }
        fn max_receive_segments(&self) -> usize {
            9
        }
        fn may_fragment(&self) -> bool {
            self.fragment
        }
    }

    #[test]
    fn the_socket_keeps_as_much_as_the_system_allows() {
        let udp = || std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let (plain, wide) = (udp(), udp());
        widen(&wide);
        let size = |s| socket2::SockRef::from(s).recv_buffer_size().unwrap();
        assert!(size(&wide) >= size(&plain));
        // what the system gives to who asks for the most
        let most = udp();
        let most = socket2::SockRef::from(&most);
        if most.set_recv_buffer_size(SIZES[0]).is_ok() {
            assert_eq!(size(&wide), most.recv_buffer_size().unwrap());
        }
    }

    fn fake(fragment: bool) -> (Arc<dyn AsyncUdpSocket>, Arc<AtomicBool>) {
        let dropped = Arc::new(AtomicBool::new(false));
        let fake = Fake {
            fragment,
            dropped: dropped.clone(),
        };
        (Arc::new(fake), dropped)
    }

    #[tokio::test]
    async fn a_chosen_port_is_free_for_udp_and_tcp() {
        let runtime: Arc<dyn Runtime> = Arc::new(quinn::TokioRuntime);
        let any = "127.0.0.1:0".parse().unwrap();
        // held for TCP only: some of the ports drawn later are among them
        let mut held = Vec::new();
        for _ in 0..400 {
            let b = bind(any, &runtime).await.unwrap();
            let tcp = b.tcp.as_ref().expect("TCP too").local_addr().unwrap();
            assert_eq!(tcp, b.udp.local_addr().unwrap());
            assert!(tcp.port() >= DYNAMIC_PORTS);
            held.push(b.tcp);
        }
    }

    #[tokio::test]
    async fn a_port_set_by_the_operator_needs_only_udp() {
        let runtime: Arc<dyn Runtime> = Arc::new(quinn::TokioRuntime);
        // free for both: Windows keeps ports for itself, not the same for each
        let any = "127.0.0.1:0".parse().unwrap();
        let free = bind(any, &runtime).await.unwrap();
        let addr = free.udp.local_addr().unwrap();
        let _other = free.tcp.unwrap();
        drop(free.udp);
        free.udp_closed.await.unwrap();
        let b = bind(addr, &runtime).await.unwrap();
        assert_eq!(b.udp.local_addr().unwrap(), addr);
        assert!(b.tcp.is_err(), "held by another service");
        // the UDP side taken as well: no relay
        assert!(bind(addr, &runtime).await.is_err());
    }

    #[test]
    fn the_wrapper_is_the_socket_it_wraps() {
        for fragment in [false, true] {
            let (inner, _) = fake(fragment);
            let (s, _) = wrap(inner);
            assert_eq!(s.max_transmit_segments(), 7);
            assert_eq!(s.max_receive_segments(), 9);
            assert_eq!(s.may_fragment(), fragment);
            assert_eq!(s.local_addr().unwrap().port(), 7);
            let transmit = Transmit {
                destination: "192.0.2.2:9".parse().unwrap(),
                ecn: None,
                contents: b"x",
                segment_size: None,
                src_ip: None,
            };
            assert_eq!(
                s.try_send(&transmit).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            assert!(format!("{s:?}").contains("Fake"));
            let waker = std::task::Waker::noop();
            let mut cx = Context::from_waker(waker);
            let mut buf = [0u8; 8];
            let mut meta = [RecvMeta::default()];
            let mut bufs = [IoSliceMut::new(&mut buf)];
            assert!(s.poll_recv(&mut cx, &mut bufs, &mut meta).is_pending());
            assert!(
                s.clone()
                    .create_io_poller()
                    .as_mut()
                    .poll_writable(&mut cx)
                    .is_pending()
            );
        }
    }

    #[test]
    fn the_signal_comes_once_the_socket_is_closed() {
        let (inner, dropped) = fake(false);
        let (s, mut closed) = wrap(inner);
        let poller = s.clone().create_io_poller();
        drop(s);
        // a poller still holds the socket
        assert!(closed.try_recv().is_err());
        assert!(!dropped.load(Ordering::SeqCst));
        drop(poller);
        assert_eq!(closed.try_recv(), Ok(()));
        assert!(dropped.load(Ordering::SeqCst));
    }
}
