//! What the cameras of this machine give: opens each one for a few seconds.
//! `cargo run --release -p hearth-video --features capture --example camera`.

use hearth_video::capture::{Slot, Taken, camera, cameras};
use hearth_video::ladder::Format;
use std::sync::Arc;
use std::time::{Duration, Instant};

const WANTED: Format = Format {
    width: 1280,
    height: 720,
    fps: 30,
};
const FOR: Duration = Duration::from_secs(5);

fn main() {
    tracing_subscriber::fmt::init();
    let all = match cameras() {
        Ok(all) => all,
        Err(e) => return println!("{e}"),
    };
    println!("{} camera(s)", all.len());
    for c in all {
        println!("{} ({})", c.name, c.id);
        // twice: it must be free again once closed
        for _ in 0..2 {
            match watch(&c.id) {
                Ok(seen) => println!("  {seen}"),
                Err(e) => println!("  {e}"),
            }
        }
    }
}

fn watch(id: &str) -> Result<String, String> {
    let slot = Arc::new(Slot::new((WANTED.width, WANTED.height)));
    let start = Instant::now();
    let _on = camera(Some(id), WANTED, slot.clone())?;
    let opened = start.elapsed();
    let (start, mut pictures, mut last) = (Instant::now(), 0, None);
    while start.elapsed() < FOR {
        match slot.take(Duration::from_millis(100)) {
            Taken::Picture(p) => {
                pictures += 1;
                let mean = p.y.iter().map(|y| u64::from(*y)).sum::<u64>() / p.y.len() as u64;
                last = Some((p.width, p.height, mean));
                slot.give_back(p);
            }
            Taken::Nothing => {}
            Taken::Ended(why) => return Err(why),
        }
    }
    let (w, h, light) = last.ok_or("no picture")?;
    let rate = f64::from(pictures) / start.elapsed().as_secs_f64();
    Ok(format!(
        "opened in {opened:.1?}, {w} × {h}, {rate:.1} per second, mean light {light} of 255"
    ))
}
