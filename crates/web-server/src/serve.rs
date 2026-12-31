//! The browser build, served the way it should be: every file held in
//! memory with its precompressed copies, chosen by `Accept-Encoding`
//! (about 4x less to download for the wasm), wasm as `application/wasm`
//! (streaming compilation), every response revalidated (`ETag`,
//! `no-cache`: an update is picked up at once, an unchanged file costs a
//! 304 and keeps the browser's compiled code), and a strict
//! Content-Security-Policy. Plain HTTP: put TLS in front (an ingress, a
//! load balancer, Caddy); browsers only run the app in a secure context.

use crate::compress;
use anyhow::{Context, Result};
use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use std::collections::HashMap;
use std::future::Future;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{self, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub const CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
    style-src 'self'; img-src 'self' data: blob:; font-src 'self' data:; \
    connect-src 'self' https: wss:; worker-src 'self'; media-src 'self' blob:; \
    object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

#[derive(Debug)]
pub struct Asset {
    pub mime: &'static str,
    pub raw: Bytes,
    pub br: Option<Bytes>,
    pub gz: Option<Bytes>,
    etag: String,
}

/// The site: URL path (`/pkg/hearth_app_bg.wasm`) to file.
#[derive(Debug, Default)]
pub struct Site {
    pub assets: HashMap<String, Asset>,
}

pub fn mime(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, e)| e) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("json") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("ttf") => "font/ttf",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

impl Site {
    /// Load every file under `root`. Precompressed copies (`.br`, `.gz`)
    /// are used when at least as recent as their original; missing ones
    /// are made now, faster and a little larger than `hearth-web compress`.
    /// With `relay`, the page tells the app which relay to use by default.
    pub fn load(root: &Path, relay: Option<&str>) -> Result<Self> {
        let mut site = Self::default();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).with_context(|| dir.display().to_string())? {
                let p = e?.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let name = p.to_string_lossy();
                if name.ends_with(".br") || name.ends_with(".gz") {
                    continue;
                }
                let rel = p.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
                let url = format!("/{rel}");
                let mut raw = std::fs::read(&p).with_context(|| p.display().to_string())?;
                let fresh = |suffix: &str| -> Option<Bytes> {
                    let c = compress::with_suffix(&p, suffix);
                    let newer = c.metadata().ok()?.modified().ok()?
                        >= p.metadata().ok()?.modified().ok()?;
                    newer.then(|| std::fs::read(&c).ok().map(Bytes::from))?
                };
                let (mut br, mut gz) = (fresh("br"), fresh("gz"));
                if url == "/index.html"
                    && let Some(relay) = relay
                {
                    raw = with_relay(&raw, relay)?;
                    (br, gz) = (None, None);
                }
                if compress::compressible(&p) && (br.is_none() || gz.is_none()) {
                    if raw.len() > 1 << 20 {
                        tracing::info!(
                            "{url}: compressing now (run `hearth-web compress` at build time)"
                        );
                    }
                    br = br.or_else(|| Some(fast_brotli(&raw).into()));
                    gz = gz.or_else(|| Some(compress::gzip(&raw).into()));
                }
                let mut h = DefaultHasher::new();
                raw.hash(&mut h);
                site.assets.insert(
                    url.clone(),
                    Asset {
                        mime: mime(&url),
                        raw: raw.into(),
                        br,
                        gz,
                        etag: format!("\"{:016x}\"", h.finish()),
                    },
                );
            }
        }
        anyhow::ensure!(
            site.assets.contains_key("/index.html"),
            "{}: no index.html (build it with scripts/build-web.sh)",
            root.display()
        );
        Ok(site)
    }

    pub fn respond<B>(&self, req: &Request<B>) -> Response<Full<Bytes>> {
        let head = req.method() == Method::HEAD;
        if req.method() != Method::GET && !head {
            let mut r = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
            r.headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            return r;
        }
        let path = req.uri().path();
        if path == "/healthz" {
            return plain(StatusCode::OK, "ok");
        }
        let path = if path.ends_with('/') {
            format!("{path}index.html")
        } else {
            path.to_owned()
        };
        let Some(a) = self.assets.get(&path) else {
            return plain(StatusCode::NOT_FOUND, "not found");
        };
        let (enc, body) = match accepted(req.headers()) {
            (true, _) if a.br.is_some() => (Some("br"), a.br.clone().unwrap()),
            (_, true) if a.gz.is_some() => (Some("gzip"), a.gz.clone().unwrap()),
            _ => (None, a.raw.clone()),
        };
        let etag = match enc {
            Some(e) => format!("{}-{e}\"", a.etag.trim_end_matches('"')),
            None => a.etag.clone(),
        };
        let not_modified = req
            .headers()
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
        let mut r = Response::new(Full::new(if head || not_modified {
            Bytes::new()
        } else {
            body.clone()
        }));
        if not_modified {
            *r.status_mut() = StatusCode::NOT_MODIFIED;
        }
        let h = r.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(a.mime));
        if !not_modified {
            h.insert(header::CONTENT_LENGTH, body.len().into());
        }
        if let Some(e) = enc {
            h.insert(header::CONTENT_ENCODING, HeaderValue::from_static(e));
        }
        h.insert(
            header::ETAG,
            HeaderValue::from_str(&etag).expect("hex etag"),
        );
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        security_headers(h);
        r
    }
}

/// (brotli, gzip) acceptable to the client.
fn accepted(h: &HeaderMap) -> (bool, bool) {
    let (mut br, mut gz) = (false, false);
    for v in h.get_all(header::ACCEPT_ENCODING) {
        for item in v.to_str().unwrap_or("").split(',') {
            let mut parts = item.split(';').map(str::trim);
            let coding = parts.next().unwrap_or("").to_ascii_lowercase();
            let zero = parts.any(|p| {
                p.strip_prefix("q=")
                    .and_then(|q| q.parse::<f32>().ok())
                    .is_some_and(|q| q <= 0.0)
            });
            match coding.as_str() {
                "br" => br = !zero,
                "gzip" => gz = !zero,
                _ => {}
            }
        }
    }
    (br, gz)
}

fn security_headers(h: &mut HeaderMap) {
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "permissions-policy",
        HeaderValue::from_static(
            "microphone=(self), camera=(self), display-capture=(self), geolocation=()",
        ),
    );
}

fn plain(status: StatusCode, text: &'static str) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from_static(text.as_bytes())));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    security_headers(h);
    r
}

fn fast_brotli(data: &[u8]) -> Vec<u8> {
    let params = brotli::enc::BrotliEncoderParams {
        quality: 9,
        lgwin: 22,
        size_hint: data.len(),
        ..Default::default()
    };
    let mut out = Vec::new();
    brotli::BrotliCompress(&mut &data[..], &mut out, &params).expect("in-memory brotli");
    out
}

/// `index.html` with `<meta name="hearth-relay" content="...">`, the relay
/// the app connects to unless the URL names one (`?relay=`).
fn with_relay(index: &[u8], relay: &str) -> Result<Vec<u8>> {
    anyhow::ensure!(
        !relay.is_empty()
            && relay
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._:[]#,".contains(c)),
        "--relay: expected host:port (optionally #pins), got {relay:?}"
    );
    let html = std::str::from_utf8(index).context("index.html is not UTF-8")?;
    let at = html.find("</head>").context("index.html has no </head>")?;
    Ok(format!(
        "{}  <meta name=\"hearth-relay\" content=\"{relay}\">\n{}",
        &html[..at],
        &html[at..]
    )
    .into_bytes())
}

/// What one server takes from its clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Connections open at once: the others wait for one to close.
    pub connections: usize,
    /// How long the headers of a request may take, and how long an HTTP/1
    /// connection stays open for another.
    pub headers: Duration,
    /// A connection on which nothing was read or written for this long is
    /// closed.
    pub idle: Duration,
}

/// The variable that sets [`Limits::connections`].
pub const MAX_CONNECTIONS: &str = "HEARTH_WEB_MAX_CONNECTIONS";

impl Limits {
    /// The usual ones, with as many connections as [`MAX_CONNECTIONS`] says.
    /// `env` looks a variable up.
    pub fn read(env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let connections = match env(MAX_CONNECTIONS) {
            Some(most) => match most.trim().parse() {
                Ok(most) if most >= 1 => most,
                _ => anyhow::bail!("{MAX_CONNECTIONS} = {most:?} is not a number from 1"),
            },
            None => 1024,
        };
        Ok(Self {
            connections,
            headers: Duration::from_secs(30),
            idle: Duration::from_secs(60),
        })
    }
}

/// A stream that fails once nothing was read from it or written to it for
/// `idle`.
struct Idle<S> {
    stream: S,
    idle: Duration,
    quiet: Pin<Box<tokio::time::Sleep>>,
}

impl<S: Unpin> Idle<S> {
    fn new(stream: S, idle: Duration) -> Self {
        let quiet = Box::pin(tokio::time::sleep(idle));
        Self {
            stream,
            idle,
            quiet,
        }
    }

    /// Whether it was quiet for too long. Wakes the task when it is.
    fn late(&mut self, cx: &mut task::Context<'_>) -> bool {
        self.quiet.as_mut().poll(cx).is_ready()
    }

    /// What became of reading or writing: bytes that moved give the stream
    /// its time again.
    fn moved<T>(
        &mut self,
        cx: &mut task::Context<'_>,
        polled: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        match polled {
            Poll::Ready(Ok(done)) => {
                let again = tokio::time::Instant::now() + self.idle;
                self.quiet.as_mut().reset(again);
                Poll::Ready(Ok(done))
            }
            other => self.waited(cx, other),
        }
    }

    /// What became of something that moves no byte itself.
    fn waited<T>(
        &mut self,
        cx: &mut task::Context<'_>,
        polled: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        match polled {
            Poll::Pending if self.late(cx) => Poll::Ready(Err(io::ErrorKind::TimedOut.into())),
            other => other,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Idle<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let polled = Pin::new(&mut self.stream).poll_read(cx, buf);
        self.moved(cx, polled)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Idle<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.moved(cx, polled)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.moved(cx, polled)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<io::Result<()>> {
        let polled = Pin::new(&mut self.stream).poll_flush(cx);
        self.waited(cx, polled)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<io::Result<()>> {
        let polled = Pin::new(&mut self.stream).poll_shutdown(cx);
        self.waited(cx, polled)
    }
}

/// A place for one more connection: at once, or when another closes.
async fn place(places: &Arc<Semaphore>, most: usize) -> OwnedSemaphorePermit {
    let place = match places.clone().try_acquire_owned() {
        Ok(place) => return place,
        Err(_) => {
            tracing::warn!(
                "{most} connections are open, the most ({MAX_CONNECTIONS}): others wait"
            );
            places.clone().acquire_owned().await
        }
    };
    place.expect("never closed")
}

/// Serve `site` until `shutdown` resolves, then finish the requests in flight.
/// The limits are those of [`Limits::read`].
pub async fn run(
    site: Arc<Site>,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    let limits = Limits::read(|name| std::env::var(name).ok())?;
    serve(site, listener, shutdown, limits).await
}

async fn serve(
    site: Arc<Site>,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()>,
    limits: Limits,
) -> Result<()> {
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    use hyper_util::server::conn::auto::Builder;
    let mut builder = Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(limits.headers);
    let graceful = hyper_util::server::graceful::GracefulShutdown::new();
    let places = Arc::new(Semaphore::new(limits.connections));
    tokio::pin!(shutdown);
    loop {
        // before it is taken: past the most, connections wait in the
        // system's queue
        let place = tokio::select! {
            place = place(&places, limits.connections) => place,
            _ = &mut shutdown => break,
        };
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(a) => a,
                    Err(e) => {
                        tracing::warn!("accept: {e}");
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                let stream = Idle::new(stream, limits.idle);
                let site = site.clone();
                let service = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let r = site.respond(&req);
                    async move { Ok::<_, std::convert::Infallible>(r) }
                });
                let conn = builder.serve_connection_with_upgrades(TokioIo::new(stream), service);
                let conn = graceful.watch(conn.into_owned());
                tokio::spawn(async move {
                    let _ = conn.await;
                    drop(place);
                });
            }
            _ = &mut shutdown => break,
        }
    }
    tokio::select! {
        _ = graceful.shutdown() => {}
        _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> (tempdir::Dir, Site) {
        let d = tempdir::Dir::new();
        std::fs::create_dir(d.0.join("pkg")).unwrap();
        std::fs::write(
            d.0.join("index.html"),
            "<html><head><title>t</title></head><body></body></html>",
        )
        .unwrap();
        std::fs::write(d.0.join("pkg/app.wasm"), vec![7u8; 50_000]).unwrap();
        std::fs::write(d.0.join("logo.png"), [1, 2, 3]).unwrap();
        let s = Site::load(&d.0, Some("relay.example.org:7443")).unwrap();
        (d, s)
    }

    mod tempdir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Self {
                use std::sync::atomic::{AtomicU32, Ordering};
                static N: AtomicU32 = AtomicU32::new(0);
                let p = std::env::temp_dir().join(format!(
                    "hearth-web-test-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::Relaxed)
                ));
                std::fs::create_dir_all(&p).unwrap();
                Self(p)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    fn get(s: &Site, path: &str, accept: &str, etag: Option<&str>) -> Response<Full<Bytes>> {
        let mut b = Request::get(path).header(header::ACCEPT_ENCODING, accept);
        if let Some(e) = etag {
            b = b.header(header::IF_NONE_MATCH, e);
        }
        s.respond(&b.body(()).unwrap())
    }

    fn body(r: Response<Full<Bytes>>) -> Bytes {
        use http_body_util::BodyExt;
        futures_lite(r.into_body().collect()).unwrap().to_bytes()
    }

    /// Poll a ready future (the bodies here are in memory).
    fn futures_lite<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn negotiates_encoding_and_types() {
        let (_d, s) = site();
        let r = get(&s, "/pkg/app.wasm", "gzip, deflate, br, zstd", None);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "br");
        assert_eq!(r.headers()[header::CONTENT_TYPE], "application/wasm");
        assert_eq!(r.headers()[header::VARY], "Accept-Encoding");
        let br = body(r);
        assert!(br.len() < 1000);
        let r = get(&s, "/pkg/app.wasm", "gzip", None);
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
        let r = get(&s, "/pkg/app.wasm", "br;q=0, identity", None);
        assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(body(r).len(), 50_000);
        // images are served as they are
        let r = get(&s, "/logo.png", "br", None);
        assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(r.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(mime("/hearth.webmanifest"), "application/manifest+json");
    }

    #[test]
    fn revalidates_with_etags() {
        let (_d, s) = site();
        let r = get(&s, "/pkg/app.wasm", "br", None);
        let etag = r.headers()[header::ETAG].to_str().unwrap().to_owned();
        assert!(etag.ends_with("-br\""));
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
        let r = get(&s, "/pkg/app.wasm", "br", Some(&etag));
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        assert!(body(r).is_empty());
        // another encoding is another representation
        let r = get(&s, "/pkg/app.wasm", "gzip", Some(&etag));
        assert_eq!(r.status(), StatusCode::OK);
    }

    #[test]
    fn index_names_the_relay_and_is_protected() {
        let (_d, s) = site();
        let r = get(&s, "/", "", None);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_SECURITY_POLICY], CSP);
        assert_eq!(r.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        let html = String::from_utf8(body(r).to_vec()).unwrap();
        assert!(
            html.contains(r#"<meta name="hearth-relay" content="relay.example.org:7443">"#),
            "{html}"
        );
        assert!(html.find("hearth-relay").unwrap() < html.find("</head>").unwrap());
    }

    #[test]
    fn rejects_the_rest() {
        let (_d, s) = site();
        assert_eq!(
            get(&s, "/nope.js", "", None).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&s, "/../etc/passwd", "", None).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(get(&s, "/healthz", "", None).status(), StatusCode::OK);
        let post = Request::post("/index.html").body(()).unwrap();
        let r = s.respond(&post);
        assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(r.headers()[header::ALLOW], "GET, HEAD");
        let head = Request::head("/index.html").body(()).unwrap();
        let r = s.respond(&head);
        assert_eq!(r.status(), StatusCode::OK);
        assert!(r.headers()[header::CONTENT_LENGTH] != "0");
        assert!(body(r).is_empty());
    }

    #[test]
    fn the_page_has_the_policy_too() {
        let page = include_str!("../../../web/index.html");
        let policy = CSP.strip_suffix("; frame-ancestors 'none'").unwrap();
        assert!(page.contains(&format!(
            r#"<meta http-equiv="Content-Security-Policy" content="{policy}">"#
        )));
    }

    #[test]
    fn the_most_connections_is_a_number_from_one() {
        let read = |most: Option<&str>| Limits::read(|_| most.map(str::to_owned));
        let usual = read(None).unwrap();
        assert_eq!(usual.connections, 1024);
        assert_eq!(usual.headers, Duration::from_secs(30));
        assert_eq!(usual.idle, Duration::from_secs(60));
        assert_eq!(read(Some(" 20 ")).unwrap().connections, 20);
        assert_eq!(read(Some("1")).unwrap().connections, 1);
        for bad in ["0", "-1", "many", ""] {
            let e = read(Some(bad)).unwrap_err().to_string();
            assert!(e.contains(MAX_CONNECTIONS), "{bad}: {e}");
        }
        let asked = |name: &str| (name == MAX_CONNECTIONS).then(|| "7".to_owned());
        assert_eq!(Limits::read(asked).unwrap().connections, 7);
    }

    /// A stream on which nothing ever moves.
    struct Stuck;

    impl AsyncRead for Stuck {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut task::Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    impl AsyncWrite for Stuck {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut task::Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Pending
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut task::Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut task::Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    const IDLE: Duration = Duration::from_secs(10);

    /// When `doing` ends, counted from now, and whether it timed out.
    async fn ends<T>(doing: impl Future<Output = io::Result<T>>) -> (Duration, bool) {
        let start = tokio::time::Instant::now();
        let done = tokio::time::timeout(10 * IDLE, doing).await;
        let timed_out = done
            .expect("it waits for ever")
            .is_err_and(|e| e.kind() == io::ErrorKind::TimedOut);
        (start.elapsed(), timed_out)
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_on_which_nothing_moves_fails_after_its_time() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let late = (IDLE, true);
        let mut s = Idle::new(Stuck, IDLE);
        assert_eq!(ends(s.read(&mut [0; 8])).await, late);
        let mut s = Idle::new(Stuck, IDLE);
        assert_eq!(ends(s.write(&[0; 8])).await, late);
        let mut s = Idle::new(Stuck, IDLE);
        let parts = [io::IoSlice::new(&[1]), io::IoSlice::new(&[2])];
        assert_eq!(ends(s.write_vectored(&parts)).await, late);
        let mut s = Idle::new(Stuck, IDLE);
        assert_eq!(ends(s.flush()).await, late);
        let mut s = Idle::new(Stuck, IDLE);
        assert_eq!(ends(s.shutdown()).await, late);
        // and from then on
        assert_eq!(ends(s.flush()).await, (Duration::ZERO, true));
        assert!(!s.is_write_vectored(), "as the stream is");
        let (end, _other) = tokio::io::duplex(64);
        assert!(Idle::new(end, IDLE).is_write_vectored());
    }

    #[tokio::test(start_paused = true)]
    async fn bytes_that_move_give_a_stream_its_time_again() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (end, mut other) = tokio::io::duplex(4);
        let mut s = Idle::new(end, IDLE);
        let start = tokio::time::Instant::now();
        let mut read = [0; 8];
        // read after 6 s: 10 s more from then
        let writer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(6)).await;
            other.write_all(b"ab").await.unwrap();
            other
        });
        assert_eq!(s.read(&mut read).await.unwrap(), 2);
        assert_eq!(start.elapsed(), Duration::from_secs(6));
        assert_eq!(ends(s.read(&mut read)).await, (IDLE, true));
        assert_eq!(start.elapsed(), Duration::from_secs(16));
        // written, in one piece or several, and flushed: no failure, and time again
        let mut other = writer.await.unwrap();
        let mut s = Idle::new(s.stream, IDLE);
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(s.write(b"c").await.unwrap(), 1);
        tokio::time::sleep(Duration::from_secs(6)).await;
        let parts = [io::IoSlice::new(b"d"), io::IoSlice::new(b"e")];
        let written = 1 + s.write_vectored(&parts).await.unwrap();
        assert!(written >= 2);
        s.flush().await.unwrap();
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(other.read(&mut read).await.unwrap(), written);
        assert_eq!(&read[..written], &b"cde"[..written]);
        // the other end takes no more than 4 bytes: stuck after them
        let (took, timed_out) = ends(s.write_all(b"0123456789")).await;
        assert!(timed_out);
        assert_eq!(took, IDLE);
        s.shutdown().await.unwrap();
    }

    /// A server with these limits, and its address.
    async fn served(limits: Limits) -> (std::net::SocketAddr, tokio::sync::oneshot::Sender<()>) {
        let (d, s) = site();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let _d = d;
            let stopped = async { drop(stopped.await) };
            serve(Arc::new(s), listener, stopped, limits).await.unwrap();
        });
        (addr, stop)
    }

    const QUICK: Limits = Limits {
        connections: 2,
        headers: Duration::from_secs(20),
        idle: Duration::from_secs(20),
    };
    const SOON: Duration = Duration::from_secs(10);

    /// Ask for `/healthz` on `stream`; the start of the answer.
    async fn healthy(stream: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncWriteExt;
        let request = b"GET /healthz HTTP/1.1\r\nhost: x\r\n\r\n";
        stream.write_all(request).await.unwrap();
        answer(stream).await
    }

    /// The start of the answer to it.
    async fn answer(stream: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\nok") {
            answer.push(stream.read_u8().await.unwrap());
        }
        String::from_utf8_lossy(&answer[..15]).into_owned()
    }

    /// Whether the server closes `stream` within `within`.
    async fn closed(stream: &mut tokio::net::TcpStream, within: Duration) -> bool {
        use tokio::io::AsyncReadExt;
        let mut rest = Vec::new();
        let end = tokio::time::timeout(within, stream.read_to_end(&mut rest));
        end.await.is_ok()
    }

    #[tokio::test]
    async fn connections_past_the_most_wait_for_one_to_close() {
        use tokio::net::TcpStream;
        let (addr, _stop) = served(QUICK).await;
        let mut first = TcpStream::connect(addr).await.unwrap();
        let mut second = TcpStream::connect(addr).await.unwrap();
        // both are served, more than once
        for _ in 0..2 {
            assert_eq!(healthy(&mut first).await, "HTTP/1.1 200 OK");
            assert_eq!(healthy(&mut second).await, "HTTP/1.1 200 OK");
        }
        let mut third = TcpStream::connect(addr).await.unwrap();
        let waits = tokio::time::timeout(Duration::from_millis(500), healthy(&mut third));
        assert!(waits.await.is_err(), "a third is served");
        drop(first);
        let answer = tokio::time::timeout(SOON, answer(&mut third));
        assert_eq!(answer.await.unwrap(), "HTTP/1.1 200 OK");
    }

    #[tokio::test]
    async fn a_silent_connection_is_closed() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpStream;
        let idle = Duration::from_millis(300);
        let (addr, _stop) = served(Limits { idle, ..QUICK }).await;
        // before any request, and after one
        let mut silent = TcpStream::connect(addr).await.unwrap();
        let mut asked = TcpStream::connect(addr).await.unwrap();
        assert_eq!(healthy(&mut asked).await, "HTTP/1.1 200 OK");
        assert!(closed(&mut silent, SOON).await);
        assert!(closed(&mut asked, SOON).await);
        // and their places are free again
        let mut next = TcpStream::connect(addr).await.unwrap();
        let answer = tokio::time::timeout(SOON, healthy(&mut next));
        assert_eq!(answer.await.unwrap(), "HTTP/1.1 200 OK");

        // headers that come too slowly, though the connection is never idle
        let headers = Duration::from_millis(300);
        let (addr, _stop) = served(Limits { headers, ..QUICK }).await;
        let mut slow = TcpStream::connect(addr).await.unwrap();
        let (mut theirs, mut ours) = slow.split();
        let drip = async {
            for byte in b"GET /healthz HTTP/1.1\r\nhost: xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
            {
                if ours.write_all(&[*byte]).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let end = async {
            use tokio::io::AsyncReadExt;
            let mut rest = Vec::new();
            let _ = theirs.read_to_end(&mut rest).await;
        };
        let ended = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::select! {
                () = end => true,
                () = drip => false,
            }
        });
        assert_eq!(ended.await, Ok(true), "the request went on");
    }

    #[tokio::test]
    async fn the_server_runs_with_the_usual_limits() {
        let (d, s) = site();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let stopped = async { drop(stopped.await) };
        let server = tokio::spawn(run(Arc::new(s), listener, stopped));
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let answer = tokio::time::timeout(SOON, healthy(&mut client));
        assert_eq!(answer.await.unwrap(), "HTTP/1.1 200 OK");
        drop(client);
        stop.send(()).unwrap();
        let ended = tokio::time::timeout(SOON, server).await;
        ended.unwrap().unwrap().unwrap();
        drop(d);
    }

    #[test]
    fn relay_must_look_like_an_address() {
        assert!(with_relay(b"<head></head>", "relay.example.org:7443#ab12,cd34").is_ok());
        assert!(with_relay(b"<head></head>", "\"><script>").is_err());
        assert!(with_relay(b"<head></head>", "").is_err());
        assert!(with_relay(b"<body></body>", "a:1").is_err());
    }
}
