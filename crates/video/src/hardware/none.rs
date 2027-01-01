//! Systems whose cards are not used.

use super::{Open, OpenDecoder, OpenFilm};
use crate::Codec;

pub fn encoders(_: Codec) -> Vec<(String, Open)> {
    Vec::new()
}

pub fn decoders(_: Codec) -> Vec<(String, OpenDecoder)> {
    Vec::new()
}

pub fn films(_: Codec) -> Vec<(String, OpenFilm)> {
    Vec::new()
}
