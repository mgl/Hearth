//! Micro-benchmarks of what runs for every packet, message and file chunk:
//! encryption, framing, the jitter buffer. They count instructions under
//! Valgrind (Callgrind) instead of measuring time: a shared CI runner gives
//! the same count from run to run, so a change of a few percent shows.
//! `cargo bench --profile ci -p hearth-client --bench micro` (Linux, with
//! `valgrind` installed). `HEARTH_BENCH_DIR=<dir>` writes `<dir>/micro.json`
//! for `scripts/perf-report.cjs`.
//!
//! Valgrind shows programs a CPU with AES-NI and AVX2 but without SHA-NI,
//! VAES or AVX-512: compare the counts with each other, not with the speed of
//! a real machine.

use hearth_crypto::Identity;
use hearth_crypto::file::{CHUNK, FileCipher};
use hearth_crypto::media::{MediaReceiver, MediaSender, OwnKey};
use hearth_crypto::prims::{XKeyPair, random};
use hearth_crypto::ratchet::Ratchet;
use hearth_crypto::seal::SharedSeal;
use hearth_crypto::sender_key::{GroupKeyStore, OwnSenderKey, Tagged};
use hearth_crypto::session::SessionStore;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::frame::{read_frame, write_frame};
use hearth_proto::{PrekeyBundle, ServerMsg, record};
use hearth_voice::pipeline::{Mixer, VoiceEncoder, desktop_complexity};
use hearth_voice::{FRAME, RATE};
use std::hint::black_box;
use std::path::Path;
use std::process::Command;
use std::task::{Context, Poll, Waker};

/// Set for the copy of this program that runs under Valgrind.
const COUNTED: &str = "HEARTH_MICRO_COUNTED";

fn main() {
    if std::env::var_os(COUNTED).is_some() {
        encryption();
        framing();
        jitter_buffer();
    } else {
        count();
    }
}

/// Run this program again under Callgrind, which writes one file per call of
/// [`measured`], and report the instructions per operation.
fn count() {
    let dir = std::env::temp_dir().join(format!("hearth-micro-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out");
    let run = Command::new("valgrind")
        .args(["-q", "--tool=callgrind"])
        .args([
            "--toggle-collect=micro::measured",
            "--dump-after=micro::measured",
        ])
        .arg(format!("--callgrind-out-file={}", out.display()))
        .arg(std::env::current_exe().unwrap())
        .env(COUNTED, "1")
        .stderr(std::process::Stdio::inherit())
        .output()
        .expect("valgrind must be installed");
    assert!(
        run.status.success(),
        "failed under Valgrind: {}",
        run.status
    );

    let mut body = Vec::new();
    for (i, line) in String::from_utf8(run.stdout).unwrap().lines().enumerate() {
        let (case, times) = line.split_once(' ').unwrap();
        let dump = std::fs::read_to_string(dir.join(format!("out.{}", i + 1))).unwrap();
        let total: u64 = dump
            .lines()
            .find_map(|l| l.strip_prefix("totals: "))
            .and_then(|n| n.trim().parse().ok())
            .expect("a total in Callgrind's output");
        let each = total / times.parse::<u64>().unwrap();
        assert!(each > 0, "{case}: nothing was counted");
        println!("{case:<16} {each:>10} instructions");
        body.push(format!("\"{case}\":{{\"instructions\":{each}}}"));
    }
    std::fs::remove_dir_all(&dir).unwrap();
    if let Some(dir) = std::env::var_os("HEARTH_BENCH_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        let json = format!(
            "{{\"suite\":\"micro\",\"results\":{{\n{}\n}}}}\n",
            body.join(",\n")
        );
        std::fs::write(Path::new(&dir).join("micro.json"), json).unwrap();
    }
}

/// `times` runs of `op`, given the number of the run. A first run, not
/// counted, leaves out what is done only once (CPU detection, tables, seeds).
fn case(name: &str, times: usize, mut op: impl FnMut(usize)) {
    op(0);
    measured(&mut || (1..=times).for_each(&mut op));
    println!("{name} {times}");
}

/// What Callgrind counts; it finds the function by its name.
#[inline(never)]
fn measured(f: &mut dyn FnMut()) {
    f();
    // not a tail call, which would jump out of this function for good
    black_box(());
}

fn encryption() {
    let group = [7; 16];
    // 20 ms of voice at 48 kb/s, and a chat message
    let (voice, text) = ([0xAB; 120], [b'x'; 200]);

    const VOICE: usize = 1000;
    let (from, to) = (Identity::generate(), Identity::generate());
    let (me, key) = (from.public, random());
    // in a call of two, then of five
    for (seal, open, others) in [
        ("media_seal", "media_open", 1),
        ("media_group_seal", "media_group_open", 4),
    ] {
        let own = OwnKey::new(others);
        let mut tx = MediaSender::new(&me, 1, &own);
        let mut rx = MediaReceiver::default();
        rx.add_key(me, 1, &own.given_to(others - 1));
        let mut packets: Vec<_> = (0..=VOICE).map(|_| Vec::with_capacity(200)).collect();
        case(seal, VOICE, |i| tx.seal(&voice, &mut packets[i]));
        case(open, VOICE, |i| {
            black_box(rx.open(&packets[i]).unwrap());
        });
    }

    const TEXT: usize = 200;
    let (secret, bob_ratchet) = (random(), XKeyPair::generate());
    let mut alice = Ratchet::init_initiator(secret, bob_ratchet.public, vec![4; 64]).unwrap();
    let mut bob = Ratchet::init_responder(secret, bob_ratchet, vec![4; 64]);
    let mut sent = Vec::with_capacity(TEXT + 1);
    case("ratchet_encrypt", TEXT, |_| {
        sent.push(alice.encrypt(&text).unwrap());
    });
    case("ratchet_decrypt", TEXT, |i| {
        black_box(bob.decrypt(&sent[i]).unwrap());
    });

    // a conversation both have written in, in its envelopes
    let mut prekeys = PrekeyStore::new(0);
    let bundle = PrekeyBundle {
        key: to.key().clone(),
        signed_prekey: prekeys.signed_prekey(&to),
        one_time: None,
    };
    let (mut ours, mut theirs) = (SessionStore::default(), SessionStore::default());
    ours.start(&from, &bundle).unwrap();
    let first = ours.seal(&to.public, &text).unwrap();
    theirs.open(&to, &mut prekeys, &first).unwrap();
    let answer = theirs.seal(&from.public, &text).unwrap();
    let mut none = PrekeyStore::new(0);
    ours.open(&from, &mut none, &answer).unwrap();
    let mut sealed = Vec::with_capacity(TEXT + 1);
    case("direct_seal", TEXT, |_| {
        sealed.push(ours.seal(&to.public, &text).unwrap());
    });
    case("direct_open", TEXT, |i| {
        black_box(theirs.open(&to, &mut prekeys, &sealed[i]).unwrap());
    });

    // what a session starts with
    const STARTS: usize = 20;
    let mut firsts = Vec::with_capacity(STARTS + 1);
    case("session_start", STARTS, |_| {
        let mut sessions = SessionStore::default();
        sessions.start(&from, &bundle).unwrap();
        firsts.push(sessions.seal(&to.public, &text).unwrap());
    });
    case("session_accept", STARTS, |i| {
        let mut sessions = SessionStore::default();
        black_box(sessions.open(&to, &mut prekeys, &firsts[i]).unwrap());
    });

    // as the client does: the sender key's message, then the group's envelope
    let mut own = OwnSenderKey::generate();
    let mut members = GroupKeyStore::default();
    members.add(from.public, &own.distribution(group, &to.public));
    let mut sent = Vec::with_capacity(TEXT + 1);
    case("group_encrypt", TEXT, |_| {
        let message = own.encrypt(group, from.public, &text);
        let tag = own.taggers(&message)(&to.public).tag(&to.public);
        sent.push(Tagged { message, tag });
    });
    case("group_decrypt", TEXT, |i| {
        black_box(members.decrypt(&to.public, &sent[i]).unwrap());
    });
    let envelope = SharedSeal::group(&key);
    let mut sealed = Vec::with_capacity(TEXT + 1);
    case("group_seal", TEXT, |_| sealed.push(envelope.seal(&text)));
    case("group_open", TEXT, |i| {
        assert!(envelope.matches(&sealed[i]));
        black_box(envelope.open(&sealed[i]).unwrap());
    });

    const CHUNKS: usize = 20;
    let file = FileCipher::new(&key, ((CHUNKS + 1) * CHUNK) as u64);
    let plain = vec![0xCD; CHUNK];
    let mut sealed = Vec::with_capacity(CHUNKS + 1);
    case("file_seal", CHUNKS, |i| {
        sealed.push(file.seal(i as u32, &plain));
    });
    case("file_open", CHUNKS, |i| {
        black_box(file.open(i as u32, &sealed[i]).unwrap());
    });
}

/// The result of a future that never waits: its stream is in memory.
fn now<T>(f: impl Future<Output = T>) -> T {
    match std::pin::pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => unreachable!("memory is always ready"),
    }
}

fn framing() {
    const TIMES: usize = 1000;
    let msg = ServerMsg::Deliver {
        id: 1 << 20,
        ts: 1_700_000_000_000,
        tag: [0; 16],
        payload: vec![0xEF; 512].into(),
    };
    let mut wire = Vec::with_capacity(600);
    case("frame_write", TIMES, |_| {
        wire.clear();
        now(write_frame(&mut wire, black_box(&msg))).unwrap();
    });
    let mut scratch = Vec::new();
    case("frame_read", TIMES, |_| {
        let got: Option<ServerMsg> = now(read_frame(&mut wire.as_slice(), &mut scratch)).unwrap();
        assert!(got.is_some());
    });

    // voice over TCP: datagrams, received ten at a time
    const RECORDS: usize = 10;
    let mut stream = Vec::with_capacity(2000);
    case("records_encode", TIMES, |_| {
        stream.clear();
        for _ in 0..RECORDS {
            record::encode(record::DATAGRAM, black_box(&[0xAB; 157]), &mut stream);
        }
    });
    let mut parser = record::Parser::default();
    case("records_parse", TIMES, |_| {
        parser.push(&stream);
        assert_eq!(parser.by_ref().count(), RECORDS);
    });
}

fn jitter_buffer() {
    const FRAMES: usize = 100; // 2 s
    /// Packets held before the first is played: more than the delay needs, so
    /// that the buffer never runs dry, whatever Valgrind's own slowness.
    const AHEAD: usize = 4;
    let (mut enc, refused) = VoiceEncoder::new().unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let packets: Vec<Vec<u8>> = (0..FRAMES + AHEAD + 1)
        .map(|f| {
            let pcm = std::array::from_fn(|i| {
                let t = (f * FRAME + i) as f32 / RATE as f32;
                let tone = |h: f32| (std::f32::consts::TAU * 150.0 * h * t).sin() / h;
                0.2 * (tone(1.0) + tone(2.0) + tone(3.0) + tone(5.0))
            });
            let (p, _) = enc.process(&pcm, true, 20).unwrap().unwrap();
            p.to_vec()
        })
        .collect();

    // storing packets that arrive two by two in the wrong order; the buffer
    // is at its largest, 64 packets
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    let mut payloads = vec![packets[0].clone(); 2001].into_iter();
    case("jitter_push", 2000, |i| {
        mixer.push(0, (i ^ 1) as u64, payloads.next().unwrap());
    });

    // storing one packet and playing one, all there, then one in ten lost and
    // rebuilt from the next one
    for (name, lost) in [("jitter_play", 0), ("jitter_recover", 10)] {
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        let mut out = [0.0; FRAME];
        for (n, p) in packets[..AHEAD].iter().enumerate() {
            mixer.push(0, n as u64, p.clone());
        }
        case(name, FRAMES, |i| {
            let n = i + AHEAD;
            if !n.is_multiple_of(lost) {
                mixer.push(0, n as u64, packets[n].clone());
            }
            mixer.mix(black_box(&mut out), false);
        });
        let r = mixer.recovered;
        let rebuilt = (r.fec + r.dred) as usize;
        assert_eq!(rebuilt, FRAMES.checked_div(lost).unwrap_or(0), "{r:?}");
        assert_eq!((r.concealed, r.late), (0, 0), "{r:?}");
    }
}
