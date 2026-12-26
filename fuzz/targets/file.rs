//! Files as peers announce them, and what a file's first bytes say it is.
#![no_main]

use arbitrary::Arbitrary;
use hearth_client::fuzz::{FileRef, Part, accept, clean_name, sniff};
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    name: &'a str,
    mime: &'a str,
    size: u64,
    dims: Option<(u32, u32)>,
    duration_ms: Option<u32>,
    data: &'a [u8],
}

fuzz_target!(|i: Input| {
    let name = clean_name(i.name);
    assert!(!name.is_empty() && !name.starts_with('.'));
    assert!(!name.contains(['/', '\\']) && !name.contains(char::is_control));
    assert_eq!(clean_name(&name), name);

    let (mime, dims) = sniff(i.name, i.data);
    assert!(mime.contains('/'));
    assert!(dims.is_none_or(|(w, h)| w > 0 && h > 0));

    let announced = FileRef {
        parts: vec![Part {
            blob: [0; 16],
            key: [0; 32],
        }],
        size: i.size,
        name: i.name.into(),
        mime: i.mime.into(),
        dims: i.dims,
        duration_ms: i.duration_ms,
    };
    if let Some((file, _)) = accept(announced) {
        assert_eq!(file.name, name);
        assert_eq!(accept(file.clone()).map(|(f, _)| f), Some(file));
    }
});
