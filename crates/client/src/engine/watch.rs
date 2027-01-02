//! Whether a window shows what the core tells. Without one, calls, alerts and
//! sounds go on, and what nobody would see is not worked out: videos are not
//! decoded, nor levels of sound told. A window that opens is told everything
//! from the start.

use super::*;

impl Engine {
    pub(super) fn watch(&mut self, on: bool) {
        self.watched = on;
        self.look();
        if !on {
            // their controls went with the window
            if self.notes.recording.is_some() {
                self.stop_recording(false);
            }
            self.end_trial();
            self.stop_voice();
            self.cancel_linking();
            return;
        }
        self.emit(Event::Ready(Box::new(self.snapshot())));
        self.emit(Event::Connection(self.conn.clone()));
        self.emit(Event::MaxFile(self.max_file));
        if let Some(keep) = self.relay_keeps {
            self.emit(Event::KeepsMessages(keep));
        }
        if let Some(keep) = self.relay_keeps_files {
            self.emit(Event::KeepsFiles(keep));
        }
        if self.relay_health != Health::default() {
            self.emit(Event::RelayHealth(self.relay_health.clone()));
        }
        for p in self.people_heard() {
            self.emit_presence(&p);
        }
        for (call, (from, _)) in &self.ringing {
            let (call, from) = (*call, *from);
            self.emit(Event::IncomingCall { call, from });
        }
        self.emit_call();
        self.tell_rounds();
        self.emit(Event::Preparing(self.opening.files));
    }

    /// How the connection is doing. How long the relay takes to answer, which
    /// changes all the time, only matters to who sees it.
    pub(super) fn tell_connection(&mut self, conn: ConnState) {
        let up = |c: &ConnState| matches!(c, ConnState::Connected { .. });
        let same = up(&self.conn) && up(&conn);
        self.conn = conn;
        if self.watched || !same {
            self.emit(Event::Connection(self.conn.clone()));
        }
    }

    /// Whether something is to be done at the next tick. Otherwise the core
    /// sleeps until something comes.
    pub(super) fn is_busy(&self) -> bool {
        self.dirty
            || !self.held.is_empty()
            || self.send_again.is_some()
            || !self.newcomers.is_empty()
            // nothing moves without the relay
            || self.anon_connected && !self.rounds.is_empty()
            || self.call.is_some()
            || !self.ringing.is_empty()
            || self.notes.is_busy()
            || self.told.values().any(Told::has_more)
            || self.burst.has_more()
            || self.statuses.has_due()
            || self.receipts.has_more()
            || self.typing.is_busy()
            || self.wishes.has_more()
    }

    /// What is looked at a few times a second.
    pub(super) fn tick(&mut self) {
        self.send_more();
        self.name_newcomers(Some(Instant::now()));
        self.rounds_go_on(Instant::now());
        self.notes_progress();
        self.ring();
        self.sounds_progress();
        self.alert_more();
        self.talk_ends();
        self.say_sizes(Instant::now());
        self.heard_again(Instant::now());
        self.follow_absence(Instant::now());
        self.forget_old_keys();
        self.tell_some();
        self.tell_read(RECEIPTS_WAIT);
        self.typing_goes_on(Instant::now());
        self.grant_wishes(Instant::now());
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::*;
    use crate::content::Message;

    fn told(b: &mut Bench) -> Vec<Event> {
        std::iter::from_fn(|| b.events.try_recv().ok()).collect()
    }

    fn connected(rtt_ms: u32) -> ConnState {
        ConnState::Connected { rtt_ms, tcp: false }
    }

    #[tokio::test]
    async fn a_window_that_opens_is_told_everything() {
        let mut b = Bench::new("watch");
        b.friend();
        b.e.command(Command::Watch(false));
        assert!(b.e.media.video.unseen());
        b.e.tell_connection(connected(20));
        b.e.back_after(3600, 1);
        b.e.relay_does(Health {
            trouble: Some(Trouble::Slow),
            maintenance: None,
        });
        let call = random();
        b.e.direct(
            *PEER,
            0,
            DirectContent::Message(Message::text(random(), 0, "hello".into())),
        );
        b.e.peer_calls(*PEER, now_millis(), call);
        b.e.command(Command::StartCall(*PEER));
        b.e.opening.files = 2;
        told(&mut b);

        b.e.command(Command::Watch(true));
        assert!(!b.e.media.video.unseen());
        let told = told(&mut b);
        let Event::Ready(s) = &told[0] else {
            panic!("the whole state comes first");
        };
        assert_eq!(s.contacts.len(), 1);
        assert_eq!(s.history[0].1.last().unwrap().body, "hello");
        let has = |f: fn(&Event) -> bool| told.iter().any(f);
        assert!(told.iter().any(
            |e| matches!(e, Event::IncomingCall { call: c, from } if *c == call && *from == *PEER)
        ));
        assert!(has(|e| matches!(
            e,
            Event::Connection(ConnState::Connected { rtt_ms: 20, .. })
        )));
        assert!(has(|e| matches!(e, Event::MaxFile(MAX_FILE))));
        assert!(has(|e| matches!(e, Event::Preparing(2))));
        assert!(has(|e| matches!(e, Event::KeepsMessages(3600))));
        assert!(has(
            |e| matches!(e, Event::RelayHealth(h) if h.trouble == Some(Trouble::Slow))
        ));
        assert!(has(
            |e| matches!(e, Event::Call(Some(c)) if c.conv == *DIRECT)
        ));
    }

    #[tokio::test]
    async fn without_a_window_only_a_change_of_connection_is_told() {
        let mut b = Bench::new("watch-connection");
        let count = |b: &mut Bench, conn| {
            told(b);
            b.e.tell_connection(conn);
            told(b).len()
        };
        assert_eq!(count(&mut b, connected(10)), 1);
        assert_eq!(count(&mut b, connected(11)), 1);
        b.e.command(Command::Watch(false));
        assert_eq!(count(&mut b, connected(12)), 0);
        assert_eq!(count(&mut b, ConnState::Connecting { attempt: 1 }), 1);
        assert_eq!(count(&mut b, connected(13)), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_core_sleeps_once_nothing_is_left_to_do() {
        let mut b = Bench::new("watch-idle");
        b.friend();
        let rests = |b: &mut Bench| {
            b.e.tick();
            !b.e.is_busy()
        };
        assert!(b.e.is_busy(), "to be saved");
        assert!(rests(&mut b));

        b.e.held.acks.push(1);
        assert!(b.e.is_busy(), "to be acknowledged");
        b.e.held.acks.clear();
        assert!(!b.e.is_busy());

        let text = |b: &mut Bench| {
            let m = Message::text(random(), 0, "hello".into());
            b.e.direct(*PEER, 0, DirectContent::Message(m));
            b.e.dirty = false;
            b.e.held.acks.clear();
        };
        text(&mut b);
        assert!(rests(&mut b), "told at once");
        text(&mut b);
        assert!(b.e.is_busy(), "to be told later");
        b.e.told.clear();
        assert!(!b.e.is_busy());

        b.e.command(Command::SetReceipts(true));
        b.e.command(Command::MarkRead(*DIRECT));
        b.e.dirty = false;
        assert!(b.e.is_busy(), "the author is to know that it was read");
        b.e.receipts = Default::default();
        assert!(!b.e.is_busy());

        b.e.ringing.insert(random(), (*PEER, Instant::now()));
        assert!(b.e.is_busy(), "rings");
        b.e.ringing.clear();
        b.e.notes.ring = super::super::alerts::Ring::On;
        assert!(b.e.is_busy(), "to stop ringing");
        b.e.notes.ring = Default::default();
        b.e.notes.sound = Some(Sound::Message);
        assert!(b.e.is_busy(), "to close the sound devices");
        b.e.notes.sound = None;
        b.e.notes.playing = Some((*DIRECT, random()));
        assert!(b.e.is_busy(), "to follow what plays");
        b.e.notes.playing = None;
        assert!(!b.e.is_busy());

        b.e.command(Command::StartCall(*PEER));
        b.e.dirty = false;
        b.e.held = Held::default();
        assert!(b.e.is_busy(), "in a call");
    }

    #[tokio::test]
    async fn what_the_window_controlled_ends_with_it() {
        let mut b = Bench::new("watch-ends");
        b.e.notes.recording = Some((*DIRECT, None));
        b.e.notes.playing = Some((*DIRECT, random()));
        b.e.command(Command::Watch(false));
        assert!(b.e.notes.recording.is_none() && b.e.notes.playing.is_none());
    }
}
