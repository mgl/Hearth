//! Systems whose cards are not used.

use super::{Open, OpenDecoder};
use crate::Codec;

pub fn encoders(_: Codec) -> Vec<(String, Open)> {
    Vec::new()
}

pub fn decoders(_: Codec) -> Vec<(String, OpenDecoder)> {
    Vec::new()
}
