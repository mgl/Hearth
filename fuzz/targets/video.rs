//! The packets of a member's video, in any order: whatever they say, what
//! waits is bounded, and frames come out in order.
#![no_main]

use hearth_video::packet::{Control, Piece};
use hearth_video::receive::Receiver;
use libfuzzer_sys::fuzz_target;
use std::time::{Duration, Instant};

fuzz_target!(|packets: Vec<(u8, Vec<u8>)>| {
    let mut r = Receiver::default();
    let mut now = Instant::now();
    let mut last = None;
    for (ms, p) in packets {
        now += Duration::from_millis(ms.into());
        if let Some(c) = Control::parse(&p) {
            assert_eq!(Control::parse(&c.write()), Some(c));
        }
        if let Some(piece) = Piece::parse(p.clone().into()) {
            let mut again = Vec::new();
            piece.write(&mut again);
            assert_eq!(again, p);
            r.push(piece, now);
        }
        if let [a, b, c, d, ..] = p[..] {
            r.expect(u32::from_be_bytes([a, b, c, d]), now);
        }
        while let Some(f) = r.take() {
            assert!(f.key || last == f.number.checked_sub(1));
            assert!(last.is_none_or(|l| l < f.number));
            last = Some(f.number);
        }
        assert!(r.ask(now, Duration::from_millis(50)).len() <= 128);
    }
});
