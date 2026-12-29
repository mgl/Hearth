//! HTTP proxies for the TCP fallback. Networks that only let traffic out
//! through a proxy get a `CONNECT` tunnel to the relay, and TLS runs inside
//! it as usual: the proxy sees the relay's name, never what crosses it.

mod ntlm;
#[cfg(windows)]
mod sspi;
mod system;

use crate::api::{ProxyMode, ProxySettings};
use anyhow::{Context, Result, bail};
use base64::prelude::{BASE64_STANDARD as BASE64, Engine};
use hyper_util::client::proxy::matcher::Matcher;
use ntlm::Credentials;
use parking_lot::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

/// How long the system has to tell its proxies: a script may have to be
/// fetched first.
const FIND_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a proxy has to take a connection, before the next one is tried.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
/// The proxies tried for one connection.
const MAX_ROUTES: usize = 4;
/// The largest answer head, and the largest page sent with a refusal, that
/// are read.
const MAX_HEAD: usize = 8192;
const MAX_BODY: u64 = 262_144;
/// The messages sent to sign in: two for NTLM, sometimes three for Kerberos.
const MAX_ROUNDS: usize = 4;
/// How long credentials a proxy refused are not sent to it again. We retry
/// for as long as the network is down, and a few wrong passwords in a row
/// lock an account in most companies.
const REFUSED_FOR: Duration = Duration::from_secs(900);

/// The proxies that refused our credentials, and when.
static REFUSED: Mutex<Vec<(Proxy, Instant)>> = Mutex::new(Vec::new());

/// A way to the relay.
#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Direct,
    Proxy(Proxy),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    /// `host:port`.
    addr: String,
    login: Login,
}

/// How to sign in to a proxy that asks for it.
#[derive(Clone, Debug, PartialEq)]
enum Login {
    None,
    Password(Credentials),
    /// As the user of the computer (Windows).
    Session,
}

impl Login {
    /// For a proxy we were given no credentials for.
    fn unasked() -> Self {
        if cfg!(windows) {
            Self::Session
        } else {
            Self::None
        }
    }
}

impl Route {
    /// The ways to `server` (`host:port`) to try in turn: those the user chose,
    /// or those of the system. For these, `HTTPS_PROXY` or `ALL_PROXY` decide if set. Else the system's script does, then the
    /// system's proxy (Windows, macOS). `NO_PROXY` and the system's
    /// exceptions exempt the relay.
    pub async fn find(proxy: &ProxySettings, server: &str) -> Vec<Self> {
        match proxy.mode {
            ProxyMode::System => Self::of_system(server).await,
            ProxyMode::Off => vec![Self::Direct],
            // never direct
            ProxyMode::Manual => Proxy::chosen(proxy).map(Self::Proxy).into_iter().collect(),
        }
    }

    async fn of_system(server: &str) -> Vec<Self> {
        let found = if settled(|n| std::env::var(n).ok(), server) {
            system::Found::default()
        } else {
            let find = system::find(format!("https://{server}/"));
            timeout(FIND_TIMEOUT, find).await.unwrap_or_default()
        };
        Self::choose(&found, &Matcher::from_system(), server)
    }

    fn choose(found: &system::Found, m: &Matcher, server: &str) -> Vec<Self> {
        let routes = found.proxies.iter().filter_map(|p| Self::parse(p));
        let mut routes: Vec<_> = routes.take(MAX_ROUTES).collect();
        if found.discovered {
            // anyone on the network can announce a script: a proxy it names
            // carries our traffic, but gets no proof of who the user is
            for r in &mut routes {
                if let Self::Proxy(p) = r {
                    p.login = Login::None;
                }
            }
        }
        if routes.is_empty() {
            routes.push(Proxy::matching(m, server).map_or(Self::Direct, Self::Proxy));
        }
        routes
    }

    /// `http://host:port`, `host:port` or `direct://`.
    pub(crate) fn parse(s: &str) -> Option<Self> {
        if s == "direct://" {
            return Some(Self::Direct);
        }
        Proxy::at(&s.parse().ok()?).map(Self::Proxy)
    }
}

/// Whether the environment (`var`) alone decides for `server`.
fn settled(var: impl Fn(&str) -> Option<String>, server: &str) -> bool {
    let first = |names: [&str; 2]| names.into_iter().find_map(&var);
    [["HTTPS_PROXY", "https_proxy"], ["ALL_PROXY", "all_proxy"]]
        .into_iter()
        .any(|names| first(names).is_some_and(|v| !v.is_empty()))
        || first(["NO_PROXY", "no_proxy"]).is_some_and(|no| exempts(&no, server))
}

/// Whether the `NO_PROXY` value `no` exempts `server`.
fn exempts(no: &str, server: &str) -> bool {
    let any = Matcher::builder().all("http://proxy").no(no).build();
    Proxy::matching(&any, server).is_none()
}

impl Proxy {
    /// The one of the settings.
    fn chosen(p: &ProxySettings) -> Option<Self> {
        let login = match &p.user[..] {
            "" => Login::unasked(),
            user => Login::Password(Credentials {
                user: user.into(),
                password: p.password.clone(),
            }),
        };
        let addr = p.server()?.into();
        Some(Self { addr, login })
    }

    fn matching(m: &Matcher, server: &str) -> Option<Self> {
        let found = m.intercept(&format!("https://{server}").parse().ok()?)?;
        let mut p = Self::at(found.uri())?;
        if let Some(basic) = found.basic_auth() {
            let pair = basic.to_str().ok()?.strip_prefix("Basic ")?;
            let pair = String::from_utf8(BASE64.decode(pair).ok()?).ok()?;
            let (user, password) = pair.split_once(':')?;
            p.login = Login::Password(Credentials {
                user: user.into(),
                password: password.into(),
            });
        }
        Some(p)
    }

    fn at(uri: &http::Uri) -> Option<Self> {
        let (None | Some("http"), Some(host)) = (uri.scheme_str(), uri.host()) else {
            // not all of it: it may hold a password
            let scheme = uri.scheme_str().unwrap_or("nothing");
            tracing::warn!("net: ignoring a proxy in {scheme}: only http:// proxies tunnel");
            return None;
        };
        Some(Self {
            addr: format!("{host}:{}", uri.port_u16().unwrap_or(80)),
            login: Login::unasked(),
        })
    }

    /// A TCP stream to `target` (`host:port`) through the proxy.
    pub async fn tunnel(&self, target: &str) -> Result<TcpStream> {
        let mut s = self.connect().await?;
        // Without credentials first: the proxy tells how it takes them, and
        // a password never goes in clear to one that takes NTLM.
        let answer = ask(&mut s, target, None).await?;
        if answer.accepted() {
            return Ok(s);
        }
        if answer.status != 407 {
            bail!("proxy refused the tunnel: {}", answer.line);
        }
        REFUSED.lock().retain(|(_, at)| at.elapsed() < REFUSED_FOR);
        if REFUSED.lock().iter().any(|(p, _)| p == self) {
            bail!(
                "proxy {} refused this user name and password a moment ago",
                self.addr
            );
        }
        let mut method = self.method(&answer)?;
        // many proxies close the connection of a first refusal
        s = self.connect().await?;
        let mut challenge = None;
        for _ in 0..MAX_ROUNDS {
            let message;
            (method, message) = method.next(challenge).await?;
            let auth = format!("{} {}", method.scheme, BASE64.encode(message));
            let answer = ask(&mut s, target, Some(&auth)).await?;
            if answer.accepted() {
                return Ok(s);
            }
            if answer.status != 407 {
                bail!("proxy refused the tunnel: {}", answer.line);
            }
            challenge = answer.challenge(method.scheme);
            if challenge.is_none() {
                break;
            }
            // the rest of the exchange belongs to this connection
            answer.skip_body(&mut s).await?;
        }
        REFUSED.lock().push((self.clone(), Instant::now()));
        bail!("proxy {} refused this user name and password", self.addr)
    }

    async fn connect(&self) -> Result<TcpStream> {
        timeout(CONNECT_TIMEOUT, TcpStream::connect(&self.addr))
            .await
            .map_err(Into::into)
            .and_then(|r| r.map_err(anyhow::Error::from))
            .with_context(|| format!("proxy {}", self.addr))
    }

    /// The best way to sign in that both the proxy and we know.
    fn method(&self, answer: &Answer) -> Result<Method> {
        let offered = |s: &&str| answer.offers(s);
        let (scheme, signer) = match &self.login {
            Login::Password(who) => {
                // Negotiate last: with a password, only its NTLM half works
                let scheme = ["NTLM", "Basic", "Negotiate"].into_iter().find(offered);
                let who = who.clone();
                match scheme {
                    Some("Basic") => (scheme, Signer::Basic(who)),
                    _ => (scheme, Signer::Ntlm(who)),
                }
            }
            #[cfg(windows)]
            Login::Session => match ["Negotiate", "NTLM"].into_iter().find(offered) {
                Some(s) => {
                    let host = self.addr.rsplit_once(':').map_or("", |(h, _)| h);
                    (Some(s), Signer::Session(sspi::Session::new(s, host)?))
                }
                None => bail!("proxy {} asks for a password", self.addr),
            },
            _ => bail!("proxy {} asks for a password", self.addr),
        };
        let scheme = scheme.context("proxy: no sign-in method we know")?;
        Ok(Method { scheme, signer })
    }
}

/// A sign-in under way.
struct Method {
    scheme: &'static str,
    signer: Signer,
}

enum Signer {
    Basic(Credentials),
    Ntlm(Credentials),
    #[cfg(windows)]
    Session(sspi::Session),
}

impl Method {
    /// The next message to the proxy, after its `challenge` if it sent one.
    #[cfg_attr(not(windows), expect(unused_mut, clippy::unused_async))]
    async fn next(mut self, challenge: Option<Vec<u8>>) -> Result<(Self, Vec<u8>)> {
        let message = match (&self.signer, challenge) {
            (Signer::Basic(who), _) => format!("{}:{}", who.user, who.password).into(),
            (Signer::Ntlm(_), None) => ntlm::negotiate(),
            (Signer::Ntlm(who), Some(c)) => ntlm::authenticate(who, &c)?,
            #[cfg(windows)]
            (Signer::Session(_), c) => {
                let ask = move || {
                    let Signer::Session(s) = &mut self.signer else {
                        unreachable!("matched above")
                    };
                    let message = s.next(c.as_deref())?;
                    Ok((self, message))
                };
                return tokio::task::spawn_blocking(ask).await?;
            }
        };
        Ok((self, message))
    }
}

/// Asks for a tunnel to `target`.
async fn ask(s: &mut TcpStream, target: &str, auth: Option<&str>) -> Result<Answer> {
    let auth = auth
        .map(|a| format!("Proxy-Authorization: {a}\r\n"))
        .unwrap_or_default();
    let req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{auth}\r\n");
    s.write_all(req.as_bytes()).await?;
    // One byte at a time: what follows the head is the tunnel's.
    let mut head = Vec::with_capacity(128);
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() == MAX_HEAD {
            bail!("proxy: response head too long");
        }
        head.push(s.read_u8().await.context("proxy closed the connection")?);
    }
    Answer::parse(&head)
}

/// The head of a proxy's answer.
#[derive(Debug)]
struct Answer {
    status: u16,
    line: String,
    /// The `Proxy-Authenticate` values, one per method.
    methods: Vec<String>,
    /// `None` when only the end of the connection tells.
    body: Option<u64>,
}

impl Answer {
    fn parse(head: &[u8]) -> Result<Self> {
        let head = String::from_utf8_lossy(head);
        let mut lines = head.lines();
        let line = lines.next().unwrap_or_default().to_string();
        let status = line.split(' ').nth(1).unwrap_or_default();
        let status = match status.parse() {
            Ok(n @ 100..=999) if line.starts_with("HTTP/1.") => n,
            _ => bail!("proxy: not an answer: {line}"),
        };
        let mut answer = Self {
            status,
            line,
            methods: Vec::new(),
            body: None,
        };
        for (name, value) in lines.filter_map(|l| l.split_once(':')) {
            let value = value.trim();
            if name.eq_ignore_ascii_case("Proxy-Authenticate") {
                let methods = value.split(',').map(|m| m.trim().into());
                answer.methods.extend(methods);
            } else if name.eq_ignore_ascii_case("Content-Length") {
                answer.body = value.parse().ok();
            }
        }
        Ok(answer)
    }

    fn accepted(&self) -> bool {
        self.status / 100 == 2
    }

    /// What follows the name of the method `scheme`, if offered.
    fn method(&self, scheme: &str) -> Option<&str> {
        self.methods.iter().find_map(|m| {
            let (name, rest) = m.split_once(' ').unwrap_or((m, ""));
            name.eq_ignore_ascii_case(scheme).then_some(rest.trim())
        })
    }

    fn offers(&self, scheme: &str) -> bool {
        self.method(scheme).is_some()
    }

    /// The message of the proxy in a sign-in under way.
    fn challenge(&self, scheme: &str) -> Option<Vec<u8>> {
        let c = BASE64.decode(self.method(scheme)?).ok()?;
        (!c.is_empty()).then_some(c)
    }

    /// Reads the page sent with a refusal, to go on with the connection.
    async fn skip_body(&self, s: &mut TcpStream) -> Result<()> {
        let len = self.body.filter(|&l| l <= MAX_BODY);
        let len = len.context("proxy: refusal of unknown or excessive length")?;
        tokio::io::copy(&mut s.take(len), &mut tokio::io::sink()).await?;
        Ok(())
    }
}

/// What a proxy says, up to our answer to its challenge.
#[cfg(fuzzing)]
pub fn fuzz_answer(head: &[u8]) {
    if let Ok(a) = Answer::parse(head)
        && let Some(c) = a.challenge("NTLM")
    {
        let who = Credentials {
            user: "CORP\\user".into(),
            password: "password".into(),
        };
        let _ = ntlm::authenticate(&who, &c);
    }
}

#[cfg(test)]
mod tests;
