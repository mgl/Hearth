//! Hearth over one TLS/TCP stream, for networks that block UDP.
//!
//! The control stream and the media datagrams share the stream as
//! [`records`](crate::record). Datagrams wait in a bounded queue and
//! are dropped when it is full, as QUIC datagrams are; control bytes are
//! never dropped. A record is written as soon as the previous one has left,
//! datagrams first, so a burst of control traffic (history sync) does not
//! hold the voice back longer than one record.

use bytes::Bytes;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter, ReadHalf, WriteHalf,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::io::simplex;

use crate::record::{
    CLOSE as KIND_CLOSE, CONTROL as KIND_CONTROL, DATAGRAM as KIND_DATAGRAM, HEADER,
    MAX as MAX_RECORD,
};
/// Control bytes buffered between the application and the stream.
const CONTROL_PIPE: usize = 64 * 1024;
/// Received datagrams not yet taken by the application.
const INCOMING: usize = 256;

/// Bytes the kernel may hold unsent (beyond what is in flight): about 0.4 s
/// of audio at the lowest rate, so a congested path queues voice in our
/// datagram queue, which drops it, and not in the kernel, which would not.
const KERNEL_UNSENT: u32 = 2048;

/// Socket options for voice over TCP: no Nagle delay, a bounded kernel send
/// queue, and keepalives so a vanished peer is noticed.
pub fn tune(stream: &tokio::net::TcpStream) {
    let _ = stream.set_nodelay(true);
    let sock = socket2::SockRef::from(stream);
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5));
    let _ = sock.set_tcp_keepalive(&keepalive);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let _ = sock.set_tcp_notsent_lowat(KERNEL_UNSENT);
    #[cfg(target_os = "macos")]
    #[expect(unsafe_code, reason = "an option that socket2 does not have")]
    {
        use std::os::fd::AsRawFd;
        // <netinet/tcp.h>, not exported by libc for Apple targets
        const TCP_NOTSENT_LOWAT: libc::c_int = 0x201;
        let v = KERNEL_UNSENT as libc::c_int;
        // SAFETY: a valid socket, an int option of the right size
        unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                TCP_NOTSENT_LOWAT,
                (&v as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
    // no unsent-bytes limit on Windows: a small send buffer instead
    #[cfg(windows)]
    let _ = sock.set_send_buffer_size(4 * KERNEL_UNSENT as usize);
}

/// The application's end of the control stream.
pub type ControlSend = simplex::Sender;
pub type ControlRecv = simplex::Receiver;

struct Shared {
    datagrams: Mutex<VecDeque<Bytes>>,
    queued: AtomicUsize,
    limit: usize,
    wake: Notify,
    close: Mutex<Option<(u32, Vec<u8>)>>,
    ended: AtomicBool,
}

/// One multiplexed session: datagram I/O and closing. Cheap to clone.
#[derive(Clone)]
pub struct TcpSession {
    shared: Arc<Shared>,
    incoming: Arc<tokio::sync::Mutex<mpsc::Receiver<Bytes>>>,
}

impl TcpSession {
    /// Never waits: `false` when the session ended or the queue is full.
    pub fn send_datagram(&self, d: Bytes) -> bool {
        let s = &self.shared;
        if s.ended.load(Ordering::Acquire) || d.len() > MAX_RECORD {
            return false;
        }
        let mut q = s.datagrams.lock().unwrap();
        if s.queued.load(Ordering::Relaxed) + d.len() > s.limit {
            return false;
        }
        s.queued.fetch_add(d.len(), Ordering::Relaxed);
        q.push_back(d);
        drop(q);
        s.wake.notify_one();
        true
    }

    /// Bytes of datagrams waiting to be written.
    pub fn queued(&self) -> usize {
        self.shared.queued.load(Ordering::Relaxed)
    }

    /// The next datagram from the peer; `None` once the session ended.
    pub async fn recv_datagram(&self) -> Option<Bytes> {
        self.incoming.lock().await.recv().await
    }

    /// Tell the peer and end the session (queued datagrams are dropped).
    pub fn close(&self, code: u32, reason: &[u8]) {
        let mut c = self.shared.close.lock().unwrap();
        if c.is_none() {
            *c = Some((code, reason[..reason.len().min(256)].to_vec()));
        }
        drop(c);
        self.shared.wake.notify_one();
    }

    pub fn is_ended(&self) -> bool {
        self.shared.ended.load(Ordering::Acquire)
    }
}

/// Run the session over `stream` (an established TLS stream). `limit`
/// bounds the queued datagram bytes; without a record from the peer for
/// `idle`, the session ends (the peers ping well within it).
pub fn start<S>(stream: S, limit: usize, idle: Duration) -> (TcpSession, ControlSend, ControlRecv)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let shared = Arc::new(Shared {
        datagrams: Mutex::new(VecDeque::new()),
        queued: AtomicUsize::new(0),
        limit,
        wake: Notify::new(),
        close: Mutex::new(None),
        ended: AtomicBool::new(false),
    });
    let (rd, wr) = tokio::io::split(stream);
    let (net_in, app_in) = simplex::new(CONTROL_PIPE);
    let (app_out, net_out) = simplex::new(CONTROL_PIPE);
    let (in_tx, in_rx) = mpsc::channel(INCOMING);
    tokio::spawn(read_loop(rd, net_in, in_tx, shared.clone(), idle));
    tokio::spawn(write_loop(wr, net_out, shared.clone()));
    (
        TcpSession {
            shared,
            incoming: Arc::new(tokio::sync::Mutex::new(in_rx)),
        },
        app_out,
        app_in,
    )
}

async fn read_loop<R: AsyncRead>(
    rd: ReadHalf<R>,
    mut control: ControlSend,
    datagrams: mpsc::Sender<Bytes>,
    shared: Arc<Shared>,
    idle: Duration,
) {
    let mut rd = tokio::io::BufReader::new(rd);
    let mut header = [0u8; HEADER];
    loop {
        match tokio::time::timeout(idle, rd.read_exact(&mut header)).await {
            Ok(Ok(_)) => {}
            _ => break,
        }
        let len = u16::from_be_bytes([header[1], header[2]]) as usize;
        let mut payload = vec![0u8; len];
        if rd.read_exact(&mut payload).await.is_err() {
            break;
        }
        match header[0] {
            KIND_CONTROL => {
                if control.write_all(&payload).await.is_err() {
                    break;
                }
            }
            // dropped when the application falls behind, like QUIC's buffer
            KIND_DATAGRAM => {
                let sent = datagrams.try_send(Bytes::from(payload));
                // whoever goes on after the end is not listened to
                if matches!(sent, Err(mpsc::error::TrySendError::Closed(_))) {
                    break;
                }
            }
            // KIND_CLOSE, or a kind this version does not know
            _ => break,
        }
    }
    shared.ended.store(true, Ordering::Release);
    let _ = control.shutdown().await;
    shared.wake.notify_one();
}

async fn write_record<W: AsyncWrite + Unpin>(
    w: &mut W,
    kind: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let len = payload.len() as u16;
    w.write_all(&[kind, (len >> 8) as u8, len as u8]).await?;
    w.write_all(payload).await
}

async fn write_loop<W: AsyncWrite>(
    wr: WriteHalf<W>,
    mut control: ControlRecv,
    shared: Arc<Shared>,
) {
    let mut w = BufWriter::new(wr);
    let mut buf = vec![0u8; 16 * 1024];
    let mut control_open = true;
    let result: std::io::Result<()> = async {
        loop {
            loop {
                let d = shared.datagrams.lock().unwrap().pop_front();
                let Some(d) = d else { break };
                shared.queued.fetch_sub(d.len(), Ordering::Relaxed);
                write_record(&mut w, KIND_DATAGRAM, &d).await?;
            }
            let close = shared.close.lock().unwrap().take();
            if let Some((code, reason)) = close {
                let mut p = code.to_be_bytes().to_vec();
                p.extend_from_slice(&reason);
                write_record(&mut w, KIND_CLOSE, &p).await?;
                return Ok(());
            }
            if shared.ended.load(Ordering::Acquire) {
                return Ok(());
            }
            w.flush().await?;
            tokio::select! {
                biased;
                _ = shared.wake.notified() => {}
                n = control.read(&mut buf), if control_open => match n {
                    Ok(0) | Err(_) => control_open = false,
                    Ok(n) => write_record(&mut w, KIND_CONTROL, &buf[..n]).await?,
                },
            }
        }
    }
    .await;
    let _ = result;
    shared.ended.store(true, Ordering::Release);
    let _ = w.shutdown().await;
    let dropped = std::mem::take(&mut *shared.datagrams.lock().unwrap());
    shared
        .queued
        .fetch_sub(dropped.iter().map(Bytes::len).sum(), Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn a_peer_that_goes_on_after_the_end_is_dropped() {
        crate::within(async {
            let (a, mut b) = tokio::io::duplex(4096);
            let (session, ..) = start(a, 8192, Duration::from_secs(600));
            session.close(1, b"");
            drop(session);
            // the stream fails once nobody reads it
            while write_record(&mut b, KIND_DATAGRAM, b"more").await.is_ok() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
    }

    #[tokio::test]
    async fn control_and_datagrams_both_ways() {
        crate::within(async {
            let (a, b) = tokio::io::duplex(4096);
            let (sa, mut a_out, mut a_in) = start(a, 8192, IDLE);
            let (sb, mut b_out, mut b_in) = start(b, 8192, IDLE);
            a_out.write_all(b"hello over tcp").await.unwrap();
            let mut got = [0u8; 14];
            b_in.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"hello over tcp");
            b_out.write_all(b"back").await.unwrap();
            let mut got = [0u8; 4];
            a_in.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"back");
            for i in 0..10u8 {
                assert!(sa.send_datagram(Bytes::from(vec![i; 100])));
            }
            for i in 0..10u8 {
                assert_eq!(sb.recv_datagram().await.unwrap(), Bytes::from(vec![i; 100]));
            }
            assert!(sb.send_datagram(Bytes::from_static(b"pong")));
            assert_eq!(
                sa.recv_datagram().await.unwrap(),
                Bytes::from_static(b"pong")
            );
        })
        .await
    }

    #[tokio::test]
    async fn full_queue_drops_datagrams_not_control() {
        crate::within(async {
            // the peer never reads: the stream fills, then the datagram queue
            let (a, _b) = tokio::io::duplex(1024);
            let (sa, mut a_out, _a_in) = start(a, 2000, IDLE);
            let mut refused = 0;
            for _ in 0..200 {
                if !sa.send_datagram(Bytes::from(vec![0; 100])) {
                    refused += 1;
                }
                tokio::task::yield_now().await;
            }
            assert!(refused > 100, "refused {refused}");
            assert!(sa.queued() <= 2000);
            // control still accepted (buffered in the pipe), never dropped
            a_out.write_all(&[1; 1000]).await.unwrap();
        })
        .await
    }

    #[tokio::test]
    async fn close_ends_both_sides() {
        crate::within(async {
            let (a, b) = tokio::io::duplex(4096);
            let (sa, _a_out, _a_in) = start(a, 8192, IDLE);
            let (sb, _b_out, mut b_in) = start(b, 8192, IDLE);
            sa.close(0, b"bye");
            assert!(sb.recv_datagram().await.is_none());
            let mut rest = Vec::new();
            b_in.read_to_end(&mut rest).await.unwrap();
            assert!(sb.is_ended());
            assert!(!sa.send_datagram(Bytes::from_static(b"late")));
        })
        .await
    }

    #[tokio::test]
    async fn record_and_queue_limits_are_inclusive() {
        crate::within(async {
            let (a, b) = tokio::io::duplex(1 << 20);
            let (sa, _a_out, _a_in) = start(a, MAX_RECORD + 300, IDLE);
            let (sb, _b_out, _b_in) = start(b, 8192, IDLE);
            assert!(!sa.is_ended());
            assert!(!sa.send_datagram(Bytes::from(vec![1; MAX_RECORD + 1])));
            // nothing has been written yet (the writer has not run): the queue
            // takes exactly its limit
            assert!(sa.send_datagram(Bytes::from(vec![2; MAX_RECORD])));
            for _ in 0..3 {
                assert!(sa.send_datagram(Bytes::from(vec![3; 100])));
            }
            assert_eq!(sa.queued(), MAX_RECORD + 300);
            assert!(!sa.send_datagram(Bytes::from(vec![4; 1])));
            // the largest record crosses intact (its length uses both bytes)
            assert_eq!(sb.recv_datagram().await.unwrap().len(), MAX_RECORD);
            for _ in 0..3 {
                assert_eq!(sb.recv_datagram().await.unwrap().len(), 100);
            }
            assert_eq!(sa.queued(), 0);
        })
        .await
    }

    #[tokio::test]
    async fn control_is_buffered_while_the_network_stalls() {
        crate::within(async {
            // the peer never reads: the control pipe still takes 32 KiB
            let (a, _b) = tokio::io::duplex(1024);
            let (_sa, mut a_out, _a_in) = start(a, 2000, IDLE);
            tokio::time::timeout(Duration::from_secs(5), a_out.write_all(&[5; 32 * 1024]))
                .await
                .expect("control pipe too small")
                .unwrap();
        })
        .await
    }

    #[tokio::test]
    async fn tuned_socket_sends_without_delay() {
        crate::within(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let connect = tokio::net::TcpStream::connect(listener.local_addr().unwrap());
            let (stream, _) = tokio::join!(connect, listener.accept());
            let stream = stream.unwrap();
            tune(&stream);
            assert!(stream.nodelay().unwrap());
            assert!(socket2::SockRef::from(&stream).keepalive().unwrap());
        })
        .await
    }

    #[tokio::test]
    async fn silent_peer_times_out() {
        crate::within(async {
            let (a, _b) = tokio::io::duplex(4096);
            let (sa, _a_out, _a_in) = start(a, 8192, Duration::from_millis(100));
            assert!(sa.recv_datagram().await.is_none());
            assert!(sa.is_ended());
        })
        .await
    }
}
