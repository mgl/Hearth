//! Webhooks: what another program posts, the bot says. The address is on the
//! machine of the bot's owner, never on the relay, which would read it.

use crate::config::{Webhook, Webhooks};
use anyhow::{Context, Result};
use bytes::Bytes;
use hearth_crypto::prims::sha256;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body, Incoming};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, header};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time::{sleep, timeout};

/// Longest request, in bytes.
const MAX_BODY: usize = 1 << 20;
/// Connections at once.
const AT_ONCE: usize = 64;
/// For a request to come, and for the bot to say it.
const PATIENCE: Duration = Duration::from_secs(15);

/// Something to say, and whom to tell how it went.
pub struct Post {
    pub to: Webhook,
    pub text: String,
    pub answer: oneshot::Sender<Result<(), String>>,
}

/// Listen, in a task that ends with `posts`. The address is the one it got.
pub async fn serve(hooks: Webhooks, posts: mpsc::Sender<Post>) -> Result<SocketAddr> {
    let listener = (TcpListener::bind(hooks.listen).await)
        .with_context(|| format!("webhooks: cannot listen on {}", hooks.listen))?;
    let addr = listener.local_addr()?;
    let door = Arc::new(Door {
        to: hooks.to,
        posts,
    });
    tokio::spawn(async move {
        let room = Arc::new(Semaphore::new(AT_ONCE));
        loop {
            let Ok(place) = room.clone().acquire_owned().await else {
                return;
            };
            let stream = tokio::select! {
                () = door.posts.closed() => return,
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        tracing::warn!("webhooks: {e}");
                        sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                },
            };
            let door = door.clone();
            tokio::spawn(async move {
                let service = service_fn(|r| async { Ok::<_, Infallible>(door.answer(r).await) });
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(PATIENCE)
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
                drop(place);
            });
        }
    });
    Ok(addr)
}

struct Door {
    to: Vec<Webhook>,
    posts: mpsc::Sender<Post>,
}

impl Door {
    async fn answer(&self, r: Request<Incoming>) -> Response<Full<Bytes>> {
        let (status, says) = match self.take(r).await {
            Ok(()) => (StatusCode::OK, "ok".to_string()),
            Err(no) => no,
        };
        let mut answer = Response::new(Full::new(Bytes::from(says)));
        *answer.status_mut() = status;
        let plain = header::HeaderValue::from_static("text/plain; charset=utf-8");
        answer.headers_mut().insert(header::CONTENT_TYPE, plain);
        answer
    }

    async fn take<B>(&self, r: Request<B>) -> Result<(), (StatusCode, String)>
    where
        B: Body<Data = Bytes>,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let no = |status, why: &str| (status, why.to_string());
        let to = (self.find(r.uri().path())).ok_or_else(|| no(StatusCode::NOT_FOUND, "no"))?;
        if r.method() != Method::POST {
            return Err(no(StatusCode::METHOD_NOT_ALLOWED, "POST what the bot says"));
        }
        let body = timeout(PATIENCE, Limited::new(r.into_body(), MAX_BODY).collect());
        let body = match body.await {
            Ok(Ok(body)) => body.to_bytes(),
            Ok(Err(e)) if e.is::<http_body_util::LengthLimitError>() => {
                return Err(no(StatusCode::PAYLOAD_TOO_LARGE, "too large"));
            }
            Ok(Err(_)) => return Err(no(StatusCode::BAD_REQUEST, "cut short")),
            Err(_) => return Err(no(StatusCode::REQUEST_TIMEOUT, "too slow")),
        };
        let text = text_of(&body).ok_or_else(|| {
            let why = "a text is expected, or JSON with text, content or embeds";
            no(StatusCode::BAD_REQUEST, why)
        })?;
        let (answer, said) = oneshot::channel();
        let to = to.clone();
        let busy = || no(StatusCode::SERVICE_UNAVAILABLE, "try again later");
        let post = Post { to, text, answer };
        self.posts.try_send(post).map_err(|_| busy())?;
        match timeout(PATIENCE, said).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(why))) => Err((StatusCode::UNPROCESSABLE_ENTITY, why)),
            _ => Err(busy()),
        }
    }

    /// The webhook of this path. Hashes are compared: how long it takes tells
    /// nothing of the secrets.
    fn find(&self, path: &str) -> Option<&Webhook> {
        let asked = sha256(&[path.trim_matches('/').as_bytes()]);
        let mut all = self.to.iter();
        all.find(|w| sha256(&[w.secret.as_bytes()]) == asked)
    }
}

/// What programs send to Slack (`text`) or to Discord (`content`, `embeds`).
#[derive(Deserialize)]
struct Known {
    text: Option<String>,
    content: Option<String>,
    #[serde(default)]
    embeds: Vec<Embed>,
}

#[derive(Deserialize)]
struct Embed {
    title: Option<String>,
    url: Option<String>,
    description: Option<String>,
    #[serde(default)]
    fields: Vec<Field>,
}

#[derive(Deserialize)]
struct Field {
    name: String,
    value: String,
}

fn text_of(body: &[u8]) -> Option<String> {
    let body = std::str::from_utf8(body).ok()?.trim();
    let text = match body.starts_with('{') {
        true => serde_json::from_str::<Known>(body).ok()?.text(),
        false => body.to_string(),
    };
    Some(text).filter(|t| !t.is_empty())
}

impl Known {
    fn text(self) -> String {
        let mut lines: Vec<String> = [self.text, self.content].into_iter().flatten().collect();
        for e in self.embeds {
            lines.extend([e.title, e.description].into_iter().flatten());
            let fields = e.fields.into_iter();
            lines.extend(fields.map(|f| format!("{}: {}", f.name, f.value)));
            lines.extend(e.url);
        }
        lines.retain(|l| !l.trim().is_empty());
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_of_other_services_are_read() {
        for (body, text) in [
            ("  Build 12 passed\n", Some("Build 12 passed")),
            (r#"{"text": "from Slack"}"#, Some("from Slack")),
            (
                r#"{"content": "from Discord", "username": "CI"}"#,
                Some("from Discord"),
            ),
            (
                r#"{"content": "", "embeds": [{"title": "Down", "description": "for 5 min",
                    "url": "https://example.org", "color": 3,
                    "fields": [{"name": "Host", "value": "nas", "inline": true}]}]}"#,
                Some("Down\nfor 5 min\nHost: nas\nhttps://example.org"),
            ),
            (r#"{"text": " "}"#, None),
            (r#"{"action": "opened"}"#, None),
            ("{not json", None),
            ("", None),
        ] {
            assert_eq!(text_of(body.as_bytes()).as_deref(), text, "{body}");
        }
        assert_eq!(text_of(&[0xff, 0xfe]), None);
    }

    fn door(room: usize) -> (Door, mpsc::Receiver<Post>) {
        let (posts, taken) = mpsc::channel(room);
        let hook = |secret: &str, group: &str| Webhook {
            secret: secret.into(),
            group: group.into(),
            channel: None,
        };
        let to = vec![
            hook("first-secret-0123", "A"),
            hook("other-secret-0123", "B"),
        ];
        (Door { to, posts }, taken)
    }

    fn post(path: &str, body: Vec<u8>) -> Request<Full<Bytes>> {
        let r = Request::post(path);
        r.body(Full::new(Bytes::from(body))).unwrap()
    }

    /// A text whose sender goes away.
    struct Cut;

    impl Body for Cut {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
            let gone = std::io::ErrorKind::ConnectionReset;
            std::task::Poll::Ready(Some(Err(gone.into())))
        }
    }

    async fn status(d: &Door, r: Request<Full<Bytes>>) -> u16 {
        d.take(r).await.map_or_else(|(s, _)| s.as_u16(), |()| 200)
    }

    #[tokio::test]
    async fn the_secret_tells_where_it_goes() {
        let (d, mut taken) = door(4);
        let hears = tokio::spawn(async move {
            let ok = taken.recv().await.unwrap();
            assert_eq!((ok.to.group.as_str(), ok.text.as_str()), ("B", "hello"));
            ok.answer.send(Ok(())).unwrap();
            let refused = taken.recv().await.unwrap();
            assert_eq!(refused.to.group, "A");
            refused.answer.send(Err("no such group".into())).unwrap();
            taken
        });
        assert_eq!(
            status(&d, post("/other-secret-0123", b"hello".into())).await,
            200
        );
        let refused = d.take(post("/first-secret-0123/", b"hello".into())).await;
        assert_eq!(
            refused,
            Err((StatusCode::UNPROCESSABLE_ENTITY, "no such group".into()))
        );
        let mut taken = hears.await.unwrap();
        for wrong in ["/", "/first", "/first-secret-01234", "/x/first-secret-0123"] {
            assert_eq!(
                status(&d, post(wrong, b"hello".into())).await,
                404,
                "{wrong}"
            );
        }
        let get = Request::get("/first-secret-0123");
        let get = get.body(Full::new(Bytes::new())).unwrap();
        assert_eq!(status(&d, get).await, 405);
        assert_eq!(status(&d, post("/first-secret-0123", vec![])).await, 400);
        let large = vec![b'x'; MAX_BODY + 1];
        assert_eq!(status(&d, post("/first-secret-0123", large)).await, 413);
        let cut = Request::post("/first-secret-0123").body(Cut).unwrap();
        assert_eq!(d.take(cut).await.unwrap_err().0, StatusCode::BAD_REQUEST);
        assert!(taken.try_recv().is_err(), "nothing of these");
        drop(taken);
        assert_eq!(
            status(&d, post("/first-secret-0123", b"x".into())).await,
            503
        );
    }
}
