//! Videos in calls: a real relay and headless clients, which show made up
//! pictures instead of a camera and a screen, through the real codec.
#![cfg(feature = "video")]

use clos_client::*;
use std::path::PathBuf;
use std::time::Duration;

const CAMERA: [u8; 3] = [200, 90, 40];
const SCREEN: [u8; 3] = [30, 60, 160];

fn start(server: &str) -> ClientHandle {
    use std::hash::{BuildHasher, Hasher};
    let n = std::collections::hash_map::RandomState::new().build_hasher();
    let dir: PathBuf = std::env::temp_dir().join(format!("clos-video-{:x}", n.finish()));
    start_in_runtime(ClientConfig {
        server: Some(server.into()),
        data_dir: dir,
        passphrase: None,
        audio: false,
    })
    .unwrap()
}

async fn wait<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            if let Some(t) = f(&h.events.recv().await.expect("events")) {
                return t;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

async fn call(h: &ClientHandle, what: &str, f: impl Fn(&CallView) -> bool) -> CallView {
    wait(h, what, |e| match e {
        Event::Call(Some(c)) if f(c) => Some(c.clone()),
        _ => None,
    })
    .await
}

fn shows(c: &CallView, who: &ClientHandle, source: Source) -> bool {
    let v = (c.videos.iter()).find(|v| v.who == who.me && v.source == source);
    v.is_some_and(|v| !v.stalled)
}

/// `count` pictures of a video, one of which is at least this wide.
async fn see(h: &ClientHandle, of: Shown, color: [u8; 3], count: usize, width: u32) {
    let pictures = h.pictures();
    let (mut seen, mut widest) = (0, 0);
    let all = async {
        while seen < count || widest < width {
            pictures.wait().await;
            for (from, p) in pictures.take() {
                if from != of {
                    continue;
                }
                assert_eq!(p.bgra.len() as u32, p.width * p.height * 4);
                assert_eq!(p.width * 9, p.height * 16, "keeps its proportions");
                for (got, want) in p.bgra[..3].iter().rev().zip(color) {
                    assert!(got.abs_diff(want) < 16, "{:?}: {got} for {want}", from.1);
                }
                seen += 1;
                widest = widest.max(p.width);
            }
        }
    };
    if tokio::time::timeout(Duration::from_secs(20), all)
        .await
        .is_err()
    {
        panic!("{:?}: {seen} pictures, {widest} wide", of.1);
    }
}

/// The sound of a screen: a tone, whole.
#[cfg(feature = "audio")]
async fn hear(h: &ClientHandle, of: &ClientHandle) {
    let mut mixer = clos_voice::pipeline::Mixer::<u8>::new(|_| 5).unwrap();
    let mut out = [0f32; clos_voice::FRAME];
    let mut heard = 0;
    h.take_sound_frames();
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    for _ in 0..1000 {
        tick.tick().await;
        for (from, counter, packet) in h.take_sound_frames() {
            assert_eq!(from, of.me);
            mixer.push(0, counter, packet);
        }
        mixer.mix(&mut out, false);
        // that of a sine of 0.25
        let loud = clos_voice::pipeline::rms(&out);
        heard += u32::from((0.15..0.2).contains(&loud));
        if heard == 50 {
            return;
        }
    }
    panic!("{heard} frames of the screen's sound");
}

/// A relay, three members of a group connected to it, and the group.
async fn team() -> (clos_server::ServerHandle, [ClientHandle; 3], GroupId) {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("clos_client=debug,clos_server=debug")
        .with_test_writer()
        .try_init();
    let server = clos_server::start(clos_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let addr = server.addr.to_string();
    let [a, b, c] = std::array::from_fn(|_| start(&addr));
    for h in [&a, &b, &c] {
        wait(h, "connection", |e| {
            matches!(e, Event::Connection(ConnState::Connected { .. })).then_some(())
        })
        .await;
    }
    for (h, name) in [(&b, "Bob"), (&c, "Carol")] {
        a.send(Command::AddContact {
            id: h.me,
            name: name.into(),
        });
        h.send(Command::AddContact {
            id: a.me,
            name: "Alice".into(),
        });
    }
    a.send(Command::CreateGroup {
        name: "Team".into(),
        members: vec![b.me, c.me],
    });
    let mut group = None;
    for h in [&b, &c] {
        group = Some(
            wait(h, "group", |e| match e {
                Event::Group(g) if g.members.len() == 3 => Some(g.id),
                _ => None,
            })
            .await,
        );
    }
    (server, [a, b, c], group.unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_sees_a_camera_and_a_screen() {
    let (_server, [a, b, c], group) = team().await;
    a.send(Command::ShowCamera(true)); // not in a call: nothing to show it to
    a.send(Command::JoinVoice(group));
    let alone = call(&a, "call", |_| true).await;
    assert!(!alone.camera && !alone.screen);
    b.send(Command::JoinVoice(group));
    call(&a, "bob", |v| v.connected(&b.me)).await;
    a.send(Command::ShowCamera(true));
    assert!(call(&a, "our camera", |v| v.camera).await.videos.is_empty());
    call(&b, "a's camera", |v| shows(v, &a, Source::Camera)).await;
    see(&b, (Some(a.me), Source::Camera), CAMERA, 30, 640).await;
    see(&a, (None, Source::Camera), CAMERA, 5, 640).await;

    // who comes later sees it too, and a screen beside it
    c.send(Command::JoinVoice(group));
    call(&c, "a's camera", |v| shows(v, &a, Source::Camera)).await;
    see(&c, (Some(a.me), Source::Camera), CAMERA, 5, 0).await;
    c.send(Command::ShowScreen(Some(ScreenChoice::Ask)));
    c.send(Command::ShowCamera(true));
    call(&a, "c's screen", |v| {
        shows(v, &c, Source::Screen) && shows(v, &c, Source::Camera)
    })
    .await;
    see(&a, (Some(c.me), Source::Screen), SCREEN, 10, 1280).await;
    see(&b, (Some(c.me), Source::Camera), CAMERA, 5, 0).await;
    #[cfg(feature = "audio")]
    hear(&b, &c).await;

    // b closes their window: no picture comes any more, but the sound does
    b.send(Command::Watch(false));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let received = |h: &ClientHandle| h.media_stats().bytes_received;
    let (before, since) = ([&a, &b].map(received), std::time::Instant::now());
    #[cfg(feature = "audio")]
    hear(&b, &c).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let secs = since.elapsed().as_secs_f64();
    let rate = |i: usize, now: u64| (now - before[i]) as f64 * 8.0 / secs;
    let rates = [rate(0, received(&a)), rate(1, received(&b))];
    println!("b/s received: {rates:?}");
    // the sound takes 64 kb/s and its headers
    assert!(rates[1] < 150_000.0 && rates[0] > rates[1], "{rates:?}");
    b.send(Command::Watch(true));
    see(&b, (Some(c.me), Source::Camera), CAMERA, 5, 0).await;

    // and what stops, or leaves, is gone
    c.send(Command::ShowScreen(None));
    call(&b, "end of the screen", |v| {
        !shows(v, &c, Source::Screen) && shows(v, &c, Source::Camera)
    })
    .await;
    c.send(Command::LeaveCall);
    call(&b, "c left", |v| {
        v.videos.iter().all(|v| v.who != c.me) && shows(v, &a, Source::Camera)
    })
    .await;
    // who leaves changes the keys: a slow machine refuses packets until it has
    // the new ones, and none after
    let camera = (Some(a.me), Source::Camera);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let before = b.media_stats();
    b.pictures().take();
    see(&b, camera, CAMERA, 10, 0).await;
    let after = b.media_stats();
    assert!(after.received > before.received, "{before:?} {after:?}");
    assert_eq!(after.rejected, before.rejected);
}

/// The width of the pictures of a video, once `fits` it, among the next ones.
async fn width(h: &ClientHandle, of: Shown, fits: impl Fn(u32) -> bool) -> u32 {
    let pictures = h.pictures();
    pictures.take();
    let mut last = 0;
    let all = async {
        loop {
            pictures.wait().await;
            for (from, p) in pictures.take() {
                if from == of {
                    last = p.width;
                }
            }
            if fits(last) {
                return last;
            }
        }
    };
    match tokio::time::timeout(Duration::from_secs(30), all).await {
        Ok(width) => width,
        Err(_) => panic!("the last picture was {last} wide"),
    }
}

/// Wait until what two members receive in two seconds, in bytes, is as `fits`
/// says. How much a video takes is the matter of the machine: a slow one makes
/// fewer pictures, then smaller ones, and takes longer to get there.
async fn compare(of: [&ClientHandle; 2], fits: impl Fn(u64, u64) -> bool) {
    let received = || of.map(|h| h.media_stats().bytes_received);
    let mut seen = Vec::new();
    for _ in 0..15 {
        let before = received();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let now = received();
        let [one, other] = [0, 1].map(|i| now[i] - before[i]);
        seen.push((one, other));
        if fits(one, other) {
            return;
        }
    }
    panic!("bytes received: {seen:?}");
}

/// Who shows a video small gets the light version of it, and the others the
/// full one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_video_shown_small_comes_small() {
    let (_server, [a, b, c], group) = team().await;
    for h in [&a, &b, &c] {
        h.send(Command::JoinVoice(group));
    }
    call(&a, "both", |v| v.connected(&b.me) && v.connected(&c.me)).await;
    a.send(Command::ShowCamera(true));
    let camera = (Some(a.me), Source::Camera);
    for h in [&b, &c] {
        call(h, "a's camera", |v| shows(v, &a, Source::Camera)).await;
        width(h, camera, |w| w >= 640).await;
    }
    // in a strip of b's window
    b.send(Command::ShowSizes(vec![(a.me, 96)]));
    assert_eq!(width(&b, camera, |w| (1..=320).contains(&w)).await, 320);
    // c has the full one, once a's uplink showed that it has room for both
    compare([&b, &c], |small, full| small * 3 < full * 2).await;
    assert_eq!(width(&b, camera, |w| w > 0).await, 320);
    // large again: what c has
    b.send(Command::ShowSizes(vec![]));
    compare([&b, &c], |b, c| b * 5 > c * 4 && c * 5 > b * 4).await;
}
