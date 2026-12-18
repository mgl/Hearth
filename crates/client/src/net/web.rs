//! Browser transport: WebTransport over HTTP/3. The browser verifies the relay
//! either through the Web PKI or against pinned short-lived certificate hashes;
//! the identity proof signs a fresh relay nonce bound to that verification.

use super::{Connected, Net, NetConfig, NetEvent, read_msg, write_msg};
use anyhow::{Result, anyhow, bail};
use hearth_proto::*;
use std::sync::Arc;
use tokio::sync::mpsc;
use web_transport_wasm::{ClientBuilder, Session};

pub struct Connector {
    net: Arc<Net>,
}

impl Connector {
    pub fn new(net: Arc<Net>) -> Self {
        Self { net }
    }

    pub async fn connect(
        &mut self,
        cfg: &NetConfig,
        _events: &mpsc::UnboundedSender<NetEvent>,
    ) -> Result<Connected<Session>> {
        let pins = {
            let pushed = self.net.web_pins.lock().clone();
            if pushed.is_empty() {
                cfg.pins.clone()
            } else {
                pushed
            }
        };
        let url = url::Url::parse(&format!("https://{}{}", cfg.server, WEB_PATH))?;
        let host = url
            .host_str()
            .ok_or_else(|| anyhow!("no host in {url}"))?
            .to_ascii_lowercase();
        let builder = ClientBuilder::new().with_unreliable(true);
        let (client, binding) = if pins.is_empty() {
            (builder.with_system_roots(), WebBinding::Host(host))
        } else {
            (
                builder.with_server_certificate_hashes(pins.iter().map(|p| p.to_vec()).collect()),
                WebBinding::CertHashes(pins),
            )
        };
        let session = client
            .connect(url)
            .await
            .map_err(|e| anyhow!("webtransport: {e}"))?;
        let (mut send, mut recv) = session
            .open_bi()
            .await
            .map_err(|e| anyhow!("open stream: {e}"))?;
        let mut buf = Vec::new();
        write_msg(&mut send, &ClientMsg::Challenge, &mut buf).await?;
        let nonce = match read_msg::<_, ServerMsg>(&mut recv, &mut buf).await? {
            Some(ServerMsg::Challenge { nonce }) => nonce,
            Some(ServerMsg::Error { code, .. }) => bail!("server refused: {code:?}"),
            other => bail!("unexpected challenge {other:?}"),
        };
        let sig = cfg.identity.sign(&web_auth_message(&nonce, &binding));
        let hello = ClientMsg::WebHello {
            version: PROTOCOL_VERSION,
            identity: cfg.identity.public,
            binding,
            sig,
        };
        write_msg(&mut send, &hello, &mut buf).await?;
        match read_msg::<_, ServerMsg>(&mut recv, &mut buf).await? {
            Some(ServerMsg::Welcome {
                one_time_remaining,
                has_bundle,
            }) => Ok(Connected {
                session,
                send,
                recv,
                one_time_remaining,
                has_bundle,
            }),
            Some(ServerMsg::Error { code, .. }) => bail!("server refused: {code:?}"),
            other => bail!("unexpected greeting {other:?}"),
        }
    }
}
