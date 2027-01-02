//! Downloads, through the proxies the relay is reached by.

use crate::api::{ProxyMode, ProxySettings};
use crate::net::proxy::Route;
use crate::preview::is_public;
use anyhow::{Context, Result, ensure};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use ureq::config::{Config, ConfigBuilder};
use ureq::http::{Response, Uri, header};
use ureq::typestate::AgentScope;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, RustlsConnector, TcpConnector,
    Transport,
};

/// At most `max` bytes at `url`: more is an error, not a cut.
pub fn get(url: &str, max: u64, proxy: &ProxySettings) -> Result<Vec<u8>> {
    let mut response = agent(proxy).get(url).call()?;
    Ok(response.body_mut().with_config().limit(max).read_to_vec()?)
}

/// The start of a page of the internet, at most `max` bytes, if it is of this
/// `kind`, and where it was in the end. Never one of this network.
pub fn page(url: &str, max: u64, kind: &str, proxy: &ProxySettings) -> Result<(Vec<u8>, String)> {
    let limits = ureq::Agent::config_builder()
        .https_only(!cfg!(test))
        .user_agent("Mozilla/5.0 (compatible; Clos link preview)")
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(20)));
    let mut names = Names::new(proxy);
    // the server of a test is on this machine
    names.public = !cfg!(test);
    let response = with(limits, names, proxy).get(url).call()?;
    let mime = response.headers().get(header::CONTENT_TYPE);
    let mime = mime.and_then(|m| m.to_str().ok()).unwrap_or_default();
    ensure!(mime.starts_with(kind), "it is {mime:?}");
    let at = ureq::ResponseExt::get_uri(&response).to_string();
    let mut start = Vec::new();
    let body = response.into_body().into_with_config().limit(u64::MAX);
    body.reader().take(max).read_to_end(&mut start)?;
    Ok((start, at))
}

/// Write what is at `url` to `path`, after what a download that stopped left
/// there.
pub fn download(url: &str, path: &Path, max: u64, proxy: &ProxySettings) -> Result<()> {
    // (not in append mode: Windows then refuses to cut the file)
    let mut options = OpenOptions::new();
    let mut file = options
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    let mut have = file.metadata()?.len();
    let mut request = agent(proxy).get(url);
    if have > 0 {
        request = request.header(header::RANGE, format!("bytes={have}-"));
    }
    let response = match request.call() {
        // there is nothing after it: it is not the start of this file
        Err(ureq::Error::StatusCode(416)) => {
            file.set_len(0)?;
            agent(proxy).get(url).call()?
        }
        other => other?,
    };
    if resumes_at(&response) != Some(have) {
        file.set_len(0)?;
        have = 0;
    }
    file.seek(SeekFrom::Start(have))?;
    let body = response.into_body().into_with_config().limit(u64::MAX);
    let room = max.saturating_sub(have);
    let mut body = body.reader().take(room.saturating_add(1));
    let mut chunk = vec![0; 65_536];
    let mut taken = 0;
    loop {
        let n = body.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        taken += n as u64;
        ensure!(taken <= room, "the update is too large");
        file.write_all(&chunk[..n])?;
    }
    Ok(file.sync_all()?)
}

/// Where a partial answer starts.
fn resumes_at<T>(response: &Response<T>) -> Option<u64> {
    let range = response.headers().get(header::CONTENT_RANGE)?;
    let range = range.to_str().ok()?.strip_prefix("bytes ")?;
    range.split_once('-')?.0.parse().ok()
}

/// For a storage service that the user chose (`crate::bucket`): its refusals
/// are read, not errors, and it says itself what may go unencrypted.
pub(crate) fn storage(proxy: &ProxySettings) -> ureq::Agent {
    let limits = ureq::Agent::config_builder()
        .user_agent("clos")
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_mins(30)));
    with(limits, Names::new(proxy), proxy)
}

fn agent(proxy: &ProxySettings) -> ureq::Agent {
    let limits = ureq::Agent::config_builder()
        .https_only(super::RELEASES.starts_with("https:") && !cfg!(test))
        .user_agent("clos")
        .timeout_connect(Some(Duration::from_secs(20)))
        // what came before it is kept
        .timeout_global(Some(Duration::from_mins(30)));
    with(limits, Names::new(proxy), proxy)
}

fn with(limits: ConfigBuilder<AgentScope>, names: Names, proxy: &ProxySettings) -> ureq::Agent {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(provider)
        .build();
    // `Proxied` does it
    let config = limits.tls_config(tls).proxy(None).build();
    let connector =
        ().chain(Proxied(proxy.clone()))
            .chain(TcpConnector::default())
            .chain(RustlsConnector::default());
    ureq::Agent::with_parts(config, connector, names)
}

/// Goes through the proxies of these settings. Without any, `TcpConnector`
/// connects.
#[derive(Debug)]
struct Proxied(ProxySettings);

impl Connector<()> for Proxied {
    type Out = Tunnel;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _: Option<()>,
    ) -> Result<Option<Tunnel>, ureq::Error> {
        let Some(server) = server(details.uri) else {
            if self.0.mode == ProxyMode::Manual {
                return Err(ureq::Error::RequireHttpsOnly(details.uri.to_string()));
            }
            return Ok(None);
        };
        let stream =
            tunnel(&self.0, &server).map_err(|e| std::io::Error::other(format!("{e:#}")))?;
        let Some(stream) = stream else {
            return Ok(None);
        };
        let config = details.config;
        let buffers = LazyBuffers::new(config.input_buffer_size(), config.output_buffer_size());
        Ok(Some(Tunnel { stream, buffers }))
    }
}

#[derive(Debug)]
struct Tunnel {
    stream: TcpStream,
    buffers: LazyBuffers,
}

impl Transport for Tunnel {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.set_write_timeout(limit(timeout))?;
        let sent = self.stream.write_all(&self.buffers.output()[..amount]);
        sent.map_err(|e| late(e, timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.set_read_timeout(limit(timeout))?;
        let read = self.stream.read(self.buffers.input_append_buf());
        let n = read.map_err(|e| late(e, timeout))?;
        self.buffers.input_appended(n);
        Ok(n > 0)
    }

    /// Each connection serves once.
    fn is_open(&mut self) -> bool {
        false
    }
}

fn limit(timeout: NextTimeout) -> Option<Duration> {
    // zero would be no limit at all
    timeout
        .not_zero()
        .map(|t| (*t).max(Duration::from_millis(1)))
}

fn late(e: std::io::Error, timeout: NextTimeout) -> ureq::Error {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => ureq::Error::Timeout(timeout.reason),
        _ => e.into(),
    }
}

/// `host:port`. Only what is encrypted goes through a proxy.
fn server(uri: &Uri) -> Option<String> {
    (uri.scheme_str() == Some("https")).then_some(())?;
    Some(format!("{}:{}", uri.host()?, uri.port_u16().unwrap_or(443)))
}

/// A connection to `server` through the proxies of the settings, or none when
/// it is reached directly.
fn tunnel(proxy: &ProxySettings, server: &str) -> Result<Option<TcpStream>> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async { through(Route::find(proxy, server).await, server).await })
}

/// The first of `routes` that leads to `server`.
async fn through(routes: Vec<Route>, server: &str) -> Result<Option<TcpStream>> {
    let mut last = None;
    for route in routes {
        let Route::Proxy(proxy) = route else {
            return Ok(None);
        };
        let limit = Duration::from_secs(20);
        match tokio::time::timeout(limit, proxy.tunnel(server)).await {
            Ok(Ok(stream)) => {
                let stream = stream.into_std()?;
                stream.set_nonblocking(false)?;
                return Ok(Some(stream));
            }
            Ok(Err(e)) => last = Some(e),
            Err(e) => last = Some(e.into()),
        }
    }
    Err(last.context("no way out")?)
}

/// Behind a proxy, the names of the internet may be unknown: the proxy finds
/// them. The address given instead is one that nothing answers at.
#[derive(Debug, Default)]
struct Names {
    system: DefaultResolver,
    /// The proxy is the user's choice: the names go to it alone.
    unasked: bool,
    /// Only addresses of the internet.
    public: bool,
}

impl Names {
    fn new(proxy: &ProxySettings) -> Self {
        Self {
            unasked: proxy.mode == ProxyMode::Manual,
            ..Self::default()
        }
    }
}

impl Resolver for Names {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if !self.unasked
            && let Ok(mut found) = self.system.resolve(uri, config, timeout)
        {
            if self.public {
                let all = std::mem::replace(&mut found, self.empty());
                all.iter()
                    .filter(|a| is_public(a.ip()))
                    .for_each(|a| found.push(*a));
                if found.is_empty() {
                    return Err(ureq::Error::HostNotFound);
                }
            }
            return Ok(found);
        }
        let mut none = self.empty();
        none.push(SocketAddr::from((Ipv4Addr::LOCALHOST, 9)));
        Ok(none)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// What a proxy gives: a connection to the server.
    #[derive(Debug)]
    struct Given(SocketAddr);

    impl Connector<()> for Given {
        type Out = Tunnel;

        fn connect(
            &self,
            _: &ConnectionDetails,
            _: Option<()>,
        ) -> Result<Option<Tunnel>, ureq::Error> {
            let stream = TcpStream::connect(self.0)?;
            let buffers = LazyBuffers::new(1024, 1024);
            Ok(Some(Tunnel { stream, buffers }))
        }
    }

    fn ask(answer: &'static [u8]) -> Result<Vec<u8>, ureq::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                asked.push(byte[0]);
            }
            stream.write_all(answer).unwrap();
            // until the client has gone, or should have
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let _ = stream.read(&mut [0]);
            asked
        });
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_millis(500)))
            .build();
        let agent = ureq::Agent::with_parts(config, Given(addr), Names::default());
        // a name only the proxy knows
        let body = agent
            .get("http://releases.invalid/list")
            .call()
            .and_then(|mut r| r.body_mut().read_to_vec());
        drop(agent);
        let asked = server.join().unwrap();
        assert!(asked.starts_with(b"GET /list HTTP/1.1\r\n"));
        body
    }

    #[test]
    fn a_tunnel_carries_a_download() {
        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nlist";
        assert_eq!(ask(answer).unwrap(), b"list");
    }

    #[test]
    fn a_tunnel_that_goes_silent_ends() {
        let error = ask(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nli").unwrap_err();
        assert!(matches!(error, ureq::Error::Timeout(_)), "{error}");
    }

    #[test]
    fn a_tunnel_tells_data_from_the_end() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        let buffers = LazyBuffers::new(16, 16);
        let mut tunnel = Tunnel { stream, buffers };
        server.write_all(b"data").unwrap();
        assert!(tunnel.await_input(NextTimeout::default()).unwrap());
        assert_eq!(tunnel.buffers.input(), b"data");
        drop(server);
        assert!(!tunnel.await_input(NextTimeout::default()).unwrap());
        // never used again
        assert!(!tunnel.is_open());
    }

    #[tokio::test]
    async fn the_first_proxy_that_answers_is_used() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let proxy = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                asked.push(byte[0]);
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nhello").unwrap();
            asked
        });
        // nothing listens on the first
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let to = |a: SocketAddr| Route::parse(&format!("http://{a}")).unwrap();
        let server = "releases.invalid:443";
        let stream = through(vec![to(closed), to(addr)], server).await.unwrap();
        let mut hello = [0; 5];
        stream.unwrap().read_exact(&mut hello).unwrap();
        assert_eq!(&hello, b"hello");
        assert!(
            proxy
                .join()
                .unwrap()
                .starts_with(b"CONNECT releases.invalid:443 ")
        );
        assert!(through(vec![to(closed)], server).await.is_err());
        let direct = through(vec![Route::Direct, to(closed)], server).await;
        assert!(direct.unwrap().is_none());
    }

    #[test]
    fn only_what_is_encrypted_goes_through_a_proxy() {
        let at = |uri: &str| server(&uri.parse().unwrap());
        assert_eq!(at("https://a.example/x").unwrap(), "a.example:443");
        assert_eq!(at("https://a.example:8443/x").unwrap(), "a.example:8443");
        assert_eq!(at("http://a.example/x"), None);
    }

    /// Not even the name of the server leaves another way.
    #[test]
    fn a_chosen_proxy_gets_every_download() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut proxy = ProxySettings {
            mode: ProxyMode::Manual,
            address: listener.local_addr().unwrap().to_string(),
            ..Default::default()
        };
        let there = proxy.address.clone();
        let asked = std::thread::spawn(move || {
            let mut first = [0; 64];
            let n = listener.accept().unwrap().0.read(&mut first).unwrap();
            String::from_utf8_lossy(&first[..n]).into_owned()
        });
        get("https://localhost:1/list", 10, &proxy).unwrap_err();
        // it waits for ever otherwise, if nothing came
        let _ = TcpStream::connect(there);
        let asked = asked.join().unwrap();
        assert!(asked.starts_with("CONNECT localhost:1 "), "{asked}");

        let uri = "https://localhost:1".parse().unwrap();
        let config = Config::default();
        let found = |proxy: &ProxySettings| {
            let timeout = NextTimeout {
                after: ureq::unversioned::transport::time::Duration::NotHappening,
                reason: ureq::Timeout::Resolve,
                per_read: None,
                per_write: None,
            };
            let names = Names::new(proxy).resolve(&uri, &config, timeout);
            names.unwrap()[0].port()
        };
        assert_eq!(found(&proxy), 9, "not looked up");

        // neither what is not encrypted, nor without a valid proxy
        let site = TcpListener::bind("127.0.0.1:0").unwrap();
        site.set_nonblocking(true).unwrap();
        let url = format!("http://{}/list", site.local_addr().unwrap());
        get(&url, 10, &proxy).unwrap_err();
        proxy.address.clear();
        get(&url.replace("http:", "https:"), 10, &proxy).unwrap_err();
        assert!(site.accept().is_err(), "reached directly");
        proxy.mode = ProxyMode::Off;
        assert_eq!(found(&proxy), 1);
    }

    #[test]
    fn the_start_of_a_page_is_read_if_it_is_one() {
        let read = |head: &str, max| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/a", listener.local_addr().unwrap());
            let answer = format!("HTTP/1.1 200 OK\r\n{head}Content-Length: 4\r\n\r\npage");
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 4096]).unwrap();
                let _ = stream.write_all(answer.as_bytes());
            });
            let got = page(&url, max, "text/html", &ProxySettings::default());
            server.join().unwrap();
            got.map(|(body, at)| {
                assert_eq!(at, url);
                String::from_utf8(body).unwrap()
            })
        };
        const HTML: &str = "Content-Type: text/html; charset=utf-8\r\n";
        assert_eq!(read(HTML, 9).unwrap(), "page");
        assert_eq!(read(HTML, 2).unwrap(), "pa", "no more than asked");
        assert!(read("Content-Type: video/mp4\r\n", 9).is_err());
        assert!(read("", 9).is_err());
    }

    #[test]
    fn a_page_of_this_network_is_not_found() {
        let names = Names {
            public: true,
            ..Names::default()
        };
        let find = |names: &Names, uri: &str| {
            let config = ureq::Agent::config_builder().build();
            names.resolve(&uri.parse().unwrap(), &config, NextTimeout::default())
        };
        for private in [
            "https://127.0.0.1/",
            "https://192.168.1.1/",
            "https://[::1]/",
        ] {
            assert!(find(&names, private).is_err(), "{private}");
            assert!(find(&Names::default(), private).is_ok(), "{private}");
        }
        let found = find(&names, "https://9.9.9.9/").unwrap();
        assert_eq!(found[0].ip().to_string(), "9.9.9.9");
    }
}
