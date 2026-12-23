//! The frames of a member's video: any AV1, shown as it comes. Each frame
//! follows its length, in two bytes.
#![no_main]

use hearth_video::codec::Decoder;
use hearth_video::picture::to_bgra;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let Ok(mut d) = Decoder::new() else { return };
    let mut left = input;
    while let [a, b, rest @ ..] = left {
        let len = usize::from(u16::from_be_bytes([*a, *b])).min(rest.len());
        let (frame, after) = rest.split_at(len);
        left = after;
        let _ = d.decode(frame, |p| {
            let size = p.width as usize * p.height as usize * 4;
            assert_eq!(to_bgra(p, true).len(), size);
        });
    }
});
