//! Waking the devices that are away: Web Push. The relay asks the push service
//! of the device's system (Google, Apple, Mozilla or Microsoft) to wake it,
//! and signs with its own key, so nobody has to run anything between the two.
//!
//! What it sends says nothing but "there is something": the device then
//! connects, and reads what waits. Requests only go to the services that the
//! operator allows: an address cannot make the relay talk to its own network.

use crate::Shared;
use crate::config;
use crate::limits::TokenBucket;
use crate::telemetry::METRICS;
use anyhow::{Context, Result};
use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{ECDH_P256, PrivateKey, UnparsedPublicKey, agree};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use clos_crypto::prims::{hkdf, random};
use clos_proto::{IdentityKey, MAX_WAKE_URL, WakeAddress, WakeKey, now_millis};
use opentelemetry::KeyValue;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use parking_lot::Mutex;
use reqwest::{StatusCode, Url, header};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// Wakes per second (burst) of one device. One that is awake reads all that
/// waits, so more say nothing new.
const RATE: (f64, f64) = (1.0 / 20.0, 6.0);
/// Requests under way at once: the others wait.
const AT_ONCE: usize = if cfg!(test) { 20 } else { 256 };
/// Devices to wake at once, a few large groups. Past so many, one is not woken.
const WAITING: usize = 10_000;
/// People whose wakes are counted at once.
const COUNTED: usize = 100_000;
/// How long the service tries to reach a device that is off, in seconds.
const KEEP: u32 = 24 * 3600;
/// How long a signature holds, in seconds: services take a day at most.
const SIGNED_FOR: u64 = 12 * 3600;
/// Whom a service may write to about this traffic, as it asks for.
const CONTACT: &str = "https://github.com/mgl/clos";

pub struct Waker {
    /// `None`: this relay wakes nobody.
    on: Option<Service>,
}

struct Service {
    key: SigningKey,
    http: reqwest::Client,
    /// Those that may be asked, and all below them.
    hosts: Vec<String>,
    paces: Mutex<HashMap<IdentityKey, TokenBucket>>,
    waiting: Arc<Semaphore>,
    under_way: Semaphore,
    /// Without TLS too: for tests.
    plain: bool,
}

/// What became of a request.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Woken,
    /// The address is no longer that of a device.
    Gone,
    Failed,
}

/// The content of a request (RFC 8291): `text`, which only the device reads.
fn seal(to: &WakeAddress, text: &[u8]) -> Result<Vec<u8>> {
    let mine = PrivateKey::generate(&ECDH_P256)?;
    sealed(to, text, &mine, random())
}

fn sealed(to: &WakeAddress, text: &[u8], mine: &PrivateKey, salt: [u8; 16]) -> Result<Vec<u8>> {
    let public = mine.compute_public_key()?;
    let public = public.as_ref();
    let theirs = UnparsedPublicKey::new(&ECDH_P256, &to.key.0);
    let mut secret = [0; 32];
    let bad = anyhow::anyhow!("not a key");
    agree(mine, theirs, bad, |shared| {
        let info = [b"WebPush: info\0", &to.key.0[..], public].concat();
        hkdf(&to.auth, shared, &info, &mut secret);
        Ok(())
    })?;
    let (mut key, mut nonce) = ([0; 16], [0; 12]);
    hkdf(&salt, &secret, b"Content-Encoding: aes128gcm\0", &mut key);
    hkdf(&salt, &secret, b"Content-Encoding: nonce\0", &mut nonce);
    // 2: the last record
    let mut record = [text, &[2]].concat();
    LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key)?).seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::empty(),
        &mut record,
    )?;
    let head = [&salt[..], &4096_u32.to_be_bytes(), &[public.len() as u8]];
    Ok([&head.concat(), public, &record].concat())
}

impl Service {
    /// The address, if this relay may ask it.
    fn allowed(&self, url: &str) -> Option<Url> {
        let url = Url::parse(url).ok()?;
        let host = url.host_str()?;
        let below = |h: &String| {
            host.strip_suffix(h.as_str())
                .is_some_and(|s| s.is_empty() || s.ends_with('.'))
        };
        let plain = self.plain && url.scheme() == "http";
        let safe = url.scheme() == "https" && url.port().is_none();
        let nobody = url.username().is_empty() && url.password().is_none();
        ((safe || plain) && nobody && self.hosts.iter().any(below)).then_some(url)
    }

    fn public(&self) -> WakeKey {
        let point = self.key.verifying_key().to_sec1_point(false);
        WakeKey(point.as_bytes().try_into().expect("65 bytes"))
    }

    /// Who asks, for the service at `url` (RFC 8292).
    fn signature(&self, url: &Url, now: u64) -> String {
        let to = url.origin().ascii_serialization();
        let until = now / 1000 + SIGNED_FOR;
        let head = URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = format!(r#"{{"aud":"{to}","exp":{until},"sub":"{CONTACT}"}}"#);
        let token = format!("{head}.{}", URL_SAFE_NO_PAD.encode(claims));
        let sig: Signature = self.key.sign(token.as_bytes());
        let sig = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        let key = URL_SAFE_NO_PAD.encode(self.public().0);
        format!("vapid t={token}.{sig}, k={key}")
    }

    /// Whether `who` may be woken once more now.
    fn pace(&self, who: &IdentityKey) -> bool {
        let mut paces = self.paces.lock();
        if paces.len() >= COUNTED {
            paces.retain(|_, p| !p.is_full());
        }
        if paces.len() >= COUNTED && !paces.contains_key(who) {
            return false;
        }
        let new = || TokenBucket::new(RATE.0, RATE.1);
        paces.entry(*who).or_insert_with(new).take(1.0)
    }

    async fn ask(&self, to: &WakeAddress) -> Result<Asked> {
        let url = self.allowed(&to.url).context("not an allowed service")?;
        let request = self
            .http
            .post(url.clone())
            .header(header::AUTHORIZATION, self.signature(&url, now_millis()))
            .header(header::CONTENT_ENCODING, "aes128gcm")
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header("TTL", KEEP)
            .header("Urgency", "high")
            // one that waits there already is enough
            .header("Topic", "clos")
            .body(seal(to, b"1")?);
        // the address stays out of the logs: it is that of a person
        let status = request.send().await.map_err(reqwest::Error::without_url)?;
        Ok(match status.status() {
            s if s.is_success() => Asked::Woken,
            StatusCode::NOT_FOUND | StatusCode::GONE => Asked::Gone,
            s => {
                tracing::debug!("a push service answered {s}");
                Asked::Failed
            }
        })
    }
}

impl Waker {
    /// `key`: what it signs with.
    pub fn new(c: &config::Wake, key: &[u8; 32]) -> Result<Self> {
        if !c.enabled {
            return Ok(Self { on: None });
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let on = Some(Service {
            key: SigningKey::from_slice(key)?,
            http,
            hosts: c.services.clone(),
            paces: Mutex::default(),
            waiting: Arc::new(Semaphore::new(WAITING)),
            under_way: Semaphore::new(AT_ONCE),
            plain: cfg!(test),
        });
        Ok(Self { on })
    }

    /// What an address must be made for, told to the apps.
    pub fn key(&self) -> Option<WakeKey> {
        self.on.as_ref().map(Service::public)
    }

    /// Whether this relay can wake a device there.
    pub fn takes(&self, to: &WakeAddress) -> bool {
        let on = self.on.as_ref();
        to.key.0[0] == 4
            && to.url.len() <= MAX_WAKE_URL
            && on.is_some_and(|s| s.allowed(&to.url).is_some())
    }
}

/// Wake `who`, away, if it said where: something waits for it.
pub fn wake(shared: &Arc<Shared>, who: IdentityKey) {
    let Some(service) = &shared.waker.on else {
        return;
    };
    let Ok(place) = service.waiting.clone().try_acquire_owned() else {
        asked("busy");
        return;
    };
    let shared = shared.clone();
    tokio::spawn(async move {
        let _place = place;
        let address = shared
            .store
            .with(&who, move |st| st.wake_address(&who))
            .await;
        let (Ok(Some(to)), Some(service)) = (address, &shared.waker.on) else {
            return;
        };
        if !service.pace(&who) {
            asked("paced");
            return;
        }
        let _turn = service.under_way.acquire().await;
        let became = service.ask(&to).await.unwrap_or_else(|e| {
            tracing::debug!("a push service was not reached: {e:#}");
            Asked::Failed
        });
        if became == Asked::Gone {
            let forget = move |st: &mut crate::store::Share| st.forget_wake(&who, &to);
            let _ = shared.store.with(&who, forget).await;
        }
        asked(match became {
            Asked::Woken => "woken",
            Asked::Gone => "gone",
            Asked::Failed => "failed",
        });
    });
}

fn asked(result: &'static str) {
    METRICS.wakes.add(1, &[KeyValue::new("result", result)]);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cluster::{front, tests::relays};
    use crate::sessions::tests::session;
    use crate::store::tests::bundle;
    use clos_proto::{Recipient, ServerMsg};
    use p256::ecdsa::signature::Verifier;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    fn bytes(text: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(text).unwrap()
    }

    pub fn address(url: &str) -> WakeAddress {
        let key = "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
        WakeAddress {
            url: url.into(),
            key: WakeKey(bytes(key).try_into().unwrap()),
            auth: bytes("BTBZMqHH6r4Tts7J_aSIgg").try_into().unwrap(),
        }
    }

    fn waker(services: &[&str]) -> Waker {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let c = config::Wake {
            enabled: true,
            services: services.iter().map(ToString::to_string).collect(),
        };
        Waker::new(&c, &[7; 32]).unwrap()
    }

    #[test]
    fn it_seals_as_the_standard_does() {
        // RFC 8291, section 5
        let mine = bytes("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw");
        let mine = PrivateKey::from_private_key(&ECDH_P256, &mine).unwrap();
        let salt = bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let text = b"When I grow up, I want to be a watermelon";
        let sealed = sealed(&address(""), text, &mine, salt).unwrap();
        let expected = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN";
        assert_eq!(URL_SAFE_NO_PAD.encode(sealed), expected);
    }

    #[test]
    fn only_the_services_allowed_are_asked() {
        let mut w = waker(&["push.apple.com", "ntfy.sh"]);
        w.on.as_mut().unwrap().plain = false;
        let takes = |url: &str| w.takes(&address(url));
        assert!(takes("https://web.push.apple.com/x"));
        assert!(takes("https://ntfy.sh/up?x=1"));
        for bad in [
            "http://ntfy.sh/x",
            "https://ntfy.sh:8443/x",
            "https://me@ntfy.sh/x",
            "https://:me@ntfy.sh/x",
            "https://notntfy.sh/x",
            "https://ntfy.sh.example.org/x",
            "https://127.0.0.1/x",
            "ntfy.sh",
            "",
        ] {
            assert!(!takes(bad), "{bad}");
        }
        let long = |n| format!("https://ntfy.sh/{}", "x".repeat(n - 16));
        assert!(takes(&long(MAX_WAKE_URL)));
        assert!(!takes(&long(MAX_WAKE_URL + 1)));
        let mut other = address("https://ntfy.sh/x");
        other.key.0[0] = 2;
        assert!(!w.takes(&other), "not a whole point");
        let off = config::Wake {
            enabled: false,
            services: vec!["ntfy.sh".into()],
        };
        let off = Waker::new(&off, &[7; 32]).unwrap();
        assert_eq!(off.key(), None);
        assert!(!off.takes(&address("https://ntfy.sh/x")));
    }

    #[test]
    fn its_signature_says_who_asks_and_until_when() {
        let w = waker(&[]);
        let service = w.on.as_ref().unwrap();
        let url = Url::parse("https://ntfy.sh/up/secret").unwrap();
        let signed = service.signature(&url, 5_000_999);
        let (token, key) = signed
            .strip_prefix("vapid t=")
            .unwrap()
            .split_once(", k=")
            .unwrap();
        let key = bytes(key);
        assert_eq!(w.key(), Some(WakeKey(key.clone().try_into().unwrap())));
        let (text, sig) = token.rsplit_once('.').unwrap();
        let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&key).unwrap();
        let sig = Signature::from_slice(&bytes(sig)).unwrap();
        key.verify(text.as_bytes(), &sig).unwrap();
        let (head, claims) = text.split_once('.').unwrap();
        assert_eq!(bytes(head), br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims: serde_json::Value = serde_json::from_slice(&bytes(claims)).unwrap();
        assert_eq!(claims["aud"], "https://ntfy.sh");
        assert_eq!(claims["exp"], 5000 + 12 * 3600);
        assert_eq!(claims["sub"], CONTACT);
    }

    #[tokio::test(start_paused = true)]
    async fn a_flood_does_not_wake_as_often() {
        let w = waker(&[]);
        let service = w.on.as_ref().unwrap();
        for _ in 0..6 {
            assert!(service.pace(&[1; 32]));
        }
        assert!(!service.pace(&[1; 32]));
        assert!(service.pace(&[2; 32]), "each their own");
        tokio::time::advance(Duration::from_secs(20)).await;
        assert!(service.pace(&[1; 32]));
        assert!(!service.pace(&[1; 32]));
        // those counted are forgotten once they are quiet
        let who = |n: usize| {
            let mut id = [3; 32];
            id[..8].copy_from_slice(&n.to_be_bytes());
            id
        };
        let mut counted = 0;
        while counted < COUNTED && service.pace(&who(counted)) {
            counted += 1;
        }
        assert_eq!(counted, COUNTED - 1, "with the first one");
        assert!(service.pace(&who(0)), "one already counted");
        tokio::time::advance(Duration::from_secs(120)).await;
        assert!(service.pace(&who(COUNTED)));
        assert_eq!(service.paces.lock().len(), 1);
    }

    /// A push service that gives the same answer to all; what it is asked.
    pub async fn service(status: &'static str) -> (String, UnboundedReceiver<Vec<u8>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/device", listener.local_addr().unwrap());
        let (tx, rx) = unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut request = Vec::new();
                // the content ends with the tag of 2 bytes sealed
                let whole = |r: &[u8]| {
                    let end = r.windows(4).position(|w| w == b"\r\n\r\n");
                    end.is_some_and(|end| r.len() == end + 4 + 86 + 2 + 16)
                };
                while !whole(&request) && s.read_buf(&mut request).await.unwrap() > 0 {}
                let _ = tx.send(request);
                let answer =
                    format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        (url, rx)
    }

    /// For what must come, on a slow machine too.
    pub async fn asked_at_last(rx: &mut UnboundedReceiver<Vec<u8>>) -> String {
        let asked = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await;
        let asked = asked.expect("nobody was woken").unwrap();
        String::from_utf8_lossy(&asked).to_ascii_lowercase()
    }

    pub async fn asked_soon(rx: &mut UnboundedReceiver<Vec<u8>>) -> Option<String> {
        let asked = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await;
        asked
            .ok()
            .flatten()
            .map(|r| String::from_utf8_lossy(&r).to_ascii_lowercase())
    }

    #[tokio::test]
    async fn who_is_away_is_woken_once_by_contacts() {
        for alone in [true, false] {
            let relays = relays(if alone { 1 } else { 3 }).await;
            let here = &relays[0].shared;
            let (url, mut asked) = service("201 Created").await;
            let (s, mut out) = session(100, !alone);
            let who = s.identity;
            let mut b = bundle(1, now_millis());
            b.wake = Some(Box::new(address(&url)));
            front::publish(here, who, b).await;
            let send = async |pass, wake| {
                let to = vec![Recipient {
                    pass,
                    wake,
                    ..who.into()
                }];
                front::send(here, to, vec![1].into()).await.unwrap();
            };
            let pass = Some([1; 16]);
            send(pass, true).await;
            let request = asked_at_last(&mut asked).await;
            for header in [
                "post /device ",
                "\r\nttl: 86400\r\n",
                "\r\nurgency: high\r\n",
                "\r\ntopic: clos\r\n",
                "\r\ncontent-encoding: aes128gcm\r\n",
                "\r\nauthorization: vapid t=",
            ] {
                assert!(request.contains(header), "{header} in {request}");
            }
            assert_eq!(asked_soon(&mut asked).await, None, "by one relay only");
            send(pass, false).await;
            send(None, true).await;
            send(Some([2; 16]), true).await;
            assert_eq!(asked_soon(&mut asked).await, None);

            // there: the message is sent, and nobody is woken until the
            // connection turns out to be dead
            let waiting = front::sign_in(here, &s).await.pending;
            here.sessions.open(&s);
            assert_eq!(waiting.len(), if alone { 4 } else { 8 });
            send(pass, true).await;
            assert_eq!(asked_soon(&mut asked).await, None);
            front::sign_out(here, &s);
            asked_at_last(&mut asked).await;
            // one that it has read
            front::sign_in(here, &s).await;
            here.sessions.open(&s);
            s.catch_up(Vec::new()).await.unwrap();
            send(pass, true).await;
            let mut read = Vec::new();
            while let Ok(m) = out.try_recv() {
                if let ServerMsg::Deliver { id, .. } = m {
                    read.push(id);
                }
            }
            assert!(!read.is_empty());
            front::acknowledged(here, &s, read);
            front::sign_out(here, &s);
            assert_eq!(asked_soon(&mut asked).await, None);
            // nor for one that is not worth it
            front::sign_in(here, &s).await;
            here.sessions.open(&s);
            s.catch_up(Vec::new()).await.unwrap();
            send(pass, false).await;
            front::sign_out(here, &s);
            assert_eq!(asked_soon(&mut asked).await, None);
        }
    }

    /// More than are asked for at once. Those stay fewer here than the 200
    /// connections that Windows lets wait for a program: it refuses the others,
    /// and a wake refused is not tried again.
    #[tokio::test]
    async fn everyone_in_a_large_group_is_woken() {
        let relays = relays(1).await;
        let here = &relays[0].shared;
        let (url, mut asked) = service("201 Created").await;
        let all: Vec<IdentityKey> = (0..AT_ONCE + 50).map(|_| random()).collect();
        for who in &all {
            let mut b = bundle(1, 0);
            b.wake = Some(Box::new(address(&url)));
            front::publish(here, *who, b).await;
        }
        for who in &all {
            wake(here, *who);
        }
        for _ in &all {
            asked_at_last(&mut asked).await;
        }
    }

    #[tokio::test]
    async fn the_answer_says_what_became_of_it() {
        let w = waker(&["127.0.0.1"]);
        for (status, became) in [
            ("201 Created", Asked::Woken),
            ("410 Gone", Asked::Gone),
            ("429 Too Many Requests", Asked::Failed),
        ] {
            let (url, _asked) = service(status).await;
            let answer = w.on.as_ref().unwrap().ask(&address(&url)).await;
            assert_eq!(answer.unwrap(), became, "{status}");
        }
    }

    #[tokio::test]
    async fn an_address_of_nobody_is_forgotten() {
        let relays = relays(1).await;
        let here = &relays[0].shared;
        for (status, kept) in [
            ("410 Gone", false),
            ("404 Not Found", false),
            ("500 Internal Server Error", true),
            ("302 Found", true),
        ] {
            let (url, mut asked) = service(status).await;
            let who: IdentityKey = random();
            let mut b = bundle(1, now_millis());
            b.wake = Some(Box::new(address(&url)));
            front::publish(here, who, b).await;
            wake(here, who);
            asked_at_last(&mut asked).await;
            let mut now = None;
            for _ in 0..50 {
                now = here
                    .store
                    .with(&who, move |st| st.wake_address(&who))
                    .await
                    .unwrap();
                if now.is_some() == kept {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(now, kept.then(|| address(&url)), "{status}");
            let still = here.store.with(&who, move |st| st.has_bundle(&who)).await;
            assert_eq!(still, Ok(true));
        }
    }
}
