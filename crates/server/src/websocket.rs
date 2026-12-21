//! Browsers whose network blocks UDP: a WebSocket on the TCP port, at
//! [`WEB_PATH`], whose binary messages carry the records of the TCP fallback
//! ([`hearth_proto::tcp`]) as a byte stream.

use futures_util::{SinkExt, StreamExt};
use hearth_proto::WEB_PATH;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// Bytes between the WebSocket and the record layer: small, so a congested
/// path backs up into the record layer's datagram queue, which drops voice,
/// and not here, which would delay it.
const PIPE: usize = 4096;
/// Largest message: a control frame (256 KiB) in records, with room to spare.
const MAX_MESSAGE: usize = 512 * 1024;

/// The WebSocket handshake, then its messages as a byte stream.
pub async fn accept<S>(stream: S) -> anyhow::Result<DuplexStream>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let path = |req: &Request, resp: Response| {
        if req.uri().path() == WEB_PATH {
            Ok(resp)
        } else {
            let mut e = ErrorResponse::new(None);
            *e.status_mut() = StatusCode::NOT_FOUND;
            Err(e)
        }
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let ws = tokio_tungstenite::accept_hdr_async_with_config(stream, path, Some(config)).await?;
    let (ours, theirs) = tokio::io::duplex(PIPE);
    tokio::spawn(async move {
        let (mut tx, mut rx) = ws.split();
        let (mut rd, mut wr) = tokio::io::split(theirs);
        let up = async {
            // pings are answered by tungstenite; text has no meaning here
            while let Some(Ok(m)) = rx.next().await {
                match m {
                    Message::Binary(b) if wr.write_all(&b).await.is_ok() => {}
                    Message::Ping(_) | Message::Pong(_) => {}
                    _ => break,
                }
            }
            let _ = wr.shutdown().await;
        };
        let down = async {
            let mut buf = vec![0; PIPE];
            while let Ok(n @ 1..) = rd.read(&mut buf).await {
                if tx.send(Message::binary(buf[..n].to_vec())).await.is_err() {
                    return;
                }
            }
            // a close frame
            let _ = tx.close().await;
        };
        // whichever side ends first ends both
        tokio::select! {
            _ = up => {}
            _ = down => {}
        }
    });
    Ok(ours)
}
