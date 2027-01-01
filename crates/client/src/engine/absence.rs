//! Who left their computer in a call does not look at its videos: after a
//! while without them, those of the others stop coming and our camera is
//! paused, until they are back. Voices go on, and so does a screen we share:
//! others may look at it.

use super::*;
use crate::idle;

/// The user is told so long before.
const WARNING: Duration = Duration::from_secs(60);
/// Someone may look at a screen for long without touching anything.
const WATCHING: Duration = Duration::from_secs(3600);
/// How often the system is asked whether the computer is used: before the
/// user is said to be absent, then until they are back.
const ASK_EVERY: Duration = Duration::from_secs(10);
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// Someone who speaks this loud into their microphone is there.
const VOICE: f32 = 0.02;

#[derive(Clone)]
pub(super) struct Absent {
    pub(super) state: Absence,
    /// Since when it is.
    since: Instant,
    /// When the user last did something.
    seen: Instant,
    asked: Instant,
    /// Something was not shown.
    missed: bool,
}

impl Absent {
    /// In a call that starts, they are there.
    pub(super) fn new() -> Self {
        let now = Instant::now();
        Self {
            state: Absence::Here,
            since: now,
            seen: now,
            asked: now,
            missed: false,
        }
    }
}

impl Engine {
    /// Apply whether someone looks at the videos: here, and at the relay,
    /// which then sends them or not.
    pub(super) fn look(&mut self) {
        let video = &self.media.video;
        let before = video.watched();
        video.watch(self.watched);
        video.set_absent(self.call.is_some() && self.absence.state == Absence::Absent);
        let on = video.watched();
        if on != before && self.call.is_some() {
            self.anon.send(ClientMsg::WatchVideos(on));
        }
    }

    /// In a room we just entered, the relay thinks that we look.
    pub(super) fn say_if_looking(&self) {
        if !self.media.video.watched() {
            self.anon.send(ClientMsg::WatchVideos(false));
        }
    }

    /// Ask the system for how long the computer has not been used.
    pub(super) fn ask_system(&self) {
        // not in tests
        if self.audio_enabled && self.st.preferences.absent_after.is_some() {
            let tx = self.internal_tx.clone();
            rt::spawn(async move {
                let _ = tx.send(Internal::Unused(idle::unused().await));
            });
        }
    }

    pub(super) fn unused(&mut self, unused: Option<Duration>, now: Instant) {
        if let Some(at) = unused.and_then(|d| now.checked_sub(d))
            && at > self.absence.seen
        {
            self.absence.seen = at;
            self.follow_absence(now);
        }
    }

    pub(super) fn present(&mut self) {
        self.present_at(Instant::now());
    }

    fn present_at(&mut self, now: Instant) {
        self.absence.seen = now;
        self.follow_absence(now);
    }

    /// How long without the user means that they are absent.
    fn patience(&self) -> Option<Duration> {
        let after = self.st.preferences.absent_after?;
        let after = Duration::from_secs(60 * u64::from(after)).max(2 * WARNING);
        let theirs = self.media.video.theirs();
        let screen = self.watched && theirs.iter().any(|(_, s, _)| *s == Source::Screen);
        Some(if screen { after.max(WATCHING) } else { after })
    }

    pub(super) fn follow_absence(&mut self, now: Instant) {
        if self.call.is_none() {
            return;
        }
        if f32::from_bits(self.media.mic_level.load(Ordering::Relaxed)) > VOICE {
            self.absence.seen = now;
        }
        let video = &self.media.video;
        let shown = video.is_on(Source::Camera) || self.watched && video.receiving();
        let patience = self.patience();
        let a = &mut self.absence;
        let gone = now.duration_since(a.seen);
        let lasts = now.duration_since(a.since);
        let next = match (a.state, patience) {
            (_, None) => Absence::Here,
            // once absent, a screen that someone starts to show changes nothing
            (Absence::Absent, _) if a.seen <= a.since => Absence::Absent,
            (_, Some(p)) if gone + WARNING < p || !shown => Absence::Here,
            (Absence::Soon, _) if lasts >= WARNING => Absence::Absent,
            _ => Absence::Soon,
        };
        a.missed |= next == Absence::Absent && shown;
        let every = match next {
            Absence::Here => ASK_EVERY,
            _ => ASK_AGAIN,
        };
        let near = patience.is_some_and(|p| gone + WARNING + ASK_EVERY >= p);
        let ask = near && now.duration_since(a.asked) >= every;
        if ask {
            a.asked = now;
        }
        if next != a.state {
            (a.state, a.since) = (next, now);
            let back = next == Absence::Here && std::mem::take(&mut a.missed);
            self.look();
            if back {
                self.emit(Event::Notice(text!(
                    "While you were away, the videos of the call were paused."
                )));
            }
            self.emit_call();
        }
        if ask {
            self.ask_system();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, PEER};
    use super::*;
    use hearth_proto::media::{MediaKind, Version};
    use hearth_video::packet::Control;
    use hearth_video::packet::Sent;

    const MIN: u64 = 60;

    struct Test {
        b: Bench,
        start: Instant,
    }

    impl Test {
        /// In a call whose videos stop after 10 minutes.
        fn new(what: &str) -> Self {
            let mut b = Bench::new(what);
            b.friend();
            b.e.command(Command::StartCall(*PEER));
            let start = b.e.absence.seen;
            let mut t = Self { b, start };
            t.said();
            t.told();
            t
        }

        fn they_show(&self, camera: bool, screen: bool) {
            let c = Control::Showing {
                camera: camera.then(Sent::default),
                screen: screen.then(Sent::default),
            };
            let video = &self.b.e.media.video;
            video.on_packet(*PEER, (MediaKind::Control, Version::Only), c.write());
        }

        /// `secs` after the start.
        fn at(&mut self, secs: u64) -> Absence {
            let now = self.start + Duration::from_secs(secs);
            self.b.e.follow_absence(now);
            self.b.e.absence.state
        }

        /// They do something then.
        fn back(&mut self, secs: u64) {
            self.b.e.present_at(self.start + Duration::from_secs(secs));
        }

        /// What the relay was told of whether we look.
        fn said(&mut self) -> Vec<bool> {
            std::iter::from_fn(|| self.b.anon_out.try_recv().ok())
                .filter_map(|m| match m {
                    ClientMsg::WatchVideos(on) => Some(on),
                    _ => None,
                })
                .collect()
        }

        /// The absences of the call that were told, and how many notices.
        fn told(&mut self) -> (Vec<Absence>, usize) {
            let told: Vec<_> = std::iter::from_fn(|| self.b.events.try_recv().ok()).collect();
            let calls = told.iter().filter_map(|e| match e {
                Event::Call(Some(c)) => Some(c.absence),
                _ => None,
            });
            let notices = told.iter().filter(|e| matches!(e, Event::Notice(_)));
            (calls.collect(), notices.count())
        }
    }

    #[tokio::test]
    async fn the_videos_stop_without_the_user_who_is_warned_and_come_back_with_them() {
        use Absence::*;
        let mut t = Test::new("absent");
        t.they_show(true, false);
        assert_eq!(t.at(9 * MIN - 1), Here);
        assert_eq!(t.told(), (vec![], 0));
        assert_eq!(t.at(9 * MIN), Soon);
        assert_eq!(t.at(10 * MIN - 1), Soon);
        assert_eq!(t.told(), (vec![Soon], 0));
        assert!(t.said().is_empty() && t.b.e.media.video.watched());
        assert_eq!(t.at(10 * MIN), Absent);
        assert_eq!(t.at(20 * MIN), Absent);
        assert_eq!((t.told(), t.said()), ((vec![Absent], 0), vec![false]));
        assert!(!t.b.e.media.video.watched());
        // a screen now changes nothing
        t.they_show(true, true);
        assert_eq!(t.at(21 * MIN), Absent);

        t.back(22 * MIN);
        assert_eq!(t.b.e.absence.state, Here);
        assert_eq!((t.told(), t.said()), ((vec![Here], 1), vec![true]));
        assert!(t.b.e.media.video.watched());
    }

    #[tokio::test]
    async fn the_system_is_asked_near_an_absence_then_more_often() {
        let mut t = Test::new("asked");
        t.they_show(true, false);
        let mut asked = |from: u64, to: u64| -> Vec<u64> {
            let asks = (from..to).filter(|s| {
                t.at(*s);
                t.b.e.absence.asked == t.start + Duration::from_secs(*s)
            });
            asks.collect()
        };
        assert_eq!(asked(1, 9 * MIN), [530], "10 s before they are warned");
        let soon: Vec<_> = (9 * MIN..11 * MIN).collect();
        assert_eq!(asked(9 * MIN, 11 * MIN), soon, "each second");
        // they are there, and nothing is shown any more
        t.back(11 * MIN);
        t.they_show(false, false);
        let mut asked = |s: u64| {
            t.at(s);
            t.b.e.absence.asked == t.start + Duration::from_secs(s)
        };
        let near = 11 * MIN + 530;
        assert!(!asked(near - 1) && asked(near));
        assert!(!asked(near + 9) && asked(near + 10));
    }

    #[tokio::test]
    async fn a_sign_of_the_user_starts_the_count_again() {
        use Absence::*;
        let mut t = Test::new("signs");
        t.they_show(true, false);
        assert_eq!(t.at(9 * MIN), Soon);
        // the system knows better, or not
        let now = t.start + Duration::from_secs(9 * MIN);
        let secs = Duration::from_secs;
        t.b.e.unused(None, now);
        t.b.e.unused(Some(secs(9 * MIN)), now);
        t.b.e.unused(Some(secs(100_000_000_000)), now);
        assert_eq!(t.b.e.absence.state, Soon);
        t.b.e.unused(Some(secs(60)), now);
        assert_eq!(t.b.e.absence.state, Here);
        assert_eq!(t.told(), (vec![Soon, Here], 0), "nothing was cut");
        assert_eq!(t.at(17 * MIN - 1), Here);
        assert_eq!(t.at(17 * MIN), Soon);
        // they speak
        let mic = |t: &Test, level: f32| {
            let mic = &t.b.e.media.mic_level;
            mic.store(level.to_bits(), Ordering::Relaxed);
        };
        mic(&t, VOICE);
        assert_eq!(t.at(17 * MIN + 1), Soon);
        mic(&t, 0.1);
        assert_eq!(t.at(17 * MIN + 2), Here);
        mic(&t, 0.0);
        assert_eq!(t.at(26 * MIN), Here);
        assert_eq!(t.at(26 * MIN + 2), Soon);
        t.b.e.command(Command::Present);
        assert_eq!(t.b.e.absence.state, Here);
    }

    #[tokio::test]
    async fn who_watches_a_screen_has_an_hour_unless_their_window_is_closed() {
        use Absence::*;
        let mut t = Test::new("screen");
        t.they_show(true, true);
        assert_eq!(t.at(59 * MIN - 1), Here);
        assert_eq!(t.at(59 * MIN), Soon);
        assert_eq!(t.at(60 * MIN), Absent);
        t.back(61 * MIN);
        t.said();
        // nobody looks without a window, and there is nothing to pause
        t.b.e.command(Command::Watch(false));
        assert_eq!(t.said(), [false]);
        assert_eq!(t.at(500 * MIN), Here);
        // but our camera
        t.b.e.media.video.show(Source::Camera, true);
        assert_eq!(t.at(500 * MIN), Soon);
        assert_eq!(t.at(501 * MIN), Absent);
        assert!(!t.b.e.media.video.shows(Source::Camera));
        assert!(t.said().is_empty(), "the relay knows");
        t.b.e.command(Command::Watch(true));
        assert!(t.said().is_empty(), "still absent");
        t.back(502 * MIN);
        assert_eq!(t.said(), [true]);
        assert!(t.b.e.media.video.shows(Source::Camera));
    }

    #[tokio::test]
    async fn nothing_is_paused_without_a_video_or_when_it_is_not_wanted() {
        use Absence::*;
        let mut t = Test::new("no-video");
        assert_eq!(t.at(500 * MIN), Here);
        t.they_show(true, false);
        assert_eq!(t.at(500 * MIN), Soon, "a warning all the same");
        t.they_show(false, false);
        assert_eq!(t.at(500 * MIN), Here);
        t.they_show(true, false);
        let wish = |t: &Test, absent_after| {
            let preferences = t.b.e.st.preferences.clone();
            Command::SetPreferences(Preferences {
                absent_after,
                ..preferences
            })
        };
        let never = wish(&t, None);
        t.b.e.command(never);
        assert_eq!(t.at(500 * MIN), Here);
        let soon = wish(&t, Some(0));
        t.b.e.command(soon);
        t.start = t.b.e.absence.seen;
        assert_eq!(t.at(59), Here, "two minutes at least");
        assert_eq!(t.at(60), Soon);
        assert_eq!(t.at(120), Absent);
        let never = wish(&t, None);
        t.b.e.command(never);
        assert_eq!(t.b.e.absence.state, Here);
        assert_eq!(t.told().1, 1);
    }

    #[tokio::test]
    async fn an_absence_goes_on_in_the_next_room_of_a_group_and_on_a_new_connection() {
        let mut b = Bench::new("absent-group");
        let g = b.join_group(false);
        b.e.command(Command::JoinVoice(g));
        let start = b.e.absence.seen;
        let mut t = Test { b, start };
        t.b.e.media.video.show(Source::Camera, true);
        t.at(9 * MIN);
        assert_eq!(t.at(10 * MIN), Absence::Absent);
        t.said();
        t.b.e.join_room();
        assert_eq!(t.said(), [false]);
        t.b.e.st.groups.get_mut(&g).unwrap().state.secret = random();
        t.b.e.follow_group_call(g);
        assert_eq!(t.b.e.absence.state, Absence::Absent);
        assert_eq!(t.said(), [false]);
        let video = &t.b.e.media.video;
        assert!(!video.watched() && !video.unseen());
        // another call starts with someone there
        t.b.e.command(Command::LeaveCall);
        t.b.e.command(Command::StartCall(*PEER));
        assert_eq!(t.b.e.absence.state, Absence::Here);
        assert!(t.b.e.media.video.watched() && t.said().is_empty());
    }
}
