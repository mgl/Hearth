//! Length-prefixed (u32 BE) postcard frames over any async byte stream.

use crate::{MAX_FRAME, ProtoError};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub async fn write_frame<W, T>(w: &mut W, msg: &T) -> Result<(), ProtoError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let body = postcard::to_allocvec(msg)?;
    if body.len() > MAX_FRAME {
        return Err(ProtoError::TooLarge(body.len()));
    }
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
    buf.extend_from_slice(&body);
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
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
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
        let (mut a, mut b) = tokio::io::duplex(1024);
        let m = ClientMsg::Send {
            req: 7,
            to: vec![[1; 32]],
            payload: vec![9; 100],
        };
        write_frame(&mut a, &m).await.unwrap();
        drop(a);
        let mut s = Vec::new();
        let got: Option<ClientMsg> = read_frame(&mut b, &mut s).await.unwrap();
        assert_eq!(got, Some(m));
        let eof: Option<ClientMsg> = read_frame(&mut b, &mut s).await.unwrap();
        assert!(eof.is_none());
    }

    #[tokio::test]
    async fn rejects_oversized() {
        let (mut a, mut b) = tokio::io::duplex(64);
        tokio::spawn(async move {
            a.write_all(&((MAX_FRAME as u32) + 1).to_be_bytes())
                .await
                .unwrap();
        });
        let mut s = Vec::new();
        let r: Result<Option<ClientMsg>, _> = read_frame(&mut b, &mut s).await;
        assert!(matches!(r, Err(ProtoError::TooLarge(_))));
    }
}
