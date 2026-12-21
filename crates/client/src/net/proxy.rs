//! HTTP proxies for the TCP fallback. Networks that only let traffic out
//! through a proxy get a `CONNECT` tunnel to the relay, and TLS runs inside
//! it as usual: the proxy sees the relay's name, never what crosses it.

use anyhow::{Context, Result, bail};
use hyper_util::client::proxy::matcher::Matcher;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    /// `host:port`.
    addr: String,
    /// The `Proxy-Authorization` value.
    auth: Option<String>,
}

impl Proxy {
    /// The proxy for `server` (`host:port`): the one `HTTPS_PROXY` or
    /// `ALL_PROXY` names, else the system's (Windows, macOS), unless
    /// `NO_PROXY` or the system's exceptions exempt the relay.
    pub fn for_relay(server: &str) -> Option<Self> {
        Self::matching(&Matcher::from_system(), server)
    }

    fn matching(m: &Matcher, server: &str) -> Option<Self> {
        let p = m.intercept(&format!("https://{server}").parse().ok()?)?;
        let uri = p.uri();
        let (Some("http"), Some(host)) = (uri.scheme_str(), uri.host()) else {
            tracing::warn!("net: ignoring the proxy {uri}: only http:// proxies tunnel");
            return None;
        };
        Some(Self {
            addr: format!("{host}:{}", uri.port_u16().unwrap_or(80)),
            auth: p.basic_auth().and_then(|a| a.to_str().ok()).map(Into::into),
        })
    }

    /// A TCP stream to `target` (`host:port`) through the proxy.
    pub async fn tunnel(&self, target: &str) -> Result<TcpStream> {
        let mut s = TcpStream::connect(&self.addr)
            .await
            .with_context(|| format!("proxy {}", self.addr))?;
        let auth = self
            .auth
            .as_ref()
            .map(|a| format!("Proxy-Authorization: {a}\r\n"))
            .unwrap_or_default();
        let req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{auth}\r\n");
        s.write_all(req.as_bytes()).await?;
        // One byte at a time: what follows the head is the tunnel's.
        let mut head = Vec::with_capacity(128);
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() == 8192 {
                bail!("proxy: response head too long");
            }
            head.push(s.read_u8().await.context("proxy closed the connection")?);
        }
        let line = String::from_utf8_lossy(&head);
        let line = line.lines().next().unwrap_or_default();
        let status = line.split(' ').nth(1).unwrap_or_default();
        if !(line.starts_with("HTTP/1.") && status.len() == 3 && status.starts_with('2')) {
            bail!("proxy refused the tunnel: {line}");
        }
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy(https: &str, no: &str, server: &str) -> Option<Proxy> {
        Proxy::matching(&Matcher::builder().https(https).no(no).build(), server)
    }

    fn at(addr: &str, auth: Option<&str>) -> Option<Proxy> {
        Some(Proxy {
            addr: addr.into(),
            auth: auth.map(Into::into),
        })
    }

    #[test]
    fn takes_http_proxies_for_the_relay() {
        let relay = "relay.example:443";
        assert_eq!(proxy("", "", relay), None);
        assert_eq!(
            proxy("http://proxy.corp:3128", "", relay),
            at("proxy.corp:3128", None)
        );
        assert_eq!(
            proxy("proxy.corp:3128", "", relay),
            at("proxy.corp:3128", None)
        );
        assert_eq!(
            proxy("http://proxy.corp", "", relay),
            at("proxy.corp:80", None)
        );
        assert_eq!(
            proxy("http://[::1]:8080", "", relay),
            at("[::1]:8080", None)
        );
        assert_eq!(
            proxy("http://Aladdin:open%20sesame@proxy:8080", "", relay),
            at("proxy:8080", Some("Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="))
        );
        for other in ["socks5://proxy:1080", "https://proxy:443"] {
            assert_eq!(proxy(other, "", relay), None, "{other}");
        }
        assert_eq!(proxy("http://proxy:3128", "example", relay), None);
        assert_eq!(proxy("http://proxy:3128", "*", relay), None);
        assert_eq!(
            proxy("http://proxy:3128", "ample", relay),
            at("proxy:3128", None)
        );
    }

    /// A proxy that answers `reply` to whatever it is sent first.
    async fn answering(reply: &'static str) -> (Proxy, tokio::task::JoinHandle<String>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let task = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0; 1024];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(buf[..n].to_vec()).unwrap()
        });
        let auth = Some("Basic dTpw".into());
        (Proxy { addr, auth }, task)
    }

    #[tokio::test]
    async fn tunnels_on_a_2xx_and_keeps_what_follows() {
        let (p, task) =
            answering("HTTP/1.1 200 Connection established\r\nVia: x\r\n\r\nhello").await;
        let mut s = p.tunnel("relay.example:443").await.unwrap();
        let sent = task.await.unwrap();
        assert_eq!(
            sent,
            "CONNECT relay.example:443 HTTP/1.1\r\nHost: relay.example:443\r\nProxy-Authorization: Basic dTpw\r\n\r\n"
        );
        let mut rest = String::new();
        s.read_to_string(&mut rest).await.unwrap();
        assert_eq!(rest, "hello");
    }

    #[tokio::test]
    async fn refusals_are_errors() {
        for reply in [
            "HTTP/1.1 407 Proxy Authentication Required\r\n\r\n",
            "HTTP/1.1 302 Found\r\n\r\n",
            "HTTP/1.1 2000 Odd\r\n\r\n",
            "SSH-2.0-200\r\n\r\n",
            "HTTP/1.1 200 OK\r\n",
        ] {
            let (p, _task) = answering(reply).await;
            assert!(p.tunnel("relay:443").await.is_err(), "{reply:?}");
        }
        let (p, _task) = answering("HTTP/1.0 204 No Content\r\n\r\n").await;
        assert!(p.tunnel("relay:443").await.is_ok());
    }
}
