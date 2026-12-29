//! What reaches a user who looks elsewhere: alerts, which the UI turns into
//! system notifications, and the ringtone.

use super::*;
use crate::api::{Alert, AlertSettings};

/// Least time between two alerts of a conversation: the messages in between
/// make one. It doubles until the user reads them, up to [`ALERT_GAP_MAX`].
const ALERT_GAP: Duration = Duration::from_secs(5);
const ALERT_GAP_MAX: Duration = Duration::from_secs(300);
/// Alerts in a row, of any conversations, before the next ones make one: many
/// people who write at once would bury the screen.
const ALERTS_AT_ONCE: usize = 5;
/// How long they stay in a row.
const BURST: Duration = Duration::from_secs(10);
/// Longest text shown in an alert, in characters.
const ALERT_TEXT: usize = 200;
/// Knocks on wood and a pause (`cargo run -p hearth-voice --example sounds`).
const RINGTONE: &[u8] = include_bytes!("../../assets/ringtone.ogg");

/// The last alert of a conversation.
pub(super) struct Told {
    at: Instant,
    /// Least time before the next.
    gap: Duration,
    /// Messages since, and the alert of the last one.
    more: Option<(u32, Alert)>,
}

/// The last alerts of all, and those that came too soon after them.
#[derive(Default)]
pub(super) struct Burst {
    shown: Vec<Instant>,
    /// For each conversation, or `None` for the requests, how many messages and
    /// the alert of the last one. The last to change is at the end.
    held: Vec<(Option<ConvId>, u32, Alert)>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Ring {
    #[default]
    Off,
    On,
    /// The sound devices would not open: silent until the next call.
    Failed,
}

/// Whether an alert this old still counts among those in a row.
fn in_a_row(age: Duration) -> bool {
    age < BURST
}

/// What one alert says of `n` messages of a conversation, or `n` requests.
fn told_together(key: Option<ConvId>, n: u32, title: Text) -> (Text, Text) {
    match key {
        Some(_) => {
            let n = n.into();
            (
                title,
                Text::counted("1 new message", "%{count} new messages", n),
            )
        }
        None => (
            "Hearth".to_string().into(),
            Text::counted("1 new request", "%{count} new requests", n.into()),
        ),
    }
}

impl Engine {
    pub(super) fn name_of(&self, id: &IdentityKey) -> String {
        let known = self.st.contacts.get(id);
        known.map_or_else(|| short(id), |c| c.name.clone())
    }

    /// Whether a message names us.
    fn mentioned(&self, m: &MessageView) -> bool {
        !crate::mentions::mentions(&m.body, &self.st.display_name).is_empty()
    }

    /// Tell of a message that just arrived. Of a stranger's, only that they
    /// wrote, once: they choose what they write.
    pub(super) fn alert_message(&mut self, m: &MessageView) {
        let mut name = self.name_of(&m.from);
        let (title, asks) = match &m.conv {
            ConvId::Direct(p) => match self.st.contacts.get(p) {
                Some(c) if !c.muted => (name, !c.accepted),
                _ => return,
            },
            ConvId::Group(g) => match self.st.groups.get(g) {
                Some(g)
                    if g.accepted
                        && (!g.muted && !self.st.alerts.only_mentions || self.mentioned(m)) =>
                {
                    let says = g.people.get(&m.from).filter(|p| !p.name.is_empty());
                    if let Some(p) = says.filter(|_| !self.st.contacts.contains_key(&m.from)) {
                        name = format!("{} (?)", p.name); // no one vouches for it
                    }
                    (format!("{name} · {}", g.state.name), false)
                }
                _ => return,
            },
        };
        if asks && self.st.history.get(&m.conv).is_some_and(|h| h.len() > 1) {
            return;
        }
        let body = match &m.attachment {
            _ if m.call.is_some() => text!("Missed call"),
            _ if asks => text!("Wants to talk to you."),
            _ if !self.st.alerts.preview => text!("New message"),
            Some(a) if a.is_voice() => text!("Voice message"),
            Some(a) if m.body.is_empty() => a.name.clone().into(),
            _ => m.body.chars().take(ALERT_TEXT).collect::<String>().into(),
        };
        let key = (!asks).then_some(m.conv);
        let alert = Alert {
            conv: m.conv,
            channel: m.channel.clone(),
            title: title.into(),
            body,
        };
        self.alert(key, 1, alert);
    }

    /// Tell of a stranger's invitation to a group.
    pub(super) fn alert_invitation(&mut self, from: &IdentityKey, g: &GroupId) {
        if let Some(gr) = self.st.groups.get(g).filter(|g| !g.accepted) {
            let alert = Alert {
                conv: ConvId::Group(*g),
                channel: None,
                title: self.name_of(from).into(),
                body: text!("Invites you to “%{group}”.", group = gr.state.name),
            };
            self.alert(None, 1, alert);
        }
    }

    fn alert(&mut self, key: Option<ConvId>, count: u32, a: Alert) {
        if self.st.alerts.do_not_disturb {
            return;
        }
        let gap = match self.told.get_mut(&key) {
            Some(t) if t.at.elapsed() < t.gap => {
                let n = t.more.take().map_or(0, |(n, _)| n) + count;
                t.more = Some((n, a));
                return;
            }
            // not after a long calm
            Some(t) if t.at.elapsed() < 2 * ALERT_GAP_MAX => (2 * t.gap).min(ALERT_GAP_MAX),
            _ => ALERT_GAP,
        };
        let (at, more) = (Instant::now(), None);
        self.told.insert(key, Told { at, gap, more });
        self.show_alert(key, count, a);
    }

    /// Show an alert about `count` messages, unless many just were.
    fn show_alert(&mut self, key: Option<ConvId>, count: u32, a: Alert) {
        let burst = &mut self.burst;
        burst.shown.retain(|at| in_a_row(at.elapsed()));
        if burst.held.is_empty() && burst.shown.len() < ALERTS_AT_ONCE {
            burst.shown.push(Instant::now());
            self.emit(Event::Alert(a));
            return;
        }
        let before = burst.held.iter().position(|(k, ..)| *k == key);
        let before = before.map_or(0, |i| burst.held.remove(i).1);
        burst.held.push((key, before + count, a));
    }

    /// One alert of all those held, once the others are old enough.
    fn alert_burst(&mut self) {
        let burst = &mut self.burst;
        if burst.shown.iter().any(|at| in_a_row(at.elapsed())) {
            return;
        }
        let held = std::mem::take(&mut burst.held);
        let n: u32 = held.iter().map(|(_, n, _)| n).sum();
        let many = held.len();
        let Some((last, _, mut a)) = held.into_iter().next_back() else {
            return;
        };
        burst.shown = vec![Instant::now()];
        if many > 1 {
            a.title = "Hearth".to_string().into();
            a.body = Text::counted(
                "New messages in 1 conversation",
                "New messages in %{count} conversations",
                many as u64,
            );
        } else if n > 1 {
            (a.title, a.body) = told_together(last, n, a.title);
        }
        self.emit(Event::Alert(a));
    }

    /// The messages of a conversation were read, or raise no alert any more.
    pub(super) fn forget_alerts(&mut self, conv: &ConvId) {
        self.told.remove(&Some(*conv));
        self.burst.held.retain(|(key, ..)| *key != Some(*conv));
    }

    /// Alert of the messages that came too soon after the last alert.
    pub(super) fn alert_more(&mut self) {
        let due: Vec<_> = self
            .told
            .iter_mut()
            .filter(|(_, t)| t.at.elapsed() >= t.gap)
            .filter_map(|(key, t)| Some((*key, t.more.take()?)))
            .collect();
        for (key, (n, mut a)) in due {
            match key {
                _ if n == 1 => {}
                _ => (a.title, a.body) = told_together(key, n, a.title),
            }
            self.alert(key, n, a);
        }
        self.alert_burst();
    }

    pub(super) fn set_alerts(&mut self, a: AlertSettings) {
        if a != self.st.alerts {
            self.st.alerts = a;
            self.dirty = true;
            self.told.clear();
            self.burst = Burst::default();
            self.ring();
            self.share_presence();
        }
        self.emit(Event::AlertSettings(a));
    }

    pub(super) fn mute_conv(&mut self, conv: ConvId, muted: bool) {
        let was = match &conv {
            ConvId::Direct(p) => self.st.contacts.get_mut(p).map(|c| &mut c.muted),
            ConvId::Group(g) => self.st.groups.get_mut(g).map(|g| &mut g.muted),
        };
        let Some(was) = was else { return };
        *was = muted;
        self.forget_alerts(&conv);
        self.dirty = true;
        self.emit_conv(&conv);
    }

    /// Ring while someone calls: over and over, or once over a call in
    /// progress. A voice message being recorded or played goes first.
    pub(super) fn ring(&mut self) {
        let alerts = self.st.alerts;
        if self.ringing.is_empty() || alerts.do_not_disturb || !alerts.ring {
            if std::mem::take(&mut self.notes.ring) == Ring::On && self.notes.idle() {
                self.stop_playing();
                self.release_note_audio();
            }
            return;
        }
        if !self.notes.idle() || self.notes.ring == Ring::Failed {
            return;
        }
        if self.notes.ring == Ring::On
            && (self.call.is_some() || self.note_player().is_some_and(|a| a.playing().is_some()))
        {
            return;
        }
        self.notes.ring = match self.note_audio(false) {
            Ok(a) => {
                a.play(RINGTONE.to_vec(), alerts.gain());
                self.notes.sound = None;
                Ring::On
            }
            Err(e) => {
                tracing::debug!("not ringing: {e}");
                Ring::Failed
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::*;
    use crate::content::{FileRef, Message};

    impl Bench {
        fn alerts(&mut self) -> Vec<(String, String)> {
            std::iter::from_fn(|| self.events.try_recv().ok())
                .filter_map(|e| match e {
                    Event::Alert(a) => Some((a.title.to_string(), a.body.to_string())),
                    _ => None,
                })
                .collect()
        }

        fn text(&mut self, from: IdentityKey, body: &str) {
            let (id, body) = (random(), body.into());
            self.e
                .direct(from, 0, DirectContent::Message(Message::text(id, 0, body)));
        }

        /// The last alerts were long enough ago for others.
        fn later(&mut self) {
            for t in self.e.told.values_mut() {
                t.at -= t.gap;
            }
            for at in &mut self.e.burst.shown {
                *at -= BURST;
            }
            self.e.alert_more();
        }

        pub(in crate::engine) fn friend(&mut self) {
            let (id, name) = (*PEER, "Ann".into());
            self.e.command(Command::AddContact { id, name });
        }
    }

    fn alert(title: &str, body: &str) -> (String, String) {
        (title.into(), body.into())
    }

    #[tokio::test]
    async fn messages_close_together_make_one_alert() {
        let mut b = Bench::new("alerts");
        b.friend();
        b.text(*PEER, "one");
        assert_eq!(b.alerts(), [alert("Ann", "one")]);
        b.text(*PEER, "two");
        b.e.alert_more();
        assert_eq!(b.alerts(), [], "too soon");
        b.later();
        assert_eq!(b.alerts(), [alert("Ann", "two")]);
        b.text(*PEER, "three");
        b.text(*PEER, "four");
        b.later();
        assert_eq!(b.alerts(), [alert("Ann", "2 new messages")]);
        b.later();
        assert_eq!(b.alerts(), []);

        // rarer and rarer while nobody reads them
        let gap = |b: &Bench| b.e.told[&Some(*DIRECT)].gap;
        assert_eq!(gap(&b), 4 * ALERT_GAP);
        for _ in 0..5 {
            b.later();
            b.text(*PEER, "more");
        }
        assert_eq!(b.alerts().len(), 5);
        assert_eq!(gap(&b), ALERT_GAP_MAX);
        b.e.told.get_mut(&Some(*DIRECT)).unwrap().at -= 2 * ALERT_GAP_MAX;
        b.text(*PEER, "after a calm");
        assert_eq!(gap(&b), ALERT_GAP);
        b.e.command(Command::MarkRead(*DIRECT));
        b.text(*PEER, "after reading");
        assert_eq!(gap(&b), ALERT_GAP);
        assert_eq!(b.alerts().len(), 2);

        // read, muted or removed meanwhile
        for stop in [
            Command::MarkRead(*DIRECT),
            Command::MuteConv {
                conv: *DIRECT,
                muted: true,
            },
            Command::RemoveContact(*PEER),
        ] {
            b.friend();
            let (conv, muted) = (*DIRECT, false);
            b.e.command(Command::MuteConv { conv, muted });
            b.text(*PEER, "one");
            b.text(*PEER, "two");
            assert_eq!(b.alerts().len(), 1);
            b.e.command(stop);
            b.later();
            assert_eq!(b.alerts(), []);
        }
    }

    #[test]
    fn alerts_are_in_a_row_for_ten_seconds() {
        assert!(in_a_row(Duration::from_millis(9_999)));
        assert!(!in_a_row(Duration::from_secs(10)));
    }

    #[tokio::test]
    async fn many_who_write_at_once_do_not_make_as_many_alerts() {
        let mut b = Bench::new("alert-burst");
        let people: Vec<IdentityKey> = (0..20).map(|_| random()).collect();
        for (i, id) in people.iter().enumerate() {
            let (id, name) = (*id, format!("P{i}"));
            b.e.command(Command::AddContact { id, name });
        }
        for id in &people {
            b.text(*id, "hello");
        }
        assert_eq!(b.alerts().len(), ALERTS_AT_ONCE);
        b.e.alert_more();
        assert_eq!(b.alerts(), [], "too soon");
        b.later();
        let rest = alert("Hearth", "New messages in 15 conversations");
        assert_eq!(b.alerts(), [rest]);
        b.later();
        assert_eq!(b.alerts(), []);

        // those read meanwhile are not counted
        b.e.told.clear();
        for id in &people[..8] {
            b.text(*id, "hello");
        }
        assert_eq!(b.alerts().len(), ALERTS_AT_ONCE);
        for id in &people[5..7] {
            b.e.command(Command::MarkRead(ConvId::Direct(*id)));
        }
        b.later();
        assert_eq!(b.alerts(), [alert("P7", "hello")]);

        // one of them who goes on
        b.later();
        b.e.told.clear();
        for id in &people[..6] {
            b.text(*id, "hello");
        }
        b.text(people[5], "are you there?");
        assert_eq!(b.alerts().len(), ALERTS_AT_ONCE);
        b.later();
        assert_eq!(b.alerts(), [alert("P5", "2 new messages")]);
    }

    #[tokio::test]
    async fn an_alert_says_what_the_user_agreed_to_show() {
        let mut b = Bench::new("alert-text");
        b.friend();
        let file = |mime: &str, duration_ms| FileRef {
            parts: vec![Part {
                blob: random(),
                key: random(),
            }],
            name: "a.bin".into(),
            mime: mime.into(),
            size: 1,
            dims: None,
            duration_ms,
        };
        let long = "é".repeat(ALERT_TEXT + 1);
        for (body, file, shown) in [
            ("hello", None, "hello"),
            (&long, None, &long[..2 * ALERT_TEXT]),
            ("", Some(file("a/b", None)), "a.bin"),
            ("look", Some(file("a/b", None)), "look"),
            ("", Some(file("audio/ogg", Some(9))), "Voice message"),
        ] {
            for preview in [true, false] {
                b.e.set_alerts(AlertSettings {
                    preview,
                    ..b.e.st.alerts
                });
                let m = Message {
                    file: file.clone(),
                    ..Message::text(random(), 0, body.into())
                };
                b.e.incoming(*DIRECT, None, *PEER, 0, m);
                let shown = if preview { shown } else { "New message" };
                assert_eq!(b.alerts(), [alert("Ann", shown)]);
            }
        }
    }

    #[tokio::test]
    async fn nothing_is_told_of_a_muted_conversation_or_when_not_to_be_disturbed() {
        let mut b = Bench::new("muted");
        b.friend();
        let mute = |muted| Command::MuteConv {
            conv: *DIRECT,
            muted,
        };
        b.e.command(mute(true));
        b.text(*PEER, "one");
        assert_eq!(b.alerts(), []);
        assert_eq!(b.e.st.contacts[&*PEER].unread, 1, "still counted");
        b.e.command(mute(false));
        b.text(*PEER, "two");
        assert_eq!(b.alerts().len(), 1);

        b.text(*PEER, "three");
        let quiet = AlertSettings {
            do_not_disturb: true,
            preview: true,
            ..AlertSettings::default()
        };
        b.e.command(Command::SetAlerts(quiet));
        assert!(b.e.told.is_empty(), "nor of what waited");
        b.text(*PEER, "four");
        assert_eq!(b.alerts(), []);
        assert_eq!(b.e.snapshot().alerts, quiet);
    }

    #[tokio::test]
    async fn a_group_is_named_and_can_be_muted() {
        let mut b = Bench::new("group-alerts");
        b.friend();
        let me = b.e.me();
        let state = GroupState::new("Club".into(), *PEER, vec![*PEER, me]);
        let g = state.id;
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        assert_eq!(b.alerts(), [], "a contact's group is no request");
        let mut key = OwnSenderKey::generate();
        b.knows(*PEER);
        b.e.sender_key(*PEER, &key.distribution(g, &b.e.me()));
        b.e.st.display_name = "Zoe".into();
        for (muted, body) in [(false, "hello"), (true, "hello"), (true, "hi @zoe")] {
            let conv = ConvId::Group(g);
            b.e.command(Command::MuteConv { conv, muted });
            assert_eq!(b.e.group_view(&g).unwrap().muted, muted);
            let text = GroupContent::Message {
                channel: "general".into(),
                message: Message::text(random(), 0, body.into()),
            };
            let m = key.encrypt(g, *PEER, &[b.e.me()], &encode(&text).unwrap());
            b.e.group_message(m, 0);
            let told = (!muted || body != "hello").then(|| alert("Ann · Club", body));
            assert_eq!(b.alerts(), Vec::from_iter(told));
        }
    }

    #[tokio::test]
    async fn a_member_who_is_no_contact_is_named_with_a_doubt() {
        let mut b = Bench::new("member-alerts");
        b.friend();
        let (other, me) = (random(), b.e.me());
        let state = GroupState::new("Club".into(), *PEER, vec![*PEER, other, me]);
        let group = state.id;
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        for (from, name, shown) in [
            (other, "", short(&other)),
            (other, "Eve", "Eve (?)".into()),
            (*PEER, "Eve", "Ann".into()),
        ] {
            let member = DirectContent::Member {
                group,
                name: name.into(),
                picture: None,
                status: None,
                hello: false,
            };
            b.e.direct(from, 0, member);
            let mut key = OwnSenderKey::generate();
            b.knows(from);
            b.e.sender_key(from, &key.distribution(group, &b.e.me()));
            let text = GroupContent::Message {
                channel: "general".into(),
                message: Message::text(random(), 0, "hello".into()),
            };
            let m = key.encrypt(group, from, &[b.e.me()], &encode(&text).unwrap());
            b.e.group_message(m, 0);
            b.later();
            assert_eq!(b.alerts(), [alert(&format!("{shown} · Club"), "hello")]);
        }
    }

    #[tokio::test]
    async fn strangers_share_one_alert_and_choose_none_of_its_text() {
        let mut b = Bench::new("stranger-alerts");
        b.text(*PEER, "buy this");
        assert_eq!(b.alerts(), [alert(&short(&PEER), "Wants to talk to you.")]);
        b.text(*PEER, "and that");
        b.later();
        assert_eq!(b.alerts(), [], "once");

        let (from, me) = (random(), b.e.me());
        let invitation = GroupState::new("Club".into(), from, vec![from, me]);
        b.e.direct(from, 0, DirectContent::GroupState(invitation));
        assert_eq!(b.alerts(), [alert(&short(&from), "Invites you to “Club”.")]);
        for _ in 0..3 {
            b.text(random(), "hello");
        }
        b.later();
        assert_eq!(b.alerts(), [alert("Hearth", "3 new requests")]);
    }

    #[tokio::test]
    async fn in_groups_mentions_may_be_all_that_is_told() {
        let mut b = Bench::new("mentions-only");
        b.friend();
        b.e.command(Command::SetDisplayName("Zoe".into()));
        let id = random();
        let state = GroupState {
            id,
            ..GroupState::new("team".into(), *PEER, vec![*PEER, b.e.me()])
        };
        let group = Group::new(state, *PEER, true);
        b.e.st.groups.insert(id, group);
        let say = |b: &mut Bench, body: &str| {
            let m = Message::text(random(), 0, body.into());
            b.e.incoming(ConvId::Group(id), None, *PEER, 0, m);
            b.later();
            b.alerts().len()
        };
        assert_eq!(say(&mut b, "hello"), 1);
        b.e.set_alerts(AlertSettings {
            only_mentions: true,
            ..AlertSettings::default()
        });
        assert_eq!(say(&mut b, "hello"), 0);
        assert_eq!(say(&mut b, "hello @Zoe"), 1);
        b.text(*PEER, "to you alone");
        assert_eq!(b.alerts().len(), 1);
    }

    #[tokio::test]
    async fn a_call_rings_until_it_is_answered_or_given_up() {
        let mut b = Bench::new("ring");
        b.friend();
        let call = random();
        let invite = |b: &mut Bench| {
            let c = DirectContent::CallInvite { call };
            b.e.direct(*PEER, now_millis(), c);
        };
        // there are no sound devices here
        invite(&mut b);
        assert_eq!(b.e.notes.ring, Ring::Failed);
        b.e.direct(*PEER, 0, DirectContent::CallCancel { call });
        b.e.ring();
        assert_eq!(b.e.notes.ring, Ring::Off);

        b.e.notes.recording = Some((*DIRECT, None));
        invite(&mut b);
        assert_eq!(b.e.notes.ring, Ring::Off, "it would be recorded");
        b.e.notes.recording = None;

        for quiet in [
            AlertSettings {
                do_not_disturb: true,
                ..AlertSettings::default()
            },
            AlertSettings {
                ring: false,
                ..AlertSettings::default()
            },
        ] {
            b.e.command(Command::SetAlerts(quiet));
            b.e.ring();
            assert_eq!(b.e.notes.ring, Ring::Off);
            assert_eq!(b.e.ringing.len(), 1, "still shown");
            b.e.command(Command::SetAlerts(AlertSettings::default()));
            assert_eq!(b.e.notes.ring, Ring::Failed, "it rings again");
        }
    }

    #[tokio::test]
    #[cfg(native_audio)]
    async fn the_ringtone_stops_with_the_call() {
        let mut b = Bench::new("ring-stops");
        b.friend();
        let audio = AudioEngine::without_devices(b.e.events.clone(), b.e.internal_tx.clone());
        b.e.notes.audio = Some(audio);
        let playing = |b: &Bench| b.e.note_player().is_some_and(|a| a.playing().is_some());
        assert!(!playing(&b));
        let call = random();
        b.e.direct(*PEER, now_millis(), DirectContent::CallInvite { call });
        assert_eq!(b.e.notes.ring, Ring::On);
        assert!(playing(&b));
        b.e.stop_playing();
        assert!(!playing(&b));
        b.e.direct(*PEER, 0, DirectContent::CallCancel { call });
        b.e.ring();
        assert_eq!(b.e.notes.ring, Ring::Off);
        assert!(b.e.notes.audio.is_none(), "the devices are closed");
    }

    #[tokio::test]
    #[cfg(native_audio)]
    async fn another_call_rings_once_over_the_one_in_progress() {
        let mut b = Bench::new("ring-once");
        b.friend();
        b.e.command(Command::StartCall(*PEER));
        let audio = AudioEngine::without_devices(b.e.events.clone(), b.e.internal_tx.clone());
        b.e.call.as_mut().unwrap().audio = Some(audio);
        let (id, name) = (random(), "Bob".into());
        b.e.command(Command::AddContact { id, name });
        let call = random();
        b.e.direct(id, now_millis(), DirectContent::CallInvite { call });
        assert_eq!(b.e.notes.ring, Ring::On);
        let playing = |b: &Bench| b.e.note_player().unwrap().playing().is_some();
        assert!(playing(&b));
        b.e.stop_playing(); // as when it ends
        b.e.ring();
        assert!(!playing(&b));
        assert_eq!(b.e.notes.ring, Ring::On);
    }

    #[test]
    #[cfg(native_audio)]
    fn the_ringtone_plays() {
        let pcm = hearth_voice::note::decode(RINGTONE).unwrap();
        assert_eq!(pcm.len(), 3 * 48_000);
        let peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((0.2..0.9).contains(&peak), "{peak}");
    }
}
