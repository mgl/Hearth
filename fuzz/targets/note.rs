//! A voice message from a peer: any file. Its checksums are not verified
//! here (`cfg(fuzzing)`), or almost no input would reach the decoder.
#![no_main]

use hearth_voice::note::{MAX_MS, decode};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|file: &[u8]| {
    if let Ok(pcm) = decode(file) {
        // the longest message, and the packet that pads it
        assert!(pcm.len() as u64 <= (u64::from(MAX_MS) + 60) * 48);
    }
});
