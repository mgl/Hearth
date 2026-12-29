//! The short sounds of the app: a call goes out, someone joins or leaves it,
//! it ends, a message arrives. They go after everything else that plays.

use super::alerts::Ring;
use super::*;

/// None lasts that long: past it, the device takes no sound, and closes.
const STUCK: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sound {
    /// Over and over, until they answer.
    Calling,
    Joined,
    Left,
    Ended,
    Message,
}

impl Sound {
    /// Made by `cargo run -p hearth-voice --example sounds`.
    fn file(self) -> &'static [u8] {
        match self {
            Self::Calling => include_bytes!("../../assets/calling.ogg"),
            Self::Joined => include_bytes!("../../assets/joined.ogg"),
            Self::Left => include_bytes!("../../assets/left.ogg"),
            Self::Ended => include_bytes!("../../assets/ended.ogg"),
            Self::Message => include_bytes!("../../assets/message.ogg"),
        }
    }
}

impl Engine {
    fn plays(&self) -> bool {
        self.note_player().is_some_and(|a| a.playing().is_some())
    }

    pub(super) fn sound(&mut self, sound: Sound) {
        let wanted = match sound {
            Sound::Message => self.st.alerts.message_sound && !self.st.alerts.do_not_disturb,
            _ => self.st.alerts.call_sounds,
        };
        if !wanted || !self.notes.idle() || self.notes.ring == Ring::On {
            return;
        }
        // in a call, a message does not cut what tells of the call
        if sound == Sound::Message && self.call.is_some() {
            return;
        }
        let gain = self.st.alerts.gain();
        self.notes.sound = match self.note_audio(false) {
            Ok(a) => {
                a.play(sound.file().to_vec(), gain);
                self.notes.sound_until = Some(Instant::now() + STUCK);
                Some(sound)
            }
            Err(e) => {
                tracing::trace!("no sound: {e}");
                None
            }
        };
    }

    /// A few times a second: close what the last sound needed once it is
    /// over, and play the one of a call that nobody has answered yet again.
    pub(super) fn sounds_progress(&mut self) {
        let stuck = self.notes.sound_until.is_some_and(|t| t <= Instant::now());
        if self.notes.sound.is_some() && (stuck || !self.plays()) {
            if let Some(a) = self.note_player().filter(|_| stuck) {
                a.stop_playing();
            }
            self.notes.sound = None;
            self.release_note_audio();
        }
        let calling = |c: &Call| c.phase == CallPhase::Outgoing;
        if self.call.as_ref().is_some_and(calling) && !self.plays() {
            self.sound(Sound::Calling);
        }
    }

    /// Who is in the call changed.
    pub(super) fn sound_of_peers(&mut self, joined: bool, left: bool) {
        if joined {
            self.sound(Sound::Joined);
        } else if left {
            self.sound(Sound::Left);
        }
    }

    /// Leave the call because it is over, not for another one.
    pub(super) fn end_call(&mut self) {
        if self.call.is_some() {
            self.leave_call();
            self.sound(Sound::Ended);
        }
    }
}

#[cfg(all(test, native_audio))]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::*;
    use crate::api::AlertSettings;
    use crate::calls;

    fn audio(b: &Bench) -> AudioEngine {
        AudioEngine::without_devices(b.e.events.clone(), b.e.internal_tx.clone())
    }

    /// In a call with a friend who has not answered.
    fn calling(name: &str) -> Bench {
        let mut b = Bench::new(name);
        b.friend();
        b.e.command(Command::StartCall(*PEER));
        b.e.call.as_mut().unwrap().audio = Some(audio(&b));
        b
    }

    /// What plays comes to its end.
    fn ends(b: &Bench) {
        b.e.note_player().unwrap().stop_playing();
    }

    fn answered(b: &mut Bench) {
        let c = b.e.call.as_ref().unwrap();
        let (room, member) = (c.room, calls::member(&c.id, &PEER));
        b.e.room_peers(room, vec![member]);
    }

    #[tokio::test]
    async fn a_call_sounds_until_they_answer() {
        let mut b = calling("sound-calling");
        b.e.sounds_progress();
        assert_eq!(b.e.notes.sound, Some(Sound::Calling));
        assert!(b.e.plays());
        ends(&b);
        b.e.sounds_progress();
        assert!(b.e.plays(), "again");

        answered(&mut b);
        assert_eq!(b.e.notes.sound, Some(Sound::Joined));
        b.e.sounds_progress();
        assert_eq!(b.e.notes.sound, Some(Sound::Joined), "until it ends");
        ends(&b);
        b.e.sounds_progress();
        assert_eq!(b.e.notes.sound, None);
        assert!(!b.e.plays());

        answered(&mut b);
        assert_eq!(b.e.notes.sound, None, "nobody else came or went");
    }

    #[tokio::test]
    async fn the_devices_stay_open_for_what_uses_them() {
        let mut b = Bench::new("sound-devices");
        b.friend();
        let kept = |b: &mut Bench| {
            b.e.notes.audio = Some(audio(b));
            b.e.release_note_audio();
            b.e.notes.audio.is_some()
        };
        assert!(!kept(&mut b));
        b.e.notes.sound = Some(Sound::Message);
        assert!(kept(&mut b));
        b.e.notes.sound = None;
        b.e.notes.ring = Ring::On;
        assert!(kept(&mut b));
        b.e.notes.ring = Ring::Off;
        b.e.notes.recording = Some((*DIRECT, None));
        assert!(kept(&mut b));
    }

    #[tokio::test]
    async fn who_joins_or_leaves_is_heard() {
        let mut b = calling("sound-peers");
        b.e.sound_of_peers(false, false);
        assert_eq!(b.e.notes.sound, None);
        b.e.sound_of_peers(false, true);
        assert_eq!(b.e.notes.sound, Some(Sound::Left));
        b.e.sound_of_peers(true, true);
        assert_eq!(b.e.notes.sound, Some(Sound::Joined));
    }

    #[tokio::test]
    async fn the_end_of_a_call_is_heard() {
        let mut b = calling("sound-ended");
        b.e.notes.audio = Some(audio(&b)); // what opens again after the call
        let kept = b.e.notes.audio.take();
        b.e.leave_call();
        b.e.notes.audio = kept;
        b.e.end_call();
        assert_eq!(b.e.notes.sound, None, "there is no call");

        b.e.command(Command::StartCall(*PEER));
        b.e.notes.audio = Some(audio(&b));
        b.e.end_call();
        assert!(b.e.call.is_none());
        assert_eq!(b.e.notes.sound, Some(Sound::Ended));
        b.e.sounds_progress();
        assert!(b.e.notes.audio.is_some(), "until it ends");
        ends(&b);
        b.e.sounds_progress();
        assert!(b.e.notes.audio.is_none(), "the devices are closed");
    }

    /// Else the app would wait for the end of the sound, and draw, for ever.
    #[tokio::test]
    async fn a_device_that_takes_no_sound_is_closed() {
        let mut b = Bench::new("sound-stuck");
        b.friend();
        b.e.notes.audio = Some(audio(&b));
        b.e.sound(Sound::Message);
        b.e.sounds_progress();
        assert!(b.e.notes.audio.is_some() && b.e.plays());
        b.e.notes.sound_until = Some(Instant::now());
        b.e.sounds_progress();
        assert_eq!(b.e.notes.sound, None);
        assert!(b.e.notes.audio.is_none());
    }

    #[tokio::test]
    async fn sounds_stay_silent_when_asked_to() {
        let mut b = Bench::new("sound-off");
        b.friend();
        b.e.notes.audio = Some(audio(&b));
        let mut heard = |set: fn(&mut AlertSettings), sound| {
            b.e.st.alerts = AlertSettings::default();
            set(&mut b.e.st.alerts);
            b.e.notes.sound = None;
            b.e.sound(sound);
            b.e.notes.sound.is_some()
        };
        assert!(heard(|_| {}, Sound::Message));
        assert!(heard(|_| {}, Sound::Joined));
        assert!(!heard(|a| a.message_sound = false, Sound::Message));
        assert!(heard(|a| a.message_sound = false, Sound::Joined));
        assert!(heard(|a| a.call_sounds = false, Sound::Message));
        assert!(!heard(|a| a.call_sounds = false, Sound::Joined));
        assert!(!heard(|a| a.do_not_disturb = true, Sound::Message));
        assert!(heard(|a| a.do_not_disturb = true, Sound::Joined));
    }

    #[tokio::test]
    async fn sounds_go_after_the_rest() {
        let mut b = Bench::new("sound-after");
        b.friend();
        b.e.notes.audio = Some(audio(&b));
        b.e.notes.recording = Some((*DIRECT, None));
        b.e.sound(Sound::Message);
        assert_eq!(b.e.notes.sound, None, "it would be recorded");
        b.e.notes.recording = None;
        b.e.notes.ring = Ring::On;
        b.e.sound(Sound::Message);
        assert_eq!(b.e.notes.sound, None, "a call rings");
        b.e.notes.ring = Ring::Off;
        b.e.command(Command::MessageSound);
        assert_eq!(b.e.notes.sound, Some(Sound::Message));

        let mut b = calling("sound-in-call");
        b.e.command(Command::MessageSound);
        assert_eq!(b.e.notes.sound, None);
    }

    #[test]
    fn sounds_are_short_and_not_loud() {
        use Sound::*;
        for (sound, ms) in [
            (Calling, 3000),
            (Joined, 600),
            (Left, 600),
            (Ended, 800),
            (Message, 500),
        ] {
            let pcm = hearth_voice::note::decode(sound.file()).unwrap();
            assert_eq!(pcm.len(), ms * 48, "{sound:?}");
            let peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
            assert!((0.08..0.4).contains(&peak), "{sound:?}: {peak}");
        }
    }
}
