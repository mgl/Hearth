//! The pictures that graphics cards are tried with, as raw video. The samples
//! of `src/hardware` are made of them:
//!
//! ```text
//! cargo run -p hearth-video --features hardware --example scene > scene.yuv
//! ffmpeg -f rawvideo -s 1280x720 -r 30 -i scene.yuv -c:v libx264 \
//!     -force_key_frames 0,0.2 -bf 0 -crf 24 -color_range tv -colorspace bt709 \
//!     -x264-params aud=1:repeat-headers=1:scenecut=0 -bsf:v filter_units=remove_types=6 \
//!     crates/video/src/hardware/scene.h264
//! ```
//!
//! and with `libx265 -forced-idr 1`, `-x265-params` and `remove_types=39` for
//! `scene.h265`. `film.h264` and `film.h265`, with frames made from later ones,
//! take `-bf 2 -crf 26`, a key frame at 0.24 s with `-r 25`, and
//! `b-adapt=0:open-gop=0` (`b-pyramid=0` too for `libx265`).

use hearth_video::hardware::{FRAMES, scene};
use std::io::Write;

fn main() -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    for p in (0..FRAMES).map(scene) {
        for plane in [&p.y, &p.u, &p.v] {
            out.write_all(plane)?;
        }
    }
    out.flush()
}
