//! Plays videos as a conversation does, without showing them, and says what
//! that costs, with the graphics card then without:
//! `cargo run --release -p hearth-client --features player --example film -- a.mp4 b.webm`.

use hearth_client::player::{Player, prepare};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long each is played.
const PLAYED: Duration = Duration::from_secs(6);

/// A search that shows nothing more for so long is over.
const QUIET: Duration = Duration::from_millis(500);

/// That of a video in a conversation, on a dense screen.
const ROOM: (u32, u32) = (960, 540);

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .without_time()
        .init();
    // as the app does once a conversation has a video
    prepare();
    tokio::time::sleep(Duration::from_secs(2)).await;
    for path in std::env::args().skip(1) {
        let data = match std::fs::read(&path) {
            Ok(data) => Arc::new(data),
            Err(e) => {
                println!("{path}: {e}");
                continue;
            }
        };
        for card in [true, false] {
            println!(
                "{path}, {} the card:",
                if card { "with" } else { "without" }
            );
            play(data.clone(), card).await;
        }
    }
}

async fn play(data: Arc<Vec<u8>>, card: bool) {
    let start = Instant::now();
    let player = match Player::open(data, None, 0, card).await {
        Ok(p) => p,
        Err(e) => return println!("  not played: {e:?}"),
    };
    let opened = start.elapsed();
    player.within(ROOM);
    let (changes, before) = (player.changes(), processor());
    let (mut first, mut shown) = (None, 0);
    while start.elapsed() < PLAYED && !player.at().over && player.failed().is_none() {
        let _ = tokio::time::timeout(Duration::from_millis(50), changes.recv()).await;
        if player.picture().is_some() {
            first.get_or_insert_with(|| start.elapsed());
            shown += 1;
        }
    }
    if let Some(e) = player.failed() {
        return println!("  stopped: {e:?}");
    }
    let (played, busy) = (start.elapsed(), processor().saturating_sub(before));
    // a search far ahead, then back
    let mut searches = Vec::new();
    player.play(false);
    for part in [8, 1, 5] {
        tokio::time::sleep(Duration::from_millis(100)).await;
        player.picture();
        let asked = Instant::now();
        player.seek(player.info.duration_ms * part / 10);
        // a slow one shows where it is: the last picture is the right one
        let (mut last, mut found) = (asked, None);
        while found.is_none() || last.elapsed() < QUIET {
            if player.picture().is_some() {
                last = Instant::now();
                found = Some(asked.elapsed().as_millis());
            }
            if asked.elapsed() > Duration::from_secs(10) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        searches.push(found);
    }
    println!(
        "  {:?}, opened in {} ms, first picture after {} ms, {:.1} pictures a second, \
         {:.0} % of one core, searches in {searches:?} ms",
        player.info.size,
        opened.as_millis(),
        first.unwrap_or_default().as_millis(),
        f64::from(shown) / played.as_secs_f64(),
        100. * busy.as_secs_f64() / played.as_secs_f64(),
    );
}

/// How long the processor worked for this program, on all cores.
#[cfg(windows)]
#[expect(unsafe_code, reason = "calls Windows")]
fn processor() -> Duration {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(
            of: isize,
            start: *mut u64,
            end: *mut u64,
            system: *mut u64,
            user: *mut u64,
        ) -> i32;
    }
    let (mut start, mut end, mut system, mut user) = (0, 0, 0, 0);
    // SAFETY: four times of 8 bytes, as the system writes them.
    unsafe {
        let of = GetCurrentProcess();
        GetProcessTimes(of, &mut start, &mut end, &mut system, &mut user);
    }
    Duration::from_nanos((system + user) * 100)
}

/// How long the processor worked for this program, on all cores; zero where
/// this example does not know how to ask.
#[cfg(not(windows))]
fn processor() -> Duration {
    // in hundredths of a second, after the name, which may have spaces
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let fields = stat.rsplit(')').next().unwrap_or_default().split(' ');
    let ticks = fields
        .skip(12)
        .take(2)
        .filter_map(|f| f.parse::<u64>().ok());
    Duration::from_millis(ticks.sum::<u64>() * 10)
}
