//! Files under way: kept in the state, stopped, and started over.

use super::*;
use crate::content::Part;
use crate::engine::bench::DIRECT;
use crate::store::Outgoing;
use crate::transfer::{OutFile, Source, partial};

const PART: Part = Part {
    blob: [1; 16],
    key: [2; 32],
};

/// A file on disk, for the tests of an engine.
fn on_disk(b: &Bench, name: &str) -> std::path::PathBuf {
    let path = b.dir.join(name);
    std::fs::write(&path, name).unwrap();
    path
}

async fn sends(b: &mut Bench, name: &str) -> MsgId {
    let file = OutFile::at(on_disk(b, name), false).await;
    let to = Sending {
        conv: *DIRECT,
        channel: None,
        caption: String::new(),
        reply: None,
        duration_ms: None,
    };
    b.e.opened(to, file);
    b.e.st.history[&*DIRECT].back().unwrap().id
}

fn outgoing(b: &mut Bench, id: MsgId) -> &mut Outgoing {
    b.e.st.uploads.get_mut(&id).unwrap()
}

/// Why files failed.
fn reasons(b: &mut Bench) -> Vec<String> {
    let events = b.told().into_iter();
    events
        .filter_map(|e| match e {
            Event::FileFailed { reason, .. } => Some(reason.to_string()),
            _ => None,
        })
        .collect()
}

fn file(size: u64) -> FileRef {
    FileRef {
        parts: vec![PART],
        size,
        name: "a".into(),
        mime: "a/a".into(),
        dims: None,
        duration_ms: None,
    }
}

#[tokio::test]
async fn the_state_has_the_parts_that_left_unless_they_are_too_old() {
    let mut b = Bench::new("parts");
    let id = sends(&mut b, "a").await;
    b.e.dirty = false;
    b.e.part_sent(id, PART);
    assert!(b.e.dirty, "a restart goes on from there");
    assert_eq!(outgoing(&mut b, id).parts, [PART]);
    let again = |b: &mut Bench| {
        let was = outgoing(b, id).on_disk.clone().unwrap();
        async move { OutFile::again(was, false).await }
    };
    let started = now_millis() - 2 * 24 * 3600 * 1000 + 60_000;
    outgoing(&mut b, id).started = started;
    let file = again(&mut b).await;
    b.e.reopened(id, file);
    let u = outgoing(&mut b, id);
    assert_eq!((u.started, u.parts.len()), (started, 1));
    u.started -= 120_000;
    let file = again(&mut b).await;
    b.e.reopened(id, file);
    let u = outgoing(&mut b, id);
    assert!(u.parts.is_empty(), "the relay may not have it any more");
    assert!(u.started > started);
    // it changed, or went
    b.e.reopened(id, Err("gone".to_string().into()));
    assert_eq!(reasons(&mut b), ["gone"]);
    assert!(b.e.st.uploads.is_empty() && b.e.uploads.is_empty());
}

#[tokio::test]
async fn another_relay_gets_the_whole_file() {
    let mut b = Bench::new("other-relay");
    let id = sends(&mut b, "a").await;
    b.e.part_sent(id, PART);
    b.e.set_max_file(9);
    b.e.set_relay("localhost:1");
    assert!(outgoing(&mut b, id).parts.is_empty());
    assert!(b.e.uploads.contains_key(&id), "it goes on");
    assert_eq!(b.e.max_file, MAX_FILE, "not told yet");
}

#[tokio::test]
async fn what_the_relay_does_not_take_is_not_sent() {
    let mut b = Bench::new("max-file");
    let ids = [sends(&mut b, "four").await, sends(&mut b, "seven77").await];
    b.told();
    b.e.set_max_file(4);
    let events = b.told();
    assert!(events.iter().any(|e| matches!(e, Event::MaxFile(4))));
    let failed = |e: &Event| matches!(e, Event::FileFailed { id, .. } if *id == ids[1]);
    assert!(events.iter().any(failed));
    assert!(b.e.uploads.contains_key(&ids[0]) && b.e.uploads.len() == 1);
    for (name, count) in [("seven77", 1), ("4444", 2)] {
        sends(&mut b, name).await;
        assert_eq!(b.e.uploads.len(), count, "{name}");
    }
}

#[test]
fn sizes_are_short() {
    use crate::engine::files::size;
    for (n, says) in [
        (100, "0 MB"),
        (40_000_000, "40 MB"),
        (104_857_600, "104.8 MB"),
        (999_999_999, "999.9 MB"),
        (1_000_000_000, "1 GB"),
        (5_368_709_120, "5.3 GB"),
    ] {
        assert_eq!(size(n), says);
    }
}

#[tokio::test]
async fn a_transfer_stops_when_the_user_or_the_message_says_so() {
    let mut b = Bench::new("stop");
    let conv = *DIRECT;
    let id = sends(&mut b, "a").await;
    b.told();
    b.e.command(Command::CancelFile { conv, id });
    assert_eq!(reasons(&mut b), ["Cancelled."]);
    assert!(b.e.uploads.is_empty());
    b.e.command(Command::CancelFile { conv, id });
    assert!(b.told().is_empty(), "nothing is under way");

    // fetched, then saved
    b.e.st.files.insert(id, file(1));
    b.e.command(Command::FetchFile { conv, id });
    assert_eq!(b.e.downloads.len(), 1);
    b.e.command(Command::CancelFile { conv, id });
    assert_eq!(reasons(&mut b), ["Cancelled."]);
    assert!(b.e.downloads.is_empty());

    let to = b.dir.join("saved");
    for by_user in [true, false] {
        std::fs::write(partial(&to, &id), "half").unwrap();
        b.e.save_file(conv, id, to.clone(), false);
        assert_eq!((b.e.saves.len(), b.e.st.saves.len()), (1, 1));
        b.e.dirty = false;
        if by_user {
            b.e.command(Command::CancelFile { conv, id });
            assert_eq!(reasons(&mut b), ["Cancelled."]);
        } else {
            b.e.forget(&conv);
        }
        assert!(b.e.dirty && b.e.saves.is_empty() && b.e.st.saves.is_empty());
        let gone = async {
            while partial(&to, &id).exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let gone = tokio::time::timeout(Duration::from_secs(10), gone).await;
        gone.expect("nothing is left of it");
    }
}

#[tokio::test]
async fn a_deleted_message_takes_its_upload_along() {
    let mut b = Bench::new("stop-upload");
    let id = sends(&mut b, "a").await;
    b.e.dirty = false;
    b.e.stop_transfers(id);
    assert!(b.e.dirty && b.e.st.uploads.is_empty() && b.e.uploads.is_empty());
}

#[tokio::test]
async fn of_several_files_the_first_has_the_caption_and_the_reply() {
    let mut b = Bench::new("several");
    let paths = ["a", "b"].map(|name| on_disk(&b, name)).to_vec();
    let (tx, mut rx) = mpsc::unbounded_channel();
    b.e.internal_tx = tx;
    b.e.command(Command::SendPaths {
        conv: *DIRECT,
        channel: Some("general".into()),
        paths,
        caption: "look".into(),
        reply: Some([7; 16].into()),
        original: false,
    });
    for (name, caption, reply) in [("a", "look", Some([7; 16].into())), ("b", "", None)] {
        let next = tokio::time::timeout(Duration::from_secs(10), rx.recv());
        let Ok(Some(Internal::Opened { to, file })) = next.await else {
            panic!("no file");
        };
        assert_eq!(file.unwrap().name, name);
        assert_eq!((&*to.caption, to.reply), (caption, reply));
        assert_eq!(to.channel.as_deref(), Some("general"));
    }
}

#[tokio::test]
async fn a_voice_message_plays_while_it_is_being_sent() {
    let mut b = Bench::new("voice-under-way");
    let id = sends(&mut b, "a").await;
    b.e.play_voice(*DIRECT, id);
    assert!(b.e.notes.fetching.is_none() && b.e.downloads.is_empty());
}

#[tokio::test]
async fn forgetting_a_conversation_leaves_the_files_of_others() {
    let mut b = Bench::new("forget-files");
    let id = sends(&mut b, "a").await;
    b.e.st.files.insert([5; 16], file(1));
    let to = b.dir.join("saved");
    b.e.save_file(*DIRECT, [5; 16], to, false);
    b.e.forget(&ConvId::Direct(*OTHER));
    assert!(b.e.uploads.contains_key(&id) && b.e.saves.len() == 1);
    b.e.forget(&DIRECT);
    assert!(b.e.uploads.is_empty() && b.e.saves.is_empty());
}

#[tokio::test]
async fn what_ends_leaves_the_state() {
    let mut b = Bench::new("saved");
    let (conv, id) = (*DIRECT, [5; 16]);
    let to = b.dir.join("saved");
    b.e.save_file(conv, id, to.clone(), false);
    assert_eq!(reasons(&mut b), ["This file is not available."]);
    assert!(b.e.saves.is_empty() && b.e.st.saves.is_empty());
    b.e.st.files.insert(id, file(1));
    for (result, reason) in [
        (Ok(None), None),
        (Err("full".to_string().into()), Some("full")),
    ] {
        b.e.save_file(conv, id, to.clone(), false);
        b.e.dirty = false;
        b.e.internal(Internal::FileSaved { conv, id, result });
        assert!(b.e.dirty && b.e.saves.is_empty() && b.e.st.saves.is_empty());
        let events = b.told();
        let why = events.iter().find_map(|e| match e {
            Event::FileFailed { reason, .. } => Some(reason.to_string()),
            _ => None,
        });
        assert_eq!(why.as_deref(), reason);
        let saved = events.iter().any(|e| matches!(e, Event::FileSaved { .. }));
        assert_eq!(saved, reason.is_none());
    }
}

#[tokio::test]
async fn only_what_fits_in_memory_is_fetched_there() {
    let mut b = Bench::new("fetch-size");
    let conv = *DIRECT;
    for (id, more) in [([1; 16], 0), ([2; 16], 1)] {
        b.e.st.files.insert(id, file(MAX_IN_MEMORY + more));
        b.e.command(Command::FetchFile { conv, id });
        assert_eq!(b.e.downloads.contains_key(&id), more == 0);
        assert_eq!(reasons(&mut b).len(), more as usize);
    }
}

#[tokio::test]
async fn a_restart_gives_up_what_was_only_in_memory() {
    let mut b = Bench::new("restart");
    let kept = sends(&mut b, "a").await;
    b.e.command(Command::SendFile {
        conv: *DIRECT,
        channel: None,
        name: "b".into(),
        data: vec![1],
        caption: String::new(),
        reply: None,
        original: false,
    });
    let state = |b: &Bench| b.e.st.clone();
    let (storage, _) = Storage::open(&b.dir.join("other"), None, 0).unwrap();
    let (tx, _) = mpsc::unbounded_channel();
    let e = Engine::new(
        state(&b),
        storage,
        b.e.id.clone(),
        b.e.net.clone(),
        b.e.anon.clone(),
        b.e.media.clone(),
        b.e.events.clone(),
        tx,
        false,
        Arc::default(),
    );
    assert_eq!(e.st.uploads.keys().collect::<Vec<_>>(), [&kept]);
    let status = e.st.history[&*DIRECT].iter().map(|m| m.status);
    let want = [MessageStatus::Pending, MessageStatus::Failed];
    assert_eq!(status.collect::<Vec<_>>(), want);
}

/// A photo that says where it was taken, and the same without.
fn photo() -> [Vec<u8>; 2] {
    let mut png = std::io::Cursor::new(Vec::new());
    let pixels = image::RgbImage::new(8, 4);
    pixels.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let bare = png.into_inner();
    let note = b"\0\0\0\x05tEXtParis\0\0\0\0";
    [[&bare[..33], note, &bare[33..]].concat(), bare]
}

fn sent(u: &Upload) -> &[u8] {
    match &u.source {
        Source::Memory(data) => data,
        Source::Disk { .. } => panic!("on disk"),
    }
}

async fn next_opened(b: &mut Bench, rx: &mut mpsc::UnboundedReceiver<Internal>) -> MsgId {
    let next = tokio::time::timeout(Duration::from_secs(10), rx.recv());
    let Ok(Some(Internal::Opened { to, file })) = next.await else {
        panic!("no file");
    };
    let before: Vec<_> = b.e.uploads.keys().copied().collect();
    b.e.opened(to, file);
    let mut ids = b.e.uploads.keys().filter(|id| !before.contains(id));
    *ids.next().unwrap()
}

#[tokio::test]
async fn photos_lose_what_they_hide_unless_the_original_is_wanted() {
    let mut b = Bench::new("photos");
    let [photo, bare] = photo();
    let path = b.dir.join("photo.png");
    std::fs::write(&path, &photo).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    b.e.internal_tx = tx;
    for original in [false, true] {
        let wanted = if original { &photo } else { &bare };
        b.e.command(Command::SendPaths {
            conv: *DIRECT,
            channel: None,
            paths: vec![path.clone()],
            caption: String::new(),
            reply: None,
            original,
        });
        let id = next_opened(&mut b, &mut rx).await;
        assert_eq!(sent(&b.e.uploads[&id]), wanted);
        let u = outgoing(&mut b, id);
        assert_eq!(u.view.size, wanted.len() as u64);
        assert_eq!((u.view.dims, u.original), (Some((8, 4)), original));
        // and after a restart
        let was = u.on_disk.clone().unwrap();
        let again = OutFile::again(was, original).await.unwrap();
        assert_eq!(again.source.size(), wanted.len() as u64);
        b.e.stop_transfers(id);
    }
}

#[tokio::test]
async fn a_photo_does_not_let_the_next_files_pass() {
    let mut b = Bench::new("photo-first");
    let [photo, bare] = photo();
    let (tx, mut rx) = mpsc::unbounded_channel();
    b.e.internal_tx = tx;
    let send = |b: &mut Bench, name: &str, data: &[u8], original| {
        b.e.command(Command::SendFile {
            conv: *DIRECT,
            channel: None,
            name: name.into(),
            data: data.to_vec(),
            caption: String::new(),
            reply: None,
            original,
        });
    };
    send(&mut b, "a.png", &photo, false);
    send(&mut b, "b.txt", b"hello", false);
    assert!(b.e.uploads.is_empty());
    // the user is told how many are being prepared
    let preparing = |b: &mut Bench| {
        let events = std::iter::from_fn(|| b.events.try_recv().ok());
        let files = |e| match e {
            Event::Preparing(files) => Some(files),
            _ => None,
        };
        events.filter_map(files).collect::<Vec<_>>()
    };
    assert_eq!(preparing(&mut b), [1, 2]);
    for (left, name, data) in [(1, "a.png", &bare[..]), (0, "b.txt", b"hello")] {
        let id = next_opened(&mut b, &mut rx).await;
        assert_eq!(preparing(&mut b), [left]);
        assert_eq!(sent(&b.e.uploads[&id]), data);
        assert_eq!(outgoing(&mut b, id).view.name, name);
    }
    // nor does one on disk
    let path = on_disk(&b, "e");
    b.e.command(Command::SendPaths {
        conv: *DIRECT,
        channel: None,
        paths: vec![path],
        caption: String::new(),
        reply: None,
        original: false,
    });
    assert_eq!(preparing(&mut b), [1]);
    send(&mut b, "f.txt", b"hello", false);
    for name in ["e", "f.txt"] {
        let id = next_opened(&mut b, &mut rx).await;
        assert_eq!(outgoing(&mut b, id).view.name, name);
    }
    // once they left, what has nothing to lose goes at once
    send(&mut b, "c.txt", b"hello", false);
    send(&mut b, "d.png", &photo, true);
    assert_eq!(b.e.uploads.len(), 6);
    let kept = b.e.uploads.values().filter(|u| sent(u) == photo);
    assert_eq!(kept.count(), 1);
}

#[tokio::test]
async fn a_photo_that_became_another_is_not_sent_in_its_place() {
    let mut b = Bench::new("another-photo");
    let id = sends(&mut b, "a").await;
    b.e.uploads.clear();
    let other = OutFile::from_bytes("a", b"longer".to_vec());
    b.e.reopened(id, Ok(other));
    assert!(b.e.st.uploads.is_empty() && b.e.uploads.is_empty());
}

#[tokio::test]
async fn the_antivirus_looks_before_a_file_is_saved() {
    use crate::antivirus::{Answer, Scan, Why};
    let mut b = Bench::new("scan");
    let (conv, id) = (*DIRECT, [5; 16]);
    b.e.st.files.insert(id, file(1));
    let blob = b.e.st.files[&id].id();
    b.e.files.put(blob, Arc::new(vec![7]));
    b.e.scanner = |at, name| match (std::fs::read(at), name) {
        (Ok(data), "bad.txt") if data == [7] => Answer::Virus,
        (Ok(_), "new.txt") => Answer::Missed(Why::NoAnswer),
        (Ok(_), _) => Answer::Clean,
        (Err(e), _) => panic!("{e}"),
    };
    let (bad, new) = (b.dir.join("bad.txt"), b.dir.join("new.txt"));
    let good = b.dir.join("good.txt");
    let virus = Scan::Virus(bad.clone());
    for (on, to, anyway, said) in [
        (false, &bad, false, None),
        (true, &bad, true, None),
        (true, &bad, false, Some(virus)),
        (true, &new, false, Some(Scan::Missed(Why::NoAnswer))),
        (true, &good, false, Some(Scan::Clean)),
    ] {
        b.e.command(Command::SetFileScan(on));
        b.e.save_file(conv, id, to.clone(), anyway);
        let result = loop {
            match b.internal.recv().await.unwrap() {
                i @ Internal::FileSaved { .. } => break i,
                i => b.e.internal(i),
            }
        };
        b.e.internal(result);
        let events = b.told();
        let scans = events.iter().filter_map(|e| match e {
            Event::FileScan { scan, .. } => Some(scan.clone()),
            _ => None,
        });
        let scans: Vec<_> = scans.collect();
        let refused = matches!(said, Some(Scan::Virus(_)));
        let all = said.map_or(vec![], |said| vec![Scan::Started, said]);
        assert_eq!(scans, all, "{to:?}");
        let saved = events.iter().any(|e| matches!(e, Event::FileSaved { .. }));
        assert_eq!((saved, to.exists()), (!refused, !refused), "{to:?}");
        assert!(!partial(to, &id).exists() && b.e.st.saves.is_empty());
        let _ = std::fs::remove_file(to);
    }
}
