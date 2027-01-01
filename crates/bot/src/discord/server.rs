//! The address where a program finds "Discord": on this machine, behind a
//! secret that only that program is given.

use super::api::{Bridge, Call, File, MAX_BODY, No, unescape};
use super::words::{items, number, str_of};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

type Answer = Response<Full<Bytes>>;

pub async fn serve(listener: TcpListener, secret: String, bridge: Arc<Bridge>) {
    let secret: Arc<str> = secret.into();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        };
        let _ = stream.set_nodelay(true);
        let (bridge, secret) = (bridge.clone(), secret.clone());
        tokio::spawn(async move {
            let service = service_fn(|r| {
                let (bridge, secret) = (bridge.clone(), secret.clone());
                async move { Ok::<_, Infallible>(answer(r, &secret, bridge).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await;
        });
    }
}

async fn answer(r: Request<Incoming>, secret: &str, bridge: Arc<Bridge>) -> Answer {
    let uri = r.uri().clone();
    let parts = uri.path().split('/').filter(|p| !p.is_empty());
    let parts: Vec<_> = parts
        .map(|p| String::from_utf8_lossy(&unescape(p)).into_owned())
        .collect();
    let path: Vec<&str> = parts.iter().map(String::as_str).collect();
    let done = match path.as_slice() {
        [s, "gateway", ..] if *s == secret => return upgrade(r, bridge),
        [s, "files", n, ..] if *s == secret => match bridge.file(n).await {
            Ok(data) => return Response::new(Full::new(data.into())),
            Err(no) => Err(no),
        },
        [s, "api", rest @ ..] if *s == secret => {
            let version = |p: &&str| p.strip_prefix('v').is_some_and(|n| n.parse::<u8>().is_ok());
            let rest = if rest.first().is_some_and(version) {
                &rest[1..]
            } else {
                rest
            };
            api(r, rest, uri.query().unwrap_or_default(), &bridge).await
        }
        _ => Err(No(404, 0, "Not Found".into())),
    };
    let (status, body, wait) = match done {
        Ok(Value::Null) => (204, String::new(), false),
        Ok(v) => (200, v.to_string(), false),
        Err(No(429, _, why)) => {
            let body = json!({ "message": why, "retry_after": 5.0, "global": false });
            (429, body.to_string(), true)
        }
        Err(No(status, code, why)) => (
            status,
            json!({ "message": why, "code": code }).to_string(),
            false,
        ),
    };
    let mut answer = Response::new(Full::new(body.into()));
    *answer.status_mut() = StatusCode::from_u16(status).expect("one of ours");
    let headers = answer.headers_mut();
    if status != 204 {
        let json = HeaderValue::from_static("application/json");
        headers.insert(header::CONTENT_TYPE, json);
    }
    // discord.py takes an answer without it for that of a wall before Discord
    headers.insert(header::VIA, HeaderValue::from_static("1.1 hearth-bot"));
    if wait {
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
        headers.insert("x-ratelimit-scope", HeaderValue::from_static("user"));
    }
    answer
}

async fn api(
    r: Request<Incoming>,
    path: &[&str],
    query: &str,
    bridge: &Bridge,
) -> Result<Value, No> {
    let (head, body) = r.into_parts();
    let body = Limited::new(body, MAX_BODY).collect().await;
    let body = body
        .map_err(|_| No(413, 40005, "Request entity too large".into()))?
        .to_bytes();
    let kind = head
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let border = kind.filter(|k| k.starts_with("multipart/"));
    let border = border
        .and_then(|k| k.split_once("boundary="))
        .map(|(_, b)| b.trim_matches('"'));
    let wrong = || No(400, 50109, "The request body contains invalid JSON.".into());
    let (body, files) = match border {
        Some(border) => form(&body, border).ok_or_else(wrong)?,
        None if body.is_empty() => (Value::Null, Vec::new()),
        None => (
            serde_json::from_slice(&body).map_err(|_| wrong())?,
            Vec::new(),
        ),
    };
    let method = head.method.as_str();
    bridge
        .answer(Call {
            method,
            path,
            query,
            body,
            files,
        })
        .await
}

/// A request with files: `payload_json`, and `files[0]`, `files[1]`…
fn form(body: &[u8], border: &str) -> Option<(Value, Vec<File>)> {
    let border = format!("\r\n--{border}");
    let (mut payload, mut files) = (json!({}), Vec::new());
    // the first border has no line before it
    let mut rest = body.get(border.len() - 2..)?;
    while !rest.starts_with(b"--") {
        let end = find(rest, border.as_bytes())?;
        let part = &rest[..end];
        rest = &rest[end + border.len()..];
        let head = find(part, b"\r\n\r\n")?;
        let data = &part[head + 4..];
        let head = String::from_utf8_lossy(&part[..head]);
        let named = |name: &str| {
            let (_, after) = head.split_once(&format!("; {name}=\""))?;
            Some(after.split_once('"')?.0.to_string())
        };
        let name = named("name")?;
        if name == "payload_json" {
            payload = serde_json::from_slice(data).ok()?;
        } else {
            let n = name
                .trim_matches(|c: char| !c.is_ascii_digit())
                .parse::<u64>()
                .unwrap_or(0);
            let file = String::from_utf8_lossy(&unescape(&named("filename").unwrap_or_default()))
                .into_owned();
            files.push((n, file, data.to_vec()));
        }
    }
    // an answer to an interaction has them inside
    let said = [&payload["attachments"], &payload["data"]["attachments"]];
    let told = |n: u64| {
        let mut all = said.iter().flat_map(|a| items(a));
        let one = all.find(|a| number(&a["id"]) == Some(n))?;
        Some(str_of(&one["filename"]).to_string()).filter(|f| !f.is_empty())
    };
    let files = files.into_iter().map(|(n, name, data)| File {
        name: told(n).unwrap_or(name),
        data,
    });
    let files = files.collect();
    Some((payload, files))
}

fn find(all: &[u8], what: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = all[from..].iter().position(|b| *b == what[0]) {
        if all[from + at..].starts_with(what) {
            return Some(from + at);
        }
        from += at + 1;
    }
    None
}

// ------------------------------------------------------------- the gateway

fn upgrade(mut r: Request<Incoming>, bridge: Arc<Bridge>) -> Answer {
    let Some(key) = r.headers().get(header::SEC_WEBSOCKET_KEY) else {
        let mut no = Response::new(Full::default());
        *no.status_mut() = StatusCode::UPGRADE_REQUIRED;
        return no;
    };
    let accept = derive_accept_key(key.as_bytes());
    tokio::spawn(async move {
        if let Ok(io) = hyper::upgrade::on(&mut r).await {
            let io = TokioIo::new(io);
            attend(
                WebSocketStream::from_raw_socket(io, Role::Server, None).await,
                &bridge,
            )
            .await;
        }
    });
    let mut yes = Response::new(Full::default());
    *yes.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = yes.headers_mut();
    headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(
        header::SEC_WEBSOCKET_ACCEPT,
        accept.parse().expect("base64"),
    );
    yes
}

async fn attend<S>(mut ws: WebSocketStream<S>, bridge: &Bridge)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (tell, mut told) = mpsc::unbounded_channel();
    let mut n = 0_u64;
    let hello = json!({ "op": 10, "d": { "heartbeat_interval": 41_250 }, "s": null, "t": null });
    if ws.send(Message::text(hello.to_string())).await.is_err() {
        return;
    }
    loop {
        let line = tokio::select! {
            e = told.recv() => {
                let Some((name, what)) = e else { break };
                n += 1;
                json!({ "op": 0, "t": name, "s": n, "d": what })
            }
            m = ws.next() => {
                let asked: Value = match m {
                    Some(Ok(Message::Text(t))) => serde_json::from_str(&t).unwrap_or_default(),
                    Some(Ok(Message::Binary(b))) => serde_json::from_slice(&b).unwrap_or_default(),
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                match asked["op"].as_u64() {
                    Some(1) => json!({ "op": 11, "d": null, "s": null, "t": null }),
                    Some(2) => {
                        bridge.world().connect(tell.clone(), &bridge.gateway);
                        continue;
                    }
                    // what it missed while away waits for it: it starts anew
                    Some(6) => json!({ "op": 9, "d": false, "s": null, "t": null }),
                    Some(8) => {
                        let _ = tell.send(("GUILD_MEMBERS_CHUNK", members(bridge, &asked["d"])));
                        continue;
                    }
                    _ => continue,
                }
            }
        };
        if ws.send(Message::text(line.to_string())).await.is_err() {
            break;
        }
    }
    bridge.world().disconnect(&tell);
    let _ = ws.close(None).await;
}

fn members(bridge: &Bridge, asked: &Value) -> Value {
    let world = bridge.world();
    let guild = if asked["guild_id"].is_array() {
        &asked["guild_id"][0]
    } else {
        &asked["guild_id"]
    };
    let address = number(guild)
        .and_then(|n| world.address(n))
        .unwrap_or_default();
    let group = world.groups.get(&address).cloned().unwrap_or_default();
    let start = str_of(&asked["query"]).to_lowercase();
    let ids = &asked["user_ids"];
    let wanted: Vec<u64> = match ids.is_array() {
        true => items(ids).filter_map(number).collect(),
        false => number(ids).into_iter().collect(),
    };
    let all = items(&group["members"]).filter(|m| match wanted.is_empty() {
        true => str_of(&m["name"]).to_lowercase().starts_with(&start),
        false => wanted.contains(&world.id(str_of(&m["id"]))),
    });
    let all: Vec<_> = all.map(|m| world.member(&group, m)).collect();
    let mut made = json!({
        "guild_id": guild, "members": all, "chunk_index": 0, "chunk_count": 1, "not_found": [],
    });
    if let Some(nonce) = asked.get("nonce") {
        made["nonce"] = nonce.clone();
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_come_with_their_names() {
        let body = "--XX\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\r\n\
            {\"content\":\"hi\",\"attachments\":[{\"id\":1,\"filename\":\"été.txt\"}]}\r\n--XX\r\n\
            Content-Disposition: form-data; name=\"files[0]\"; filename=\"a%20b.txt\"\r\n\
            Content-Type: text/plain\r\n\r\none\r\n\r\n--X\r\n--XX\r\n\
            Content-Disposition: form-data; name=\"files[1]\"; filename=\"x\"\r\n\r\ntwo\r\n--XX--\r\n";
        let (payload, files) = form(body.as_bytes(), "XX").unwrap();
        assert_eq!(payload["content"], "hi");
        let files: Vec<_> = files
            .iter()
            .map(|f| (f.name.as_str(), f.data.as_slice()))
            .collect();
        assert_eq!(
            files,
            [("a b.txt", &b"one\r\n\r\n--X"[..]), ("été.txt", b"two")]
        );
        for cut in [0, 1, 30, 90, body.len() - 20] {
            assert!(form(&body.as_bytes()[..cut], "XX").is_none(), "{cut}");
        }
    }
}
