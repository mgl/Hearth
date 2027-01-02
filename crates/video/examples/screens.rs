//! What can be shown of this machine, and a small picture of each, as the
//! chooser of the app gets them: the list, how long each picture took, and the
//! pictures as BMP files in the folder given.
//! `cargo run --release -p clos-video --features capture --example screens -- out`.

use clos_video::capture::{SYSTEM_PICKS, Small, preview, screens};
use std::path::Path;
use std::time::Instant;

/// As the app asks for them.
const MAX: (u32, u32) = (480, 300);

fn main() {
    if SYSTEM_PICKS {
        return println!("here the system shows its own chooser: there is no list");
    }
    let out = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let start = Instant::now();
    let all = match screens() {
        Ok(all) => all,
        Err(e) => return println!("{e}"),
    };
    println!(
        "{} to choose from, listed in {:?}",
        all.len(),
        start.elapsed()
    );
    for s in all {
        let kind = if s.window { "window" } else { "screen" };
        let minimized = if s.minimized { ", minimized" } else { "" };
        println!("{kind} {} \"{}\" ({}{minimized})", s.id, s.name, s.about);
        let start = Instant::now();
        match preview(&s.id, MAX) {
            Some(p) => {
                let file = Path::new(&out).join(format!("{}.bmp", s.id));
                let saved = std::fs::write(&file, bmp(&p));
                println!(
                    "  {} x {} in {:?}, {}: {saved:?}",
                    p.width,
                    p.height,
                    start.elapsed(),
                    file.display()
                );
            }
            None => println!("  no picture, after {:?}", start.elapsed()),
        }
    }
}

/// 32 bits per pixel, rows from the top.
fn bmp(p: &Small) -> Vec<u8> {
    let size = 54 + p.bgra.len() as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend(b"BM");
    out.extend(size.to_le_bytes());
    out.extend([0; 4]);
    out.extend(54u32.to_le_bytes());
    out.extend(40u32.to_le_bytes());
    out.extend((p.width as i32).to_le_bytes());
    out.extend((-(p.height as i32)).to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend([0; 24]);
    out.extend(&p.bgra);
    out
}
