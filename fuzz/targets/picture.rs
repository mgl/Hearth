//! The frames of a member's video: any AV1, shown as it comes. Each frame
//! follows its length, in two bytes.
//!
//! The decoder panics on some frames, and `Decoder` makes an error of it:
//! those panics are let through here, and only those. Any other one, a crash
//! or a memory error, still fails.
#![no_main]

use hearth_video::codec::Decoder;
use hearth_video::picture::to_bgra;
use libfuzzer_sys::fuzz_target;
use std::panic;

/// libFuzzer's hook ends the program on every panic, before it can be caught.
fn let_the_decoder_panic() {
    let end = panic::take_hook();
    panic::set_hook(Box::new(move |p| {
        if !p
            .location()
            .is_some_and(|l| l.file().contains("/turbo-dom-rav1d-"))
        {
            end(p);
        }
    }));
}

fuzz_target!(init: let_the_decoder_panic(), |input: &[u8]| {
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
