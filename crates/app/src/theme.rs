//! Dark theme (Discord-like palette).

use gpui::{Hsla, Rgba, rgb, rgba};

pub fn rail() -> Rgba { rgb(0x1e1f22) }
pub fn sidebar() -> Rgba { rgb(0x2b2d31) }
pub fn main_bg() -> Rgba { rgb(0x313338) }
pub fn panel() -> Rgba { rgb(0x232428) }
pub fn input_bg() -> Rgba { rgb(0x383a40) }
pub fn hover() -> Rgba { rgba(0x4e505860) }
pub fn active() -> Rgba { rgba(0x4e5058a0) }
pub fn text() -> Rgba { rgb(0xdbdee1) }
pub fn text_strong() -> Rgba { rgb(0xf2f3f5) }
pub fn text_muted() -> Hsla { rgb(0x949ba4).into() }
pub fn muted() -> Rgba { rgb(0x949ba4) }
pub fn accent() -> Rgba { rgb(0x5865f2) }
pub fn accent_hover() -> Rgba { rgb(0x4752c4) }
pub fn green() -> Rgba { rgb(0x23a55a) }
pub fn red() -> Rgba { rgb(0xf23f43) }
pub fn yellow() -> Rgba { rgb(0xf0b232) }
pub fn border() -> Rgba { rgb(0x1f2023) }
pub fn selection() -> Rgba { rgba(0x5865f260) }
pub fn overlay() -> Rgba { rgba(0x000000b0) }

/// Stable per-identity avatar colour.
pub fn avatar(id: &[u8; 32]) -> Rgba {
    const P: [u32; 8] = [0x5865f2, 0x3ba55c, 0xfaa61a, 0xed4245, 0xeb459e, 0x00a8fc, 0x9b59b6, 0x1abc9c];
    rgb(P[(id[0] as usize ^ id[7] as usize) % P.len()])
}
