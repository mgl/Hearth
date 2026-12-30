//! Voice messages: recorded and played, outside or during a call.

use super::alerts::Ring;
use super::*;

/// Shorter recordings are a slip of the finger: dropped.
const MIN_VOICE_MS: u32 = 500;

/// Voice messages being recorded or played.
#[derive(Default)]
pub(super) struct Notes {
    /// Sound devices opened for them outside a call (a call's are used
    /// during one).
    pub(super) audio: Option<AudioEngine>,
    /// `audio` has the microphone open.
    pub(super) mic: bool,
    pub(super) recording: Option<(ConvId, Option<String>)>,
    /// A recording being finished, for this conversation.
    pub(super) finishing: Option<(ConvId, Option<String>)>,
    pub(super) playing: Option<(ConvId, MsgId)>,
    /// Waiting for this message's file to start playing.
    pub(super) fetching: Option<(ConvId, MsgId)>,
    pub(super) ring: Ring,
    /// The last of the app's sounds, until it is over.
    pub(super) sound: Option<Sound>,
    /// When it should have been over for long.
    pub(super) sound_until: Option<Instant>,
}

impl Notes {
    /// No voice message is being recorded or played.
    pub(super) fn idle(&self) -> bool {
        self.recording.is_none()
            && self.finishing.is_none()
            && self.playing.is_none()
            && self.fetching.is_none()
    }

    /// Whether something records, plays or rings, which has to be followed.
    pub(super) fn is_busy(&self) -> bool {
        !self.idle() || self.ring != Ring::Off || self.sound.is_some()
    }
}

impl Engine {
    /// The sound devices for voice messages: the call's during one, else
    /// opened on demand.
    pub(super) fn note_audio(&mut self, mic: bool) -> Result<&AudioEngine, Text> {
        if !AudioEngine::VOICE_MESSAGES {
            return Err(text!(
                "Voice messages are not available in this version yet."
            ));
        }
        if let Some(c) = &self.call {
            return c
                .audio
                .as_ref()
                .ok_or_else(|| text!("Sound is not working."));
        }
        if mic && !self.notes.mic {
            self.notes.audio = None; // opened to play: reopened with the microphone
        }
        if self.notes.audio.is_none() {
            let (audio, error) = self.start_audio(mic);
            self.notes.mic = mic;
            self.notes.audio = Some(audio.ok_or_else(|| {
                format!(
                    "Could not open the sound devices: {}",
                    error.unwrap_or_default()
                )
            })?);
        }
        Ok(self.notes.audio.as_ref().unwrap())
    }

    /// Close the devices opened for voice messages once nothing uses them.
    pub(super) fn release_note_audio(&mut self) {
        if self.notes.idle() && self.notes.ring != Ring::On && self.notes.sound.is_none() {
            self.notes.audio = None;
        }
    }

    pub(super) fn record_voice(&mut self, conv: ConvId, channel: Option<String>) {
        if self.call.is_some() {
            self.error(text!("End the call to record a voice message."));
            return;
        }
        if self.notes.recording.is_some() {
            self.stop_recording(false);
        }
        self.stop_voice();
        let started = self
            .note_audio(true)
            .and_then(|a| a.start_recording().map_err(|e| format!("{e:#}").into()));
        match started {
            Ok(()) => {
                self.notes.recording = Some((conv, channel));
                self.emit(Event::Recording(Some(RecordingView { conv, ms: 0 })));
            }
            Err(e) => {
                self.error(e);
                self.release_note_audio();
            }
        }
    }

    /// Stop recording; a message kept comes back as `Internal::Recorded`.
    pub(super) fn stop_recording(&mut self, send: bool) {
        let Some(to) = self.notes.recording.take() else {
            return;
        };
        if let Some(a) = &self.notes.audio {
            a.stop_recording(send);
            if send {
                self.notes.finishing = Some(to);
            }
        }
        self.emit(Event::Recording(None));
        self.release_note_audio();
    }

    pub(super) fn recorded(&mut self, r: Result<Option<(Vec<u8>, u32)>, String>) {
        let Some((conv, channel)) = self.notes.finishing.take() else {
            return;
        };
        match r {
            Ok(Some((data, ms))) if ms >= MIN_VOICE_MS => self.send_voice(conv, channel, data, ms),
            Err(e) => self.error(text!("Could not record: %{error}", error = e)),
            _ => {}
        }
        self.release_note_audio();
    }

    pub(super) fn send_voice(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        data: Vec<u8>,
        ms: u32,
    ) {
        let ms = ms.min(transfer::MAX_VOICE_MS);
        let to = Sending {
            conv,
            channel,
            caption: String::new(),
            reply: None,
            duration_ms: Some(ms),
        };
        self.send_bytes(to, "Voice message.ogg", data, true);
    }

    pub(super) fn play_voice(&mut self, conv: ConvId, id: MsgId) {
        self.stop_voice();
        let cached = match self.uploads.get(&id).map(|u| &u.source) {
            Some(transfer::Source::Memory(data)) => Some(data.to_vec()),
            _ => self
                .st
                .files
                .get(&id)
                .and_then(|f| self.files.get(&f.id()))
                .map(|d| d.to_vec()),
        };
        match cached {
            Some(data) => self.start_playing(conv, id, data),
            None => {
                self.notes.fetching = Some((conv, id));
                self.emit(Event::Playing(Some(PlayingView {
                    conv,
                    id,
                    ms: 0,
                    total_ms: 0,
                })));
                self.fetch_file(conv, id);
            }
        }
    }

    pub(super) fn start_playing(&mut self, conv: ConvId, id: MsgId, data: Vec<u8>) {
        match self.note_audio(false) {
            Ok(a) => {
                a.play(data, 1.0);
                self.notes.sound = None;
                self.notes.playing = Some((conv, id));
            }
            Err(e) => {
                self.emit(Event::Playing(None));
                self.error(e);
                self.release_note_audio();
            }
        }
    }

    /// What plays voice messages, if open.
    pub(super) fn note_player(&self) -> Option<&AudioEngine> {
        match &self.call {
            Some(c) => c.audio.as_ref(),
            None => self.notes.audio.as_ref(),
        }
    }

    pub(super) fn stop_playing(&mut self) {
        self.notes.sound = None;
        if let Some(a) = self.note_player() {
            a.stop_playing();
        }
    }

    pub(super) fn stop_voice(&mut self) {
        // both taken: `or` evaluates its argument
        let was = self
            .notes
            .playing
            .take()
            .or(self.notes.fetching.take())
            .is_some();
        self.stop_playing();
        if was {
            self.emit(Event::Playing(None));
        }
        self.release_note_audio();
    }

    /// Drop what is recorded and stop playing (a call starts).
    pub(super) fn end_notes(&mut self) {
        if self.notes.recording.is_some() {
            self.stop_recording(false);
        }
        self.stop_voice();
        self.notes.finishing = None;
        self.notes.audio = None;
    }

    /// Tell the UI how far recording and playback are, a few times a second.
    pub(super) fn notes_progress(&mut self) {
        if let Some((conv, _)) = self.notes.recording {
            match self.notes.audio.as_ref().and_then(|a| a.recording_ms()) {
                Some((ms, false)) => self.emit(Event::Recording(Some(RecordingView { conv, ms }))),
                // full (ten minutes): send it
                Some((_, true)) => self.stop_recording(true),
                None => self.stop_recording(false),
            }
        }
        if let Some((conv, id)) = self.notes.playing {
            match self.note_player().and_then(|a| a.playing()) {
                Some((ms, total_ms)) => self.emit(Event::Playing(Some(PlayingView {
                    conv,
                    id,
                    ms,
                    total_ms,
                }))),
                None => self.stop_voice(),
            }
        }
    }
}
