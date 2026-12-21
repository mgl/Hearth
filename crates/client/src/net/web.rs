//! Browser transport: WebTransport over HTTP/3, or a WebSocket to the same
//! port over TCP when the network blocks UDP. The browser verifies the relay
//! either through the Web PKI or against pinned short-lived certificate
//! hashes (WebTransport only); the identity proof signs a fresh relay nonce
//! bound to that verification.

use super::link::{WebLink, WebRecv, WebSend};
use super::ws::WsLink;
use super::wt::WebTransport;
use super::{Connected, Net, NetConfig, NetEvent, read_msg, write_msg};
use crate::rt;
use anyhow::{Context, Result, anyhow, bail};
use hearth_proto::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// How long WebTransport has alone before the WebSocket joins the race.
const WS_DELAY: Duration = Duration::from_millis(1500);

pub struct Connector {
    net: Arc<Net>,
    /// WebTransport failed and the WebSocket worked last time: race both at once.
    udp_blocked: bool,
}

type Opened = (WebLink, WebSend, WebRecv);

impl Connector {
    pub fn new(net: Arc<Net>) -> Self {
        Self {
            net,
            udp_blocked: false,
        }
    }

    pub async fn connect(
        &mut self,
        cfg: &NetConfig,
        _events: &mpsc::UnboundedSender<NetEvent>,
    ) -> Result<Connected<WebLink>> {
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
        let (session, mut send, mut recv) = self.open(&url, &pins).await?;
        let binding = if pins.is_empty() {
            WebBinding::Host(host)
        } else {
            WebBinding::CertHashes(pins)
        };
        let mut buf = Vec::new();
        let hello = match &cfg.identity {
            Some(id) => {
                write_msg(&mut send, &ClientMsg::Challenge, &mut buf).await?;
                let nonce = match read_msg::<_, ServerMsg>(&mut recv, &mut buf).await? {
                    Some(ServerMsg::Challenge { nonce }) => nonce,
                    Some(ServerMsg::Error { code, .. }) => bail!("server refused: {code:?}"),
                    other => bail!("unexpected challenge {other:?}"),
                };
                ClientMsg::WebHello {
                    version: PROTOCOL_VERSION,
                    identity: id.public,
                    sig: id.sign(&web_auth_message(&nonce, &binding)),
                    binding,
                }
            }
            None => ClientMsg::Anonymous {
                version: PROTOCOL_VERSION,
            },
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

    /// WebTransport, and the WebSocket once WebTransport has had
    /// [`WS_DELAY`] or failed: the first session up wins. A WebSocket needs a
    /// certificate the browser trusts, so pinned relays only get
    /// WebTransport.
    async fn open(&mut self, url: &url::Url, pins: &[[u8; 32]]) -> Result<Opened> {
        let wt = async {
            let s = WebTransport::connect(url.as_str(), pins)
                .await
                .context("webtransport")?;
            let (send, recv) = s.open_bi().await.context("open stream")?;
            Ok::<_, anyhow::Error>((WebLink::Wt(s), WebSend::Wt(send), WebRecv::Wt(recv)))
        };
        if !pins.is_empty() {
            return wt.await;
        }
        let mut ws_url = url.clone();
        let _ = ws_url.set_scheme("wss");
        let ws = async {
            let (s, send, recv) = WsLink::connect(ws_url.as_str())
                .await
                .context("websocket")?;
            Ok::<_, anyhow::Error>((WebLink::Ws(s), WebSend::Ws(send), WebRecv::Ws(recv)))
        };
        tokio::pin!(wt, ws);
        let delay = if self.udp_blocked {
            Duration::ZERO
        } else {
            WS_DELAY
        };
        let wt_error = tokio::select! {
            r = &mut wt => match r {
                Ok(o) => return Ok(o),
                Err(e) => Some(e),
            },
            _ = rt::sleep(delay) => None,
        };
        let opened = match wt_error {
            Some(we) => ws.await.map_err(|se| anyhow!("{we:#}; {se:#}"))?,
            None => tokio::select! {
                r = &mut wt => match r {
                    Ok(o) => o,
                    Err(we) => ws.await.map_err(|se| anyhow!("{we:#}; {se:#}"))?,
                },
                r = &mut ws => match r {
                    Ok(o) => o,
                    Err(se) => wt.await.map_err(|we| anyhow!("{we:#}; {se:#}"))?,
                },
            },
        };
        let over_ws = matches!(opened.0, WebLink::Ws(_));
        if over_ws != self.udp_blocked {
            if over_ws {
                log::info!("net: no answer over WebTransport, connected over a WebSocket");
            }
            self.udp_blocked = over_ws;
        }
        Ok(opened)
    }
}
