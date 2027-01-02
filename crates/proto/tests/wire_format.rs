//! Wire-format regression tests: every message, as bytes, pinned in
//! `tests/golden/wire.txt`. A change to a message's encoding breaks clients
//! and relays of other versions, so it must be deliberate: bump
//! `PROTOCOL_VERSION` (or add variants at the end of an enum only), then
//! re-record with `CLOS_BLESS=1 cargo test -p clos-proto --test wire_format`.

use clos_proto::media::{MediaHeader, MediaKind, Version, stamp, unstamp};
use clos_proto::*;
use std::fmt::Write;

fn key(b: u8) -> [u8; 32] {
    std::array::from_fn(|i| b.wrapping_add(i as u8))
}

fn sig(b: u8) -> [u8; 64] {
    std::array::from_fn(|i| b.wrapping_mul(3).wrapping_add(i as u8))
}

fn public(b: u8) -> PublicKey {
    PublicKey {
        ed: key(b),
        dsa: std::array::from_fn(|i| b.wrapping_add((i % 251) as u8)),
        owner: key(b + 1),
    }
}

fn hybrid(b: u8) -> Signature {
    Signature(std::array::from_fn(|i| b.wrapping_add((i % 253) as u8)))
}

fn kem(b: u8) -> [u8; KEM_PUBLIC] {
    std::array::from_fn(|i| b.wrapping_add((i % 251) as u8))
}

fn wake_address() -> WakeAddress {
    WakeAddress {
        url: "https://push.example.org/x".into(),
        key: WakeKey(std::array::from_fn(|i| 4 + i as u8)),
        auth: [9; 16],
    }
}

fn token() -> Token {
    Token {
        nonce: [0xB2; 32],
        mac: [0xB3; 32],
    }
}

fn bundle() -> PrekeyBundle {
    PrekeyBundle {
        key: public(1),
        signed_prekey: SignedPrekey {
            id: 7,
            key: key(4),
            kem: kem(8),
            sig: hybrid(5),
        },
        one_time: Some(OneTimePrekey {
            id: 300,
            key: key(6),
        }),
    }
}

fn client_messages() -> Vec<(&'static str, ClientMsg)> {
    vec![
        (
            "client.hello",
            ClientMsg::Hello {
                version: PROTOCOL_VERSION,
                key: Box::new(public(1)),
                sig: Box::new(hybrid(2)),
            },
        ),
        (
            "client.publish_bundle",
            ClientMsg::PublishBundle {
                key: Box::new(public(2)),
                signed_prekey: Box::new(SignedPrekey {
                    id: 1,
                    key: key(4),
                    kem: kem(8),
                    sig: hybrid(5),
                }),
                pass: [0xE1; 16],
                wake: Some(Box::new(wake_address())),
            },
        ),
        (
            "client.upload_one_time",
            ClientMsg::UploadOneTime {
                keys: vec![
                    OneTimePrekey { id: 1, key: key(6) },
                    OneTimePrekey {
                        id: 70000,
                        key: key(7),
                    },
                ],
            },
        ),
        (
            "client.fetch_bundle",
            ClientMsg::FetchBundle {
                req: 42,
                identity: key(8),
            },
        ),
        (
            "client.send",
            ClientMsg::Send {
                req: 43,
                to: vec![
                    Recipient {
                        who: key(9),
                        pass: Some([0xE2; 16]),
                        wake: true,
                        tag: [0xE3; 16],
                    },
                    key(10).into(),
                ],
                payload: b"opaque ciphertext".to_vec(),
            },
        ),
        (
            "client.ack",
            ClientMsg::Ack {
                ids: vec![1, 128, u64::MAX],
            },
        ),
        (
            "client.join_room",
            ClientMsg::JoinRoom {
                room: [0xAB; 16],
                member: key(0xC1),
                seat: [0xC2; 16],
            },
        ),
        ("client.leave_room", ClientMsg::LeaveRoom),
        ("client.watch_videos", ClientMsg::WatchVideos(false)),
        (
            "client.video_sizes",
            ClientMsg::VideoSizes(vec![(key(0xC3), 96), (key(0xC4), 0)]),
        ),
        (
            "client.ping",
            ClientMsg::Ping {
                t: 1_766_000_000_000,
            },
        ),
        ("client.challenge", ClientMsg::Challenge),
        (
            "client.web_hello.hashes",
            ClientMsg::WebHello {
                version: PROTOCOL_VERSION,
                key: Box::new(public(11)),
                binding: WebBinding::CertHashes(vec![key(12), key(13)]),
                sig: Box::new(hybrid(14)),
            },
        ),
        (
            "client.web_hello.host",
            ClientMsg::WebHello {
                version: PROTOCOL_VERSION,
                key: Box::new(public(11)),
                binding: WebBinding::Host("relay.example.org".into()),
                sig: Box::new(hybrid(14)),
            },
        ),
        (
            "client.downlink_budget",
            ClientMsg::DownlinkBudget { bps: 52_600 },
        ),
        (
            "client.blob_create",
            ClientMsg::BlobCreate {
                req: 20,
                size: 200_000,
                tokens: vec![Token {
                    nonce: [0xB2; 32],
                    mac: [0xB3; 32],
                }],
            },
        ),
        (
            "client.blob_put",
            ClientMsg::BlobPut {
                req: 21,
                blob: [0xB1; 16],
                index: 3,
                data: vec![0xDA; 5],
            },
        ),
        (
            "client.blob_get",
            ClientMsg::BlobGet {
                req: 22,
                blob: [0xB1; 16],
                index: 3,
            },
        ),
        (
            "client.anonymous",
            ClientMsg::Anonymous {
                version: PROTOCOL_VERSION,
                entry: Some(token()),
            },
        ),
        (
            "client.get_tokens",
            ClientMsg::GetTokens {
                req: 23,
                blinded: vec![[0xB4; 32]],
            },
        ),
        ("client.get_token_key", ClientMsg::GetTokenKey { req: 24 }),
        (
            "client.put_record",
            ClientMsg::PutRecord {
                req: 25,
                record: Box::new(Record {
                    writer: key(0xD2),
                    version: 300,
                    data: vec![0xD3; 5],
                    sig: sig(0xD4),
                }),
                token: Some(Token {
                    nonce: [0xB2; 32],
                    mac: [0xB3; 32],
                }),
            },
        ),
        (
            "client.get_record",
            ClientMsg::GetRecord {
                req: 26,
                slot: key(0xD1),
            },
        ),
        (
            "client.signal",
            ClientMsg::Signal {
                to: vec![Recipient {
                    who: key(9),
                    pass: Some([0xE2; 16]),
                    wake: false,
                    tag: [0xE3; 16],
                }],
                payload: b"online".to_vec(),
            },
        ),
        ("client.enter", ClientMsg::Enter { token: token() }),
        (
            "client.get_entries",
            ClientMsg::GetEntries {
                req: 27,
                blinded: vec![[0xB4; 32]],
            },
        ),
        (
            "client.ask_to_join",
            ClientMsg::AskToJoin {
                name: "Zoé".into(),
                note: "from the chess club".into(),
            },
        ),
        ("client.vouched", ClientMsg::Vouched { ticket: key(0xD5) }),
        (
            "client.my_devices",
            ClientMsg::MyDevices {
                devices: vec![key(0xD6)],
                ticket: Some(key(0xD7)),
            },
        ),
        (
            "client.get_members",
            ClientMsg::GetMembers {
                req: 28,
                after: Some(key(0xD8)),
            },
        ),
        (
            "client.decide",
            ClientMsg::Decide {
                req: 29,
                who: key(0xD9),
                what: Decision::Operator,
            },
        ),
        ("client.refuse_all", ClientMsg::RefuseAll { req: 30 }),
        (
            "client.send_again",
            ClientMsg::SendAgain {
                req: 44,
                list: 43,
                tags: vec![[0xE3; 16], [0; 16]],
                payload: b"opaque ciphertext".to_vec(),
            },
        ),
    ]
}

fn server_messages() -> Vec<(&'static str, ServerMsg)> {
    vec![
        (
            "server.welcome",
            ServerMsg::Welcome {
                one_time_remaining: 99,
                signed_prekey: Some([7; 32]),
                pass: Some([0xE1; 16]),
                max_file: 5_000_000_000,
                keep_messages: 2_592_000,
                keep_files: 2_592_000,
                name: "Chez Zoé".into(),
                wake_key: Some(WakeKey([4; 65])),
                wake: Some(Box::new(wake_address())),
                standing: Some(Standing::Operator),
            },
        ),
        (
            "server.bundle.some",
            ServerMsg::Bundle {
                req: 42,
                bundle: Some(Box::new(bundle())),
            },
        ),
        (
            "server.bundle.none",
            ServerMsg::Bundle {
                req: 42,
                bundle: None,
            },
        ),
        (
            "server.deliver",
            ServerMsg::Deliver {
                id: 12345,
                ts: 1_766_000_000_000,
                tag: [0xE3; 16],
                payload: vec![0, 1, 2, 255].into(),
            },
        ),
        (
            "server.sent",
            ServerMsg::Sent {
                req: 43,
                full: vec![key(20)],
            },
        ),
        (
            "server.error",
            ServerMsg::Error {
                req: 44,
                code: ErrorCode::RoomFull,
            },
        ),
        (
            "server.refused",
            ServerMsg::Refused {
                strangers: 300,
                others: 1,
            },
        ),
        (
            "server.error.network",
            ServerMsg::Error {
                req: 45,
                code: ErrorCode::NetworkLimit,
            },
        ),
        (
            "server.one_time_low",
            ServerMsg::OneTimeLow { remaining: 3 },
        ),
        (
            "server.room_peers",
            ServerMsg::RoomPeers {
                room: [0xCD; 16],
                peers: vec![key(16), key(17)],
            },
        ),
        (
            "server.pong",
            ServerMsg::Pong {
                t: 1_766_000_000_000,
            },
        ),
        ("server.replaced", ServerMsg::Replaced),
        ("server.challenge", ServerMsg::Challenge { nonce: key(18) }),
        (
            "server.web_certs",
            ServerMsg::WebCerts {
                hashes: vec![key(19)],
            },
        ),
        (
            "server.rate_cap",
            ServerMsg::RateCap {
                room: [0xEF; 16],
                bps: rate::MAX_WIRE,
                loss_pct: 21,
                light: Some(LightVoice {
                    bps: 20_000,
                    loss_pct: 30,
                }),
                video_bps: 1_250_000,
                light_video_bps: Some(150_000),
                one_video_bps: 900_000,
            },
        ),
        (
            "server.video_version",
            ServerMsg::VideoVersion {
                room: [0xEF; 16],
                light: vec![key(0xC5)],
            },
        ),
        ("server.unheard", ServerMsg::Unheard { room: [0xEE; 16] }),
        (
            "server.blob_created",
            ServerMsg::BlobCreated {
                req: 20,
                blob: [0xB1; 16],
            },
        ),
        ("server.blob_stored", ServerMsg::BlobStored { req: 21 }),
        (
            "server.blob_data",
            ServerMsg::BlobData {
                req: 22,
                data: vec![0xDA; 5],
            },
        ),
        (
            "server.error.quota",
            ServerMsg::Error {
                req: 20,
                code: ErrorCode::QuotaExceeded,
            },
        ),
        (
            "server.error.token",
            ServerMsg::Error {
                req: 20,
                code: ErrorCode::BadToken,
            },
        ),
        (
            "server.tokens",
            ServerMsg::Tokens {
                req: 23,
                evaluated: vec![[0xB5; 32]],
                proof: [0xB6; 64],
            },
        ),
        (
            "server.token_key",
            ServerMsg::TokenKey {
                req: 24,
                key: [0xB7; 32],
            },
        ),
        ("server.record_stored", ServerMsg::RecordStored { req: 25 }),
        (
            "server.record.some",
            ServerMsg::Record {
                req: 26,
                data: Some(vec![0xD3; 5]),
            },
        ),
        (
            "server.record.none",
            ServerMsg::Record {
                req: 26,
                data: None,
            },
        ),
        (
            "server.signal",
            ServerMsg::Signal {
                payload: vec![0, 1, 2, 255].into(),
            },
        ),
        (
            "server.health",
            ServerMsg::Health(Health {
                trouble: Some(Trouble::NotStoring),
                maintenance: Some(Maintenance {
                    start: 1_766_000_000_000,
                    end: 1_766_000_600_000,
                    note: "disk".into(),
                }),
            }),
        ),
        (
            "server.outside",
            ServerMsg::Outside {
                name: "Chez Zoé".into(),
                state: Outside::Waiting,
            },
        ),
        ("server.entry", ServerMsg::Entry { key: key(0xDA) }),
        (
            "server.members",
            ServerMsg::Members {
                req: 28,
                members: vec![MemberInfo {
                    id: key(0xDB),
                    name: "Zoé".into(),
                    note: "from the chess club".into(),
                    since: 1_700_000_000_000,
                    standing: Standing::Waiting,
                    devices: 2,
                }],
                more: true,
            },
        ),
        ("server.decided", ServerMsg::Decided { req: 29 }),
        ("server.asking", ServerMsg::Asking { waiting: 3 }),
    ]
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// Compare `lines` with the golden file, or rewrite it under `CLOS_BLESS`.
fn golden(file: &str, lines: &[(String, String)]) {
    let path = format!("{}/tests/golden/{file}", env!("CARGO_MANIFEST_DIR"));
    let text: String = lines.iter().map(|(n, v)| format!("{n} {v}\n")).collect();
    if std::env::var_os("CLOS_BLESS").is_some() {
        std::fs::write(&path, text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e} (record it with CLOS_BLESS=1)"));
    let want: Vec<&str> = want.lines().collect();
    let got: Vec<&str> = text.lines().collect();
    for (w, g) in want.iter().zip(&got) {
        assert_eq!(g, w, "wire format changed (see the module docs)");
    }
    assert_eq!(got.len(), want.len(), "golden entries added or removed");
}

#[test]
fn messages_encode_as_recorded() {
    let mut lines = Vec::new();
    for (name, m) in client_messages() {
        let b = encode(&m).unwrap();
        assert_eq!(decode::<ClientMsg>(&b).unwrap(), m, "{name}");
        lines.push((name.to_string(), hex(&b)));
    }
    for (name, m) in server_messages() {
        let b = encode(&m).unwrap();
        assert_eq!(decode::<ServerMsg>(&b).unwrap(), m, "{name}");
        lines.push((name.to_string(), hex(&b)));
    }
    golden("wire.txt", &lines);
}

/// Every variant is covered: a new one must be added above (and recorded).
#[test]
fn every_variant_is_recorded() {
    use std::collections::HashSet;
    let tag = |b: Vec<u8>| b[0];
    let c: HashSet<u8> = client_messages()
        .into_iter()
        .map(|(_, m)| tag(encode(&m).unwrap()))
        .collect();
    let s: HashSet<u8> = server_messages()
        .into_iter()
        .map(|(_, m)| tag(encode(&m).unwrap()))
        .collect();
    // postcard writes the variant index first; the next index must not decode
    assert_eq!(c.len(), 32);
    assert!(decode::<ClientMsg>(&[c.len() as u8]).is_err());
    assert_eq!(s.len(), 29);
    assert!(decode::<ServerMsg>(&[s.len() as u8]).is_err());
}

#[test]
fn media_and_framing_layouts_as_recorded() {
    let mut lines = Vec::new();
    let h = MediaHeader {
        kind: MediaKind::Voice,
        version: Version::Light,
        epoch: 0x0102_0304,
        sender: [20; 8],
        counter: 0x1122_3344_5566_7788,
    };
    let mut pkt = Vec::new();
    h.write(&mut pkt);
    pkt.extend_from_slice(&[0xEE; 16]);
    let (parsed, aad, body) = MediaHeader::parse(&pkt).unwrap();
    assert_eq!(parsed, h);
    assert_eq!(aad.len(), media::HEADER_LEN);
    assert_eq!(body, &[0xEE; 16]);
    lines.push(("media.packet".into(), hex(&pkt)));
    let record = Record {
        writer: key(0xD2),
        version: 300,
        data: vec![0xD3; 5],
        sig: sig(0xD4),
    };
    lines.push(("record.signed".into(), hex(&record.message())));
    let s = stamp(0xDEAD_BEEF, &pkt);
    assert_eq!(unstamp(&s), Some((0xDEAD_BEEF, &pkt[..])));
    lines.push(("media.stamped".into(), hex(&s)));
    lines.push((
        "web.auth_message.hashes".into(),
        hex(&web_auth_message(
            &key(21),
            &WebBinding::CertHashes(vec![key(22)]),
        )),
    ));
    lines.push((
        "web.auth_message.host".into(),
        hex(&web_auth_message(
            &key(21),
            &WebBinding::Host("relay.example.org".into()),
        )),
    ));
    // a control frame on the stream: u32 BE length, then the message
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let framed = rt.block_on(async {
        let mut out = Vec::new();
        frame::write_frame(&mut out, &ClientMsg::Ping { t: 1 })
            .await
            .unwrap();
        out
    });
    lines.push(("frame.ping".into(), hex(&framed)));
    lines.push((
        "constants".into(),
        format!(
            "proto={PROTOCOL_VERSION} media={:?} alpn={} {}",
            [
                MediaKind::Voice,
                MediaKind::Video,
                MediaKind::Control,
                MediaKind::Sound
            ]
            .map(|k| k as u8),
            String::from_utf8_lossy(ALPN),
            String::from_utf8_lossy(&TCP_ALPN.join(&b','))
        ),
    ));
    golden("layouts.txt", &lines);
}

/// TLS/TCP fallback records: `[kind u8][len u16 BE][payload]`.
#[cfg(feature = "tcp")]
#[test]
fn tcp_records_as_recorded() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let bytes = rt.block_on(async {
        let (a, mut b) = tokio::io::duplex(4096);
        let (session, mut send, _recv) = tcp::start(a, 8, std::time::Duration::from_secs(30));
        assert!(session.send_datagram(bytes::Bytes::from_static(b"dgram")));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        send.write_all(b"ctl").await.unwrap();
        send.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        session.close(0, b"");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let mut got = vec![0; 64];
        let n = b.read(&mut got).await.unwrap();
        got.truncate(n);
        got
    });
    golden("tcp.txt", &[("tcp.records".into(), hex(&bytes))]);
}
