//! Systems whose cards do not encode AV1.

use super::Open;

pub fn encoders() -> Vec<(String, Open)> {
    Vec::new()
}

pub fn decoders() -> Vec<(String, super::OpenDecoder)> {
    Vec::new()
}
