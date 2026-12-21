//! Records of the TCP fallbacks (desktop TLS/TCP, browser WebSocket): the
//! control stream and the datagrams share one byte stream as
//! `[kind u8][len u16 BE][payload]`.

pub const CONTROL: u8 = 0;
pub const DATAGRAM: u8 = 1;
/// `[code u32 BE][reason]`; nothing follows it.
pub const CLOSE: u8 = 2;
pub const HEADER: usize = 3;
/// Largest payload.
pub const MAX: usize = u16::MAX as usize;

/// Append a record; `payload` is at most [`MAX`] bytes.
pub fn encode(kind: u8, payload: &[u8], out: &mut Vec<u8>) {
    debug_assert!(payload.len() <= MAX);
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
}

/// Splits a byte stream, received in arbitrary pieces, into records.
#[derive(Default)]
pub struct Parser {
    buf: Vec<u8>,
    pos: usize,
}

impl Parser {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.drain(..self.pos);
        self.pos = 0;
        self.buf.extend_from_slice(bytes);
    }
}

impl Iterator for Parser {
    type Item = (u8, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        let rest = &self.buf[self.pos..];
        let header = rest.get(..HEADER)?;
        let len = u16::from_be_bytes([header[1], header[2]]) as usize;
        let payload = rest.get(HEADER..HEADER + len)?.to_vec();
        self.pos += HEADER + len;
        Some((header[0], payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_survive_any_split() {
        let mut stream = Vec::new();
        encode(CONTROL, b"hello", &mut stream);
        encode(DATAGRAM, &[7; 300], &mut stream);
        encode(CONTROL, b"", &mut stream);
        encode(CLOSE, &[0, 0, 0, 1], &mut stream);
        assert_eq!(&stream[..8], &[0, 0, 5, b'h', b'e', b'l', b'l', b'o']);
        assert_eq!(&stream[8..11], &[1, 1, 44]);
        let want = vec![
            (CONTROL, b"hello".to_vec()),
            (DATAGRAM, vec![7; 300]),
            (CONTROL, vec![]),
            (CLOSE, vec![0, 0, 0, 1]),
        ];
        for piece in [1, 2, 3, 7, 64, stream.len()] {
            let mut p = Parser::default();
            let mut got = Vec::new();
            for c in stream.chunks(piece) {
                p.push(c);
                // bounded: a parser that never ends must fail, not fill memory
                got.extend(p.by_ref().take(want.len() + 1));
            }
            assert_eq!(got, want, "pieces of {piece}");
            assert_eq!(p.buf.len(), p.pos, "nothing left over");
        }
    }

    #[test]
    fn the_largest_payload_fits() {
        let mut r = Vec::new();
        encode(DATAGRAM, &vec![1; MAX], &mut r);
        let mut p = Parser::default();
        p.push(&r);
        assert_eq!(p.next().map(|(k, b)| (k, b.len())), Some((DATAGRAM, MAX)));
        assert_eq!(p.next(), None);
    }
}
