//! Systems where nothing can be captured.

use super::{Device, Format, Screen, Slot};
use std::sync::Arc;

pub type Capture = std::convert::Infallible;
const WHY: &str = "not supported on this system";

pub fn cameras() -> Result<Vec<Device>, String> {
    Ok(Vec::new())
}
pub fn screens() -> Result<Vec<Screen>, String> {
    Ok(Vec::new())
}

pub fn preview(_: &str, _: (u32, u32)) -> Option<super::Small> {
    None
}
pub fn camera(_: Option<&str>, _: Format, _: Arc<Slot>) -> Result<Capture, String> {
    Err(WHY.into())
}
pub fn screen(_: Option<&str>, _: Format, _: Arc<Slot>) -> Result<Option<Capture>, String> {
    Err(WHY.into())
}

pub struct Sound;

pub fn sound(_: Option<&str>, _: super::Listener) -> Result<Sound, String> {
    Err("not here".into())
}
