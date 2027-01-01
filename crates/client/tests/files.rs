//! Files and images end to end: a real relay with a data directory and
//! headless clients over loopback QUIC. Covers 1:1 and group attachments,
//! multi-chunk files, progress reports, the client cache across a restart,
//! blobs that survive a relay restart, the size limit, and voice messages.

use hearth_client::*;
use std::path::PathBuf;
use std::time::Duration;

struct Peer {
    h: ClientHandle,
}

fn tmp(what: &str) -> PathBuf {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    );
    std::env::temp_dir().join(format!("hearth-files-{what}-{:x}", h.finish()))
}

fn start(server: &str, dir: PathBuf) -> Peer {
    let h = start_in_runtime(ClientConfig {
        server: Some(server.into()),
        data_dir: dir,
        passphrase: None,
        audio: false,
    })
    .unwrap();
    Peer { h }
}

async fn wait<T>(p: &Peer, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            let e = p.h.events.recv().await.expect("event channel closed");
            if let Some(t) = f(&e) {
                return t;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

async fn connected(p: &Peer) {
    wait(p, "connection", |e| {
        matches!(e, Event::Connection(ConnState::Connected { .. })).then_some(())
    })
    .await;
}

/// The next incoming message with an attachment named `name`.
async fn attachment(p: &Peer, name: &str) -> MessageView {
    wait(p, name, |e| match e {
        Event::Message(m)
            if !m.outgoing && m.attachment.as_ref().is_some_and(|a| a.name == name) =>
        {
            Some(m.clone())
        }
        _ => None,
    })
    .await
}

/// Fetch a message's file; also returns the largest progress report seen.
async fn fetch(p: &Peer, m: &MessageView) -> (Vec<u8>, u64) {
    p.h.send(Command::FetchFile {
        conv: m.conv,
        id: m.id,
    });
    let mut progress = 0;
    let data = wait(p, "file", |e| match e {
        Event::File { id, data, .. } if *id == m.id => Some(data.clone()),
        Event::FileFailed { id, reason, .. } if *id == m.id => panic!("fetch failed: {reason}"),
        Event::Transfer {
            id, done, total, ..
        } if *id == m.id => {
            assert!(done <= total);
            progress = progress.max(*done);
            None
        }
        _ => None,
    })
    .await;
    (data.to_vec(), progress)
}

async fn sent(p: &Peer, conv: ConvId) {
    wait(p, "sent", |e| match e {
        Event::MessageStatus {
            conv: c,
            status: MessageStatus::Sent,
            ..
        } if *c == conv => Some(()),
        Event::MessageStatus {
            status: MessageStatus::Failed,
            ..
        } => panic!("upload failed"),
        _ => None,
    })
    .await;
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[1] ^ seed)
        .collect()
}

/// A valid 2x3 PNG (one gray pixel per byte, unfiltered rows).
fn png() -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    }
    fn crc32(d: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in d {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &[0, 0, 0, 2, 0, 0, 0, 3, 8, 0, 0, 0, 0]);
    // stored (uncompressed) deflate block of the 3 rows: filter byte + 2 pixels
    let raw = [0u8, 10, 20, 0, 30, 40, 0, 50, 60];
    let mut z = vec![0x78, 0x01, 1, raw.len() as u8, 0, !(raw.len() as u8), 0xff];
    z.extend_from_slice(&raw);
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_end_to_end() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("hearth=info")
        .with_test_writer()
        .try_init();
    let relay_dir = tmp("relay");
    let config = |listen| hearth_server::Config {
        listen,
        data: Some(relay_dir.clone()),
        ..Default::default()
    };
    let server = hearth_server::start(config("127.0.0.1:0".parse().unwrap()))
        .await
        .unwrap();
    let listen = server.addr;
    let addr = listen.to_string();

    let (a_dir, b_dir, c_dir) = (tmp("a"), tmp("b"), tmp("c"));
    let a = start(&addr, a_dir.clone());
    let b = start(&addr, b_dir.clone());
    let c = start(&addr, c_dir.clone());
    for p in [&a, &b, &c] {
        connected(p).await;
    }
    let ab = ConvId::Direct(b.h.me);
    a.h.send(Command::AddContact {
        id: b.h.me,
        name: "Bob".into(),
    });
    b.h.send(Command::AddContact {
        id: a.h.me,
        name: "Alice".into(),
    });

    // ---- 1:1: a multi-chunk file (5 chunks, the last one partial)
    let doc = pattern(300_000, 1);
    a.h.send(Command::SendFile {
        conv: ab,
        channel: None,
        name: "../reports/q3.pdf".into(),
        data: doc.clone(),
        caption: "the report".into(),
        reply: None,
        original: false,
    });
    let mine = wait(&a, "own message", |e| match e {
        Event::Message(m) if m.outgoing && m.attachment.is_some() => Some(m.clone()),
        _ => None,
    })
    .await;
    assert_eq!(mine.status, MessageStatus::Pending);
    sent(&a, ab).await;
    let m = attachment(&b, "q3.pdf").await;
    assert_eq!(m.body, "the report");
    let att = m.attachment.clone().unwrap();
    assert_eq!(
        (att.mime.as_str(), att.size, att.dims),
        ("application/pdf", 300_000, None)
    );
    let (data, progress) = fetch(&b, &m).await;
    assert_eq!(data, doc);
    assert_eq!(progress, 300_000, "progress reaches the total");
    // the sender opens its own file without downloading it
    let (data, _) = fetch(&a, &mine).await;
    assert_eq!(data, doc);

    // ---- 1:1: an image, the other way
    let image = png();
    b.h.send(Command::SendFile {
        conv: ConvId::Direct(a.h.me),
        channel: None,
        name: "dot.png".into(),
        data: image.clone(),
        caption: String::new(),
        reply: None,
        original: false,
    });
    let m = attachment(&a, "dot.png").await;
    let att = m.attachment.clone().unwrap();
    assert_eq!((att.mime.as_str(), att.dims), ("image/png", Some((2, 3))));
    assert!(att.is_image());
    assert_eq!(fetch(&a, &m).await.0, image);

    // ---- group: everyone can open it
    a.h.send(Command::AddContact {
        id: c.h.me,
        name: "Carol".into(),
    });
    a.h.send(Command::CreateGroup {
        name: "Team".into(),
        members: vec![b.h.me, c.h.me],
    });
    let g = wait(&c, "group invite", |e| match e {
        Event::Group(g) if g.name == "Team" => Some(g.id),
        _ => None,
    })
    .await;
    wait(&b, "group invite", |e| {
        matches!(e, Event::Group(gv) if gv.id == g).then_some(())
    })
    .await;
    let big = pattern(1_000_000, 7);
    a.h.send(Command::SendFile {
        conv: ConvId::Group(g),
        channel: None,
        name: "video.bin".into(),
        data: big.clone(),
        caption: "for the team".into(),
        reply: None,
        original: false,
    });
    let mb = attachment(&b, "video.bin").await;
    let mc = attachment(&c, "video.bin").await;
    assert_eq!(mc.channel.as_deref(), Some("general"));
    assert_eq!(fetch(&b, &mb).await.0, big);

    // ---- the relay restarts: stored blobs are still there
    server.shutdown().await;
    let server = hearth_server::start(config(listen)).await.unwrap();
    for p in [&a, &b, &c] {
        connected(p).await;
    }
    assert_eq!(fetch(&c, &mc).await.0, big);

    // ---- the client restarts: the file opens from its own cache
    let b = tokio::task::spawn_blocking(move || b.h.stop(Duration::from_secs(20)));
    assert!(b.await.unwrap(), "saved, and the profile let go");
    let b = start(&addr, b_dir.clone());
    let snap = wait(&b, "snapshot", |e| match e {
        Event::Ready(s) => Some(s.clone()),
        _ => None,
    })
    .await;
    let restored = snap
        .history
        .iter()
        .find(|(c, _)| *c == ConvId::Direct(a.h.me))
        .expect("conversation restored")
        .1
        .iter()
        .find(|x| x.attachment.as_ref().is_some_and(|a| a.name == "q3.pdf"))
        .cloned()
        .expect("attachment kept in the history");
    assert_eq!(restored.attachment.as_ref().unwrap().size, 300_000);
    let cached = std::fs::read_dir(b_dir.join("files")).unwrap().count();
    assert!(cached >= 2, "files cached on disk: {cached}");
    // no network needed: stop the relay first
    server.shutdown().await;
    assert_eq!(fetch(&b, &restored).await.0, doc);

    // ---- too large: refused before anything is sent
    a.h.send(Command::SendFile {
        conv: ab,
        channel: None,
        name: "huge".into(),
        data: vec![0; MAX_IN_MEMORY as usize + 1],
        caption: String::new(),
        reply: None,
        original: false,
    });
    wait(&a, "size error", |e| match e {
        Event::Error(s) if s.to_string().contains("too large") => Some(()),
        _ => None,
    })
    .await;

    for p in [&a, &b, &c] {
        p.h.send(Command::Shutdown);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for d in [relay_dir, a_dir, b_dir, c_dir] {
        std::fs::remove_dir_all(d).ok();
    }
}

/// Voice messages: the length travels with the file, the file decodes to
/// it, and a client without sound devices says so instead of hanging.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn voice_messages_end_to_end() {
    use hearth_voice::note;
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let addr = server.addr.to_string();
    let (a, b) = (start(&addr, tmp("va")), start(&addr, tmp("vb")));
    connected(&a).await;
    connected(&b).await;
    for (p, q) in [(&a, &b), (&b, &a)] {
        p.h.send(Command::AddContact {
            id: q.h.me,
            name: "Friend".into(),
        });
    }

    // 1.5 s of a 440 Hz tone, as the recorder makes it
    let mut enc = note::NoteEncoder::new().unwrap();
    let tone: Vec<f32> = (0..72_000)
        .map(|i| 0.3 * (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin())
        .collect();
    enc.push(&tone).unwrap();
    let ms = enc.duration_ms();
    let file = enc.finish().unwrap();
    assert_eq!(ms, 1500);

    a.h.send(Command::SendVoice {
        conv: ConvId::Direct(b.h.me),
        channel: None,
        data: file.clone(),
        duration_ms: ms,
    });
    let m = attachment(&b, "Voice message.ogg").await;
    let att = m.attachment.clone().unwrap();
    assert!(att.is_voice());
    assert_eq!(
        (att.mime.as_str(), att.duration_ms, att.size),
        (note::MIME, Some(1500), file.len() as u64)
    );
    assert!(m.body.is_empty());

    // it arrives whole and decodes to its length
    let (data, _) = fetch(&b, &m).await;
    assert_eq!(data, file);
    assert_eq!(note::decode(&data).unwrap().len(), 72_000);

    // a message that is not there ends at once
    let missing = MsgId::default();
    b.h.send(Command::PlayVoice {
        conv: m.conv,
        id: missing,
    });
    wait(&b, "missing message", |e| {
        matches!(e, Event::Playing(None)).then_some(())
    })
    .await;
    wait(&b, "missing file", |e| {
        matches!(e, Event::FileFailed { id, .. } if *id == missing).then_some(())
    })
    .await;

    // played, now that it is here: the missing sound devices end it
    b.h.send(Command::PlayVoice {
        conv: m.conv,
        id: m.id,
    });
    let mut error = None;
    wait(&b, "playback end", |e| match e {
        Event::Error(s) => {
            error = Some(s.clone());
            None
        }
        Event::Playing(None) => Some(()),
        _ => None,
    })
    .await;
    // the error follows Playing(None) or precedes it
    let error = match error {
        Some(e) => e,
        None => {
            wait(&b, "error", |e| match e {
                Event::Error(s) => Some(s.clone()),
                _ => None,
            })
            .await
        }
    };
    assert!(error.to_string().contains("sound devices"), "{error}");

    // no recording without a microphone
    b.h.send(Command::RecordVoice {
        conv: m.conv,
        channel: None,
    });
    let error = wait(&b, "record error", |e| match e {
        Event::Error(s) => Some(s.clone()),
        _ => None,
    })
    .await;
    assert!(error.to_string().contains("sound devices"), "{error}");
}

async fn failed(p: &Peer) -> String {
    wait(p, "a failure", |e| match e {
        Event::FileFailed { reason, .. } => Some(reason.to_string()),
        _ => None,
    })
    .await
}

/// How far a transfer is, once past `min` bytes.
async fn past(p: &Peer, min: u64) -> u64 {
    wait(p, "progress", |e| match e {
        Event::Transfer { done, .. } if *done > min => Some(*done),
        _ => None,
    })
    .await
}

/// From disk to disk, with a restart in the middle on both sides. Neither
/// starts over: what they did before, a part of 64 MiB, is not done again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_large_file_survives_a_restart_on_both_sides() {
    let relay_dir = tmp("large-relay");
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        data: Some(relay_dir.clone()),
        // slow enough to be stopped on the way
        files: hearth_server::config::Files {
            rate: 12 << 20,
            ..hearth_server::Config::default().files
        },
        ..Default::default()
    })
    .await
    .unwrap();
    let addr = server.addr.to_string();
    let (a_dir, b_dir) = (tmp("large-a"), tmp("large-b"));
    let mut a = start(&addr, a_dir.clone());
    let mut b = start(&addr, b_dir.clone());
    for p in [&a, &b] {
        connected(p).await;
    }
    for (p, q) in [(&a, &b), (&b, &a)] {
        p.h.send(Command::AddContact {
            id: q.h.me,
            name: "x".into(),
        });
    }
    let part = 1024 * (64 * 1024 - 16);
    let data = pattern(part as usize + (60 << 20), 3);
    let files = tmp("large-files");
    std::fs::create_dir_all(&files).unwrap();
    let (from, to) = (files.join("film.mkv"), files.join("saved.mkv"));
    std::fs::write(&from, &data).unwrap();
    let conv = ConvId::Direct(b.h.me);
    a.h.send(Command::SendPaths {
        conv,
        channel: None,
        paths: vec![files.clone(), from.clone()],
        caption: String::new(),
        reply: None,
        original: false,
    });
    let not_a_file = wait(&a, "an error", |e| match e {
        Event::Error(e) => Some(e.to_string()),
        _ => None,
    });
    assert!(not_a_file.await.contains("not a file"));
    past(&a, part + (2 << 20)).await;
    restart(&mut a, &addr, &a_dir).await;
    assert!(past(&a, 0).await > part, "the first part went once");
    sent(&a, conv).await;

    let m = attachment(&b, "film.mkv").await;
    let (from_a, id) = (ConvId::Direct(a.h.me), m.id);
    let save = |to: &PathBuf| Command::SaveFile {
        conv: from_a,
        id,
        to: to.clone(),
        anyway: false,
    };
    b.h.send(save(&to));
    past(&b, part + (2 << 20)).await;
    restart(&mut b, &addr, &b_dir).await;
    assert!(past(&b, 0).await > part, "the first part came once");
    let saved = |e: &Event| matches!(e, Event::FileSaved { .. }).then_some(());
    wait(&b, "saved", saved).await;
    assert!(std::fs::read(&to).unwrap() == data);

    // stopped by the user: nothing is left of it
    b.h.send(save(&files.join("other.mkv")));
    past(&b, 1 << 20).await;
    b.h.send(Command::CancelFile { conv: from_a, id });
    assert_eq!(failed(&b).await, "Cancelled.");
    let names = || {
        let mut names: Vec<_> = std::fs::read_dir(&files)
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let gone = async {
        while names() != ["film.mkv", "saved.mkv"] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let gone = tokio::time::timeout(Duration::from_secs(10), gone).await;
    assert!(gone.is_ok(), "{:?}", names());
    server.shutdown().await;
    for p in [&a, &b] {
        p.h.send(Command::Shutdown);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for d in [relay_dir, a_dir, b_dir, files] {
        std::fs::remove_dir_all(d).ok();
    }
}

async fn restart(p: &mut Peer, addr: &str, dir: &std::path::Path) {
    p.h.send(Command::Shutdown);
    while p.h.events.recv().await.is_ok() {}
    *p = start(addr, dir.into());
}

/// The relay says how large files may be, and the user can change their mind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_relay_sets_the_largest_file() {
    let mut config = hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    config.files.max_size = 40_000_000;
    let server = hearth_server::start(config).await.unwrap();
    let dir = tmp("max");
    let a = start(&server.addr.to_string(), dir.clone());
    let max = wait(&a, "the limit", |e| match e {
        Event::MaxFile(max) => Some(*max),
        _ => None,
    });
    assert_eq!(max.await, 40_000_000);
    let (id, name) = ([7; 32], "Bob".into());
    a.h.send(Command::AddContact { id, name });
    let send = |size: u64| {
        let path = std::env::temp_dir().join(format!("hearth-max-{size}.bin"));
        std::fs::File::create(&path).unwrap().set_len(size).unwrap();
        a.h.send(Command::SendPaths {
            conv: ConvId::Direct(id),
            channel: None,
            paths: vec![path.clone()],
            caption: String::new(),
            reply: None,
            original: false,
        });
        path
    };
    let large = send(40_000_001);
    let error = wait(&a, "an error", |e| match e {
        Event::Error(e) => Some(e.to_string()),
        _ => None,
    });
    let error = error.await;
    assert!(error.contains("too large (at most 40 MB)"), "{error}");
    let fits = send(40_000_000);
    let shown = wait(&a, "the message", |e| match e {
        Event::Message(m) => Some(m.id),
        _ => None,
    });
    let message = shown.await;
    a.h.send(Command::CancelFile {
        conv: ConvId::Direct(id),
        id: message,
    });
    assert_eq!(failed(&a).await, "Cancelled.");
    a.h.send(Command::Shutdown);
    server.shutdown().await;
    for f in [large, fits] {
        std::fs::remove_file(f).unwrap();
    }
    std::fs::remove_dir_all(dir).ok();
}
