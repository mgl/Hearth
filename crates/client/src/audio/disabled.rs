//! Builds without audio (the `audio` feature off): calls connect but are
//! silent, and there are no voice messages.

use crate::api::{DeviceChoice, Event};
use crate::engine::Internal;
use crate::media::MediaShared;
use anyhow::{Result, anyhow};
use std::sync::Arc;
use tokio::sync::mpsc;

pub struct AudioEngine;

impl AudioEngine {
    pub const RESTART_ON_DEVICE_CHANGE: bool = false;
    pub const VOICE_MESSAGES: bool = false;

    // Voice messages: never called, `VOICE_MESSAGES` is false.
    pub fn start_recording(&self) -> Result<()> {
        Ok(())
    }
    pub fn recording_ms(&self) -> Option<(u32, bool)> {
        None
    }
    pub fn stop_recording(&self) -> Result<Option<(Vec<u8>, u32)>> {
        Ok(None)
    }
    pub fn play(&self, _file: Vec<u8>) {}
    pub fn stop_playing(&self) {}
    pub fn playing(&self) -> Option<(u32, u32)> {
        None
    }

    pub fn start(
        _media: Arc<MediaShared>,
        _events: async_channel::Sender<Event>,
        _internal: mpsc::UnboundedSender<Internal>,
        _devices: &DeviceChoice,
    ) -> Result<Self> {
        Err(anyhow!("audio support not compiled in"))
    }
}

pub fn list_devices(events: async_channel::Sender<Event>) {
    let _ = events.try_send(Event::AudioDevices {
        inputs: Vec::new(),
        outputs: Vec::new(),
    });
}
