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
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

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

/// Serve `site` until `shutdown` resolves, then finish the requests in flight.
pub async fn run(
    site: Arc<Site>,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use hyper_util::server::conn::auto::Builder;
    let builder = Builder::new(TokioExecutor::new());
    let graceful = hyper_util::server::graceful::GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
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
                let site = site.clone();
                let service = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let r = site.respond(&req);
                    async move { Ok::<_, std::convert::Infallible>(r) }
                });
                let conn = builder.serve_connection_with_upgrades(TokioIo::new(stream), service);
                let conn = graceful.watch(conn.into_owned());
                tokio::spawn(async move {
                    let _ = conn.await;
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
    fn relay_must_look_like_an_address() {
        assert!(with_relay(b"<head></head>", "relay.example.org:7443#ab12,cd34").is_ok());
        assert!(with_relay(b"<head></head>", "\"><script>").is_err());
        assert!(with_relay(b"<head></head>", "").is_err());
        assert!(with_relay(b"<body></body>", "a:1").is_err());
    }
}
