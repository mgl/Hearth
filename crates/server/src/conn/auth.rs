//! Who a client is: the first frames of a connection.

use crate::Shared;
use anyhow::{Result, anyhow, bail};
use hearth_crypto::identity::verify;
use hearth_proto::frame::{read_frame, write_frame};
use hearth_proto::*;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

/// How long a client turned away has to read why.
const REFUSAL_TIMEOUT: Duration = Duration::from_secs(2);

fn verify_hello(binding: Option<[u8; 32]>, identity: &IdentityKey, sig: &[u8; 64]) -> bool {
    let Some(binding) = binding else {
        return false;
    };
    verify(identity, &[AUTH_SIGN_CONTEXT, &binding].concat(), sig).is_ok()
}

/// Authenticate the connection: TLS-exporter-bound signature for native clients,
/// nonce challenge bound to the relay's certificate or name for browsers.
/// `None`: an anonymous connection ([`ClientMsg::Anonymous`]).
pub(super) async fn authenticate<W: AsyncWrite + Unpin, R: AsyncRead + Unpin>(
    shared: &Shared,
    binding: Option<[u8; 32]>,
    web: bool,
    send: &mut W,
    recv: &mut R,
    scratch: &mut Vec<u8>,
) -> Result<Option<IdentityKey>> {
    let mut first: Option<ClientMsg> = read_frame(recv, scratch).await?;
    let mut nonce = None;
    if web && matches!(first, Some(ClientMsg::Challenge)) {
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let n = aws_lc_rs::rand::generate::<[u8; 32]>(&rng);
        let n = n.map_err(|_| anyhow!("rng"))?.expose();
        write_frame(send, &ServerMsg::Challenge { nonce: n }).await?;
        nonce = Some(n);
        first = read_frame(recv, scratch).await?;
    }
    let (version, identity, ok) = match (first, web, nonce) {
        (Some(ClientMsg::Anonymous { version }), _, None) => (version, None, true),
        (
            Some(ClientMsg::Hello {
                version,
                identity,
                sig,
            }),
            false,
            _,
        ) => (
            version,
            Some(identity),
            verify_hello(binding, &identity, &sig),
        ),
        (
            Some(ClientMsg::WebHello {
                version,
                identity,
                binding,
                sig,
            }),
            true,
            Some(n),
        ) => {
            let ok = shared.certs.binding_ok(&binding)
                && verify(&identity, &web_auth_message(&n, &binding), &sig).is_ok();
            (version, Some(identity), ok)
        }
        _ => bail!("expected hello"),
    };
    let code = if version != PROTOCOL_VERSION {
        ErrorCode::VersionMismatch
    } else if !ok {
        ErrorCode::AuthFailed
    } else {
        return Ok(identity);
    };
    write_frame(send, &ServerMsg::Error { req: 0, code }).await?;
    // closing now would drop it: the client does, once it has read it
    let _ = tokio::time::timeout(REFUSAL_TIMEOUT, recv.read_u8()).await;
    bail!("refused: {code:?}")
}
