//! Length-prefixed (u32 BE) postcard frames over any async byte stream.

use crate::{MAX_FRAME, ProtoError};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub async fn write_frame<W, T>(w: &mut W, msg: &T) -> Result<(), ProtoError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let mut buf = postcard::to_extend(msg, vec![0; 4])?;
    let len = buf.len() - 4;
    if len > MAX_FRAME {
        return Err(ProtoError::TooLarge(len));
    }
    buf[..4].copy_from_slice(&(len as u32).to_be_bytes());
    w.write_all(&buf).await?;
    Ok(())
}

/// Reads one frame. `scratch` is reused between calls to avoid allocations.
/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub async fn read_frame<R, T>(r: &mut R, scratch: &mut Vec<u8>) -> Result<Option<T>, ProtoError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    read_small_frame(r, scratch, MAX_FRAME).await
}

/// [`read_frame`] from someone who may not send more than `max` bytes yet:
/// nothing is kept, nor decoded, of a longer one.
pub async fn read_small_frame<R, T>(
    r: &mut R,
    scratch: &mut Vec<u8>,
    max: usize,
) -> Result<Option<T>, ProtoError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(ProtoError::TooLarge(len));
    }
    scratch.clear();
    scratch.resize(len, 0);
    r.read_exact(scratch).await?;
    Ok(Some(postcard::from_bytes(scratch)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    #[tokio::test]
    async fn roundtrip() {
        crate::within(async {
            let (mut a, mut b) = tokio::io::duplex(1024);
            let m = ClientMsg::Send {
                req: 7,
                to: vec![[1; 32].into()],
                payload: vec![9; 100],
            };
            write_frame(&mut a, &m).await.unwrap();
            drop(a);
            let mut s = Vec::new();
            let got: Option<ClientMsg> = read_frame(&mut b, &mut s).await.unwrap();
            assert_eq!(got, Some(m));
            let eof: Option<ClientMsg> = read_frame(&mut b, &mut s).await.unwrap();
            assert!(eof.is_none());
        })
        .await
    }

    /// A reader that fails like a reset connection.
    struct Reset;
    impl AsyncRead for Reset {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
        }
    }

    #[tokio::test]
    async fn errors_are_not_end_of_stream() {
        crate::within(async {
            let r: Result<Option<ClientMsg>, _> = read_frame(&mut Reset, &mut Vec::new()).await;
            assert!(matches!(r, Err(ProtoError::Io(_))));
        })
        .await
    }

    #[tokio::test]
    async fn largest_frame_crosses() {
        crate::within(async {
            // a byte vector of MAX_FRAME - 3 encodes as a 3-byte length + data
            let biggest = vec![1u8; MAX_FRAME - 3];
            assert_eq!(postcard::to_allocvec(&biggest).unwrap().len(), MAX_FRAME);
            let (mut a, mut b) = tokio::io::duplex(1 << 20);
            write_frame(&mut a, &biggest).await.unwrap();
            let got: Option<Vec<u8>> = read_frame(&mut b, &mut Vec::new()).await.unwrap();
            assert_eq!(got, Some(biggest));
            let r = write_frame(&mut a, &vec![1u8; MAX_FRAME - 2]).await;
            assert!(matches!(r, Err(ProtoError::TooLarge(n)) if n == MAX_FRAME + 1));

            for (most, fits) in [(8, true), (7, false)] {
                let (mut a, mut b) = tokio::io::duplex(64);
                write_frame(&mut a, &[7u8; 8]).await.unwrap();
                let got = read_small_frame::<_, [u8; 8]>(&mut b, &mut Vec::new(), most).await;
                assert_eq!(got.is_ok(), fits, "{got:?}");
            }
        })
        .await
    }

    #[tokio::test]
    async fn rejects_oversized() {
        crate::within(async {
            let (mut a, mut b) = tokio::io::duplex(64);
            tokio::spawn(async move {
                a.write_all(&((MAX_FRAME as u32) + 1).to_be_bytes())
                    .await
                    .unwrap();
            });
            let mut s = Vec::new();
            let r: Result<Option<ClientMsg>, _> = read_frame(&mut b, &mut s).await;
            assert!(matches!(r, Err(ProtoError::TooLarge(_))));
        })
        .await
    }
}
