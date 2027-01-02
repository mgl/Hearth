//! Builds without video (the `video` feature off): that of others is
//! received, and dropped.

use super::{Decode, DecoderFactory, Pictures, What};
use crate::api::Event;
use crate::engine::Internal;
use crate::media::MediaShared;
use clos_proto::IdentityKey;
use clos_video::receive::Frame;
use clos_video::{Codecs, Source};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::sync::mpsc::UnboundedSender;

pub struct Devices {
    internal: UnboundedSender<Internal>,
    asked: [bool; 2],
}

impl Devices {
    pub fn new(
        _media: Arc<MediaShared>,
        _pictures: Arc<Pictures>,
        internal: UnboundedSender<Internal>,
        _real: bool,
    ) -> Self {
        Self {
            internal,
            asked: [false; 2],
        }
    }

    pub fn on(&self, s: Source) -> bool {
        self.asked[s as usize]
    }

    pub fn start(&mut self, what: What) {
        let source = what.source();
        self.asked[source as usize] = true;
        let _ = self.internal.send(Internal::VideoEnded {
            source,
            run: 0,
            error: Some("Video is not part of this build.".into()),
        });
    }

    pub fn stop(&mut self, s: Source) {
        self.asked[s as usize] = false;
    }

    pub fn ended(&mut self, s: Source, _run: u32) -> bool {
        std::mem::take(&mut self.asked[s as usize])
    }
}

#[allow(dead_code)]
pub struct Decoders(pub Arc<Pictures>, pub Arc<AtomicBool>);

impl DecoderFactory for Decoders {
    fn open(&self, _of: IdentityKey, _source: Source) -> Box<dyn Decode> {
        Box::new(Dropped)
    }

    fn reads(&self) -> Codecs {
        Codecs::default()
    }
}

struct Dropped;

impl Decode for Dropped {
    fn frame(&mut self, _: Frame) -> bool {
        true
    }
}

pub fn list_cameras(events: async_channel::Sender<Event>) {
    let _ = events.try_send(Event::Cameras(Vec::new()));
}

pub fn watch_screens(events: async_channel::Sender<Event>) -> Option<super::Watch> {
    let _ = events.try_send(Event::Screens(Vec::new()));
    None
}
