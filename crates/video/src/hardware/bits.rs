//! What is common to the codecs: how their headers are read, and what they
//! say of a video.

use crate::Codec;
use crate::picture::Colors;

/// What has to be known of a video to open a decoder for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sequence {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub colors: Colors,
    /// What it needs of a decoder, as AV1's `seq_level_idx` and `seq_tier`
    /// say it. Zero for the other codecs, whose header is enough.
    pub level: u8,
    pub tier: bool,
    /// The whole sequence header, or the parameter sets, each after a start
    /// code.
    pub header: Vec<u8>,
}

/// Bits, the highest of each byte first.
pub struct Reader<'a> {
    pub data: &'a [u8],
    pub at: usize,
}

impl Reader<'_> {
    pub fn bit(&mut self) -> Option<bool> {
        let byte = self.data.get(self.at / 8)?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(bit == 1)
    }

    pub fn bits(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |v, _| Some(v * 2 + u32::from(self.bit()?)))
    }
}
