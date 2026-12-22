//! What a relay reads from a client and a client from its relay: control
//! messages, media headers and TCP records.
#![no_main]

use hearth_proto::media::{HEADER_LEN, MediaHeader, unstamp};
use hearth_proto::record::Parser;
use hearth_proto::{ClientMsg, ServerMsg, decode, encode};
use libfuzzer_sys::fuzz_target;

/// A message that decodes is encoded to bytes that decode to it again. The
/// bytes are compared, not the messages: they have no `PartialEq`.
macro_rules! message {
    ($t:ty, $data:expr) => {
        if let Ok(m) = decode::<$t>($data) {
            let bytes = encode(&m).expect("a decoded message encodes");
            let again = decode::<$t>(&bytes).expect("an encoded message decodes");
            assert_eq!(encode(&again).unwrap(), bytes);
        }
    };
}

fuzz_target!(|data: &[u8]| {
    message!(ClientMsg, data);
    message!(ServerMsg, data);

    if let Some((_, pkt)) = unstamp(data)
        && let Ok((header, aad, body)) = MediaHeader::parse(pkt)
    {
        assert_eq!(aad.len(), HEADER_LEN);
        let mut again = Vec::new();
        header.write(&mut again);
        again.extend_from_slice(body);
        assert_eq!(again, pkt);
    }

    // the same records, however the stream was cut
    if let Some((&cut, stream)) = data.split_first() {
        let mut whole = Parser::default();
        whole.push(stream);
        let mut pieces = Parser::default();
        let mut got = Vec::new();
        for piece in stream.chunks(usize::from(cut) + 1) {
            pieces.push(piece);
            got.extend(pieces.by_ref());
        }
        assert!(whole.eq(got));
    }
});
