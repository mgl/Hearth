//! Who a client is: the first frames of a connection.

use crate::Shared;
use crate::limits::STRANGER_FRAME;
use anyhow::{Result, anyhow, bail};
use hearth_crypto::CryptoError;
use hearth_crypto::identity::verify;
use hearth_proto::frame::{read_small_frame, write_frame};
use hearth_proto::*;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

/// How long a client turned away has to read why.
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) enum Who {
    Identity(IdentityKey),
    /// With what shows a private relay that it is a member's, if it has it.
    Anonymous(Option<Token>),
}

/// Authenticate the connection: TLS-exporter-bound signature for native clients,
/// nonce challenge bound to the relay's certificate or name for browsers.
/// An anonymous connection ([`ClientMsg::Anonymous`]) says nothing of who it is.
pub(super) async fn authenticate<W: AsyncWrite + Unpin, R: AsyncRead + Unpin>(
    shared: &Shared,
    binding: Option<[u8; 32]>,
    web: bool,
    send: &mut W,
    recv: &mut R,
    scratch: &mut Vec<u8>,
) -> Result<Who> {
    let mut first: Option<ClientMsg> = read_small_frame(recv, scratch, STRANGER_FRAME).await?;
    let mut nonce = None;
    if web && matches!(first, Some(ClientMsg::Challenge)) {
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let n = aws_lc_rs::rand::generate::<[u8; 32]>(&rng);
        let n = n.map_err(|_| anyhow!("rng"))?.expose();
        write_frame(send, &ServerMsg::Challenge { nonce: n }).await?;
        nonce = Some(n);
        first = read_small_frame(recv, scratch, STRANGER_FRAME).await?;
    }
    let (version, identity) = match (first, web, nonce) {
        (Some(ClientMsg::Anonymous { version, entry }), _, None) => {
            (version, Ok(Who::Anonymous(entry)))
        }
        (Some(ClientMsg::Hello { version, key, sig }), false, _) => {
            let binding = binding.ok_or_else(|| anyhow!("no channel binding"))?;
            let message = [AUTH_SIGN_CONTEXT, &binding].concat();
            (version, verify(&key, &message, &sig).map(Who::Identity))
        }
        (
            Some(ClientMsg::WebHello {
                version,
                key,
                binding,
                sig,
            }),
            true,
            Some(n),
        ) => {
            let message = web_auth_message(&n, &binding);
            let identity = match shared.certs.binding_ok(&binding) {
                true => verify(&key, &message, &sig).map(Who::Identity),
                false => Err(CryptoError::BadSignature),
            };
            (version, identity)
        }
        _ => bail!("expected hello"),
    };
    let code = if version != PROTOCOL_VERSION {
        ErrorCode::VersionMismatch
    } else if let Ok(who) = identity {
        return Ok(who);
    } else {
        ErrorCode::AuthFailed
    };
    write_frame(send, &ServerMsg::Error { req: 0, code }).await?;
    // closing now would drop it: the client does, once it has read it
    let _ = tokio::time::timeout(REFUSAL_TIMEOUT, recv.read_u8()).await;
    bail!("refused: {code:?}")
}
