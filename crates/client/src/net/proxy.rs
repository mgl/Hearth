//! HTTP proxies for the TCP fallback. Networks that only let traffic out
//! through a proxy get a `CONNECT` tunnel to the relay, and TLS runs inside
//! it as usual: the proxy sees the relay's name, never what crosses it.

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    /// `host:port`.
    addr: String,
    /// `user:password`, base64, for `Proxy-Authorization: Basic`.
    auth: Option<String>,
}

impl Proxy {
    /// The proxy `HTTPS_PROXY` or `ALL_PROXY` (either case) names for
    /// `server` (`host:port`), unless `NO_PROXY` exempts it.
    pub fn from_env(server: &str) -> Option<Self> {
        Self::lookup(server, |k| std::env::var(k).ok().filter(|v| !v.is_empty()))
    }

    fn lookup(server: &str, var: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let get = |k: &str| var(k).or_else(|| var(&k.to_lowercase()));
        let url = get("HTTPS_PROXY").or_else(|| get("ALL_PROXY"))?;
        let host = server.rsplit_once(':').map_or(server, |(h, _)| h);
        let host = host.trim_matches(['[', ']']).to_lowercase();
        let exempt = get("NO_PROXY").is_some_and(|list| {
            list.split(',').map(str::trim).any(|e| {
                let e = e.trim_start_matches('.').to_lowercase();
                e == "*" || host == e || host.ends_with(&format!(".{e}"))
            })
        });
        if exempt {
            return None;
        }
        let p = Self::parse(&url);
        if p.is_none() {
            tracing::warn!("net: ignoring the proxy {url:?}: only http:// proxies tunnel");
        }
        p
    }

    /// `[http://][user:password@]host[:port][/]`.
    fn parse(url: &str) -> Option<Self> {
        let rest = match url.split_once("://") {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
            Some(_) => return None,
            None => url,
        };
        let rest = rest.trim_end_matches('/');
        let (auth, host) = match rest.rsplit_once('@') {
            Some((a, h)) => (Some(base64(a.as_bytes())), h),
            None => (None, rest),
        };
        if host.is_empty() || host.contains('/') {
            return None;
        }
        let addr = if host
            .rsplit_once(':')
            .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
        {
            host.to_string()
        } else {
            format!("{host}:80")
        };
        Some(Self { addr, auth })
    }

    /// A TCP stream to `target` (`host:port`) through the proxy.
    pub async fn tunnel(&self, target: &str) -> Result<TcpStream> {
        let mut s = TcpStream::connect(&self.addr)
            .await
            .with_context(|| format!("proxy {}", self.addr))?;
        let auth = self
            .auth
            .as_ref()
            .map(|a| format!("Proxy-Authorization: Basic {a}\r\n"))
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

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() {
                A[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(server: &str, vars: &[(&str, &str)]) -> Option<Proxy> {
        let vars: HashMap<_, _> = vars.iter().copied().collect();
        Proxy::lookup(server, |k| vars.get(k).map(|v| v.to_string()))
    }

    fn proxy(addr: &str, auth: Option<&str>) -> Option<Proxy> {
        Some(Proxy {
            addr: addr.into(),
            auth: auth.map(Into::into),
        })
    }

    #[test]
    fn reads_the_usual_variables() {
        let p = proxy("proxy.corp:3128", None);
        assert_eq!(lookup("relay.example:443", &[]), None);
        assert_eq!(
            lookup(
                "relay.example:443",
                &[("HTTPS_PROXY", "http://proxy.corp:3128")]
            ),
            p
        );
        assert_eq!(
            lookup("relay.example:443", &[("https_proxy", "proxy.corp:3128/")]),
            p
        );
        assert_eq!(
            lookup(
                "relay.example:443",
                &[("ALL_PROXY", "http://proxy.corp:3128")]
            ),
            p
        );
        assert_eq!(
            lookup(
                "relay.example:443",
                &[("all_proxy", "http://proxy.corp:3128")]
            ),
            p
        );
        assert_eq!(
            lookup(
                "relay.example:443",
                &[
                    ("HTTPS_PROXY", "http://proxy.corp:3128"),
                    ("ALL_PROXY", "http://other:1")
                ]
            ),
            p
        );
        assert_eq!(
            lookup("relay.example:443", &[("HTTPS_PROXY", "http://proxy.corp")]),
            proxy("proxy.corp:80", None)
        );
        assert_eq!(
            lookup("relay.example:443", &[("HTTPS_PROXY", "http://[::1]")]),
            proxy("[::1]:80", None)
        );
        assert_eq!(
            lookup("relay.example:443", &[("HTTPS_PROXY", "http://[::1]:8080")]),
            proxy("[::1]:8080", None)
        );
    }

    #[test]
    fn only_http_proxies_tunnel() {
        for url in [
            "socks5://proxy:1080",
            "https://proxy:443",
            "http://",
            "http://host/path",
        ] {
            assert_eq!(lookup("relay:443", &[("HTTPS_PROXY", url)]), None, "{url}");
        }
    }

    #[test]
    fn credentials_go_in_basic_auth() {
        assert_eq!(
            lookup(
                "relay:443",
                &[("HTTPS_PROXY", "http://Aladdin:open sesame@proxy:8080")]
            ),
            proxy("proxy:8080", Some("QWxhZGRpbjpvcGVuIHNlc2FtZQ=="))
        );
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn no_proxy_exempts_hosts_and_their_subdomains() {
        let with = |no: &str, server: &str| {
            lookup(
                server,
                &[("HTTPS_PROXY", "http://proxy:3128"), ("NO_PROXY", no)],
            )
            .is_none()
        };
        assert!(with("relay.example", "relay.example:443"));
        assert!(with("example", "relay.example:443"));
        assert!(with(" .Example ", "RELAY.example:443"));
        assert!(with("other, relay.example", "relay.example:443"));
        assert!(with("*", "relay.example:443"));
        assert!(with("::1", "[::1]:443"));
        assert!(!with("xample", "relay.example:443"));
        assert!(!with("relay.example.org", "relay.example:443"));
        assert!(!with("", "relay.example:443"));
        assert!(
            lookup(
                "relay:443",
                &[("HTTPS_PROXY", "http://proxy:3128"), ("no_proxy", "relay")]
            )
            .is_none()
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
        (
            Proxy {
                addr,
                auth: Some("dTpw".into()),
            },
            task,
        )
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
