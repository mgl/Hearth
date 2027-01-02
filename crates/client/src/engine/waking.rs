//! Waking this device when it is away: the app gets an address from the push
//! service of its system, for the key of the relay, and the relay asks there.
//! It learns which messages are worth it, those that an app tells its user
//! about at once: not whether one is a message or a call.

use super::*;

impl Engine {
    /// The app says where to wake this device.
    pub(super) fn set_wake(&mut self, at: Option<Box<WakeAddress>>) {
        self.wake_at = Some(at);
        if self.connected && self.wakes_elsewhere() {
            self.publish_bundle();
            self.woken_at.clone_from(self.wake_at.as_ref().unwrap());
        }
    }

    /// Whether the relay wakes this device where the app does not want it.
    pub(super) fn wakes_elsewhere(&self) -> bool {
        self.wake_at.as_ref().is_some_and(|at| *at != self.woken_at)
    }

    /// The relay does not wake devices there.
    pub(super) fn not_woken(&mut self) {
        // it would refuse it again each time we connect
        self.wake_at = Some(None);
        self.woken_at = None;
        self.emit(Event::NoWaking);
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::Bench;
    use super::super::devices::tests::{carry, two_devices};
    use super::*;
    use crate::net::Waking;

    fn at(url: &str) -> Option<Box<WakeAddress>> {
        Some(Box::new(WakeAddress {
            url: url.into(),
            key: WakeKey([4; 65]),
            auth: [1; 16],
        }))
    }

    impl Bench {
        /// Sign in at a relay that wakes this device at `at`: what it is told.
        fn signs_in(&mut self, at: Option<Box<WakeAddress>>) -> Vec<Option<String>> {
            self.e.net_event(NetEvent::Connected {
                one_time_remaining: 100,
                signed_prekey: Some(self.e.st.prekeys.signed_key()),
                pass: Some(self.e.st.pass),
                max_file: MAX_FILE,
                keep_messages: 2_592_000,
                keep_files: 0,
                name: String::new(),
                waking: Waking {
                    key: Some(WakeKey([5; 65])),
                    at,
                },
                tcp: false,
                standing: None,
            });
            self.published()
        }

        /// The addresses told to the relay since the last call.
        fn published(&mut self) -> Vec<Option<String>> {
            self.saved();
            let out = std::iter::from_fn(|| self.out.try_recv().ok());
            out.filter_map(|m| match m {
                ClientMsg::PublishBundle { wake, .. } => Some(wake.map(|w| w.url)),
                _ => None,
            })
            .collect()
        }
    }

    #[tokio::test]
    async fn the_relay_knows_where_the_app_wants_to_be_woken() {
        let mut b = Bench::new("waking");
        let none: [Option<String>; 0] = [];
        assert_eq!(b.signs_in(at("a")), none, "the app did not say yet");
        let told = std::iter::from_fn(|| b.events.try_recv().ok());
        let keys = told.filter(|e| matches!(e, Event::WakeKey(Some(WakeKey([5, ..])))));
        assert_eq!(keys.count(), 1);
        // published for another reason, it stays
        b.e.publish_bundle();
        assert_eq!(b.published(), [Some("a".into())]);
        b.e.command(Command::WakeAt(at("a")));
        assert_eq!(b.published(), none);
        b.e.command(Command::WakeAt(at("b")));
        assert_eq!(b.published(), [Some("b".into())]);
        b.e.command(Command::WakeAt(at("b")));
        assert_eq!(b.published(), none);
        assert_eq!(b.signs_in(at("b")), none);
        // it forgot it, or has an old one
        assert_eq!(b.signs_in(None), [Some("b".into())]);
        b.e.connected = false;
        b.e.command(Command::WakeAt(None));
        assert_eq!(b.published(), none, "once connected");
        assert_eq!(b.signs_in(at("b")), [None]);
        // refused: not again
        b.e.command(Command::WakeAt(at("c")));
        assert_eq!(b.published(), [Some("c".into())]);
        let code = ErrorCode::NoWaking;
        b.e.server_msg(ServerMsg::Error { req: 0, code });
        let told = std::iter::from_fn(|| b.events.try_recv().ok());
        assert_eq!(told.filter(|e| matches!(e, Event::NoWaking)).count(), 1);
        assert_eq!(b.signs_in(None), none);
    }

    #[tokio::test]
    async fn messages_and_calls_wake_the_others_only() {
        let mut alice = Bench::new("wakes-alice");
        let (mut main, mut second) = two_devices("wakes");
        for b in [&mut alice, &mut main, &mut second] {
            b.online();
        }
        let conv = ConvId::Direct(alice.e.me());
        alice.writes(ConvId::Direct(main.e.me()), "hello");
        alice.gets_devices_of(&main);
        alice.gets_keys_of(&mut main);
        alice.gets_keys_of(&mut second);
        carry(&mut [&mut alice, &mut main, &mut second]).await;
        main.relay_asked().await;

        let (them, us) = (alice.device(), second.device());
        let woken = async |main: &mut Bench| {
            let mut woken = Vec::new();
            for m in main.relay_asked().await {
                if let ClientMsg::Send { to, .. } = m {
                    woken.extend(to.into_iter().map(|r| (r.who, r.wake)));
                }
            }
            assert!(woken.iter().any(|(who, _)| *who == them));
            assert!(woken.iter().all(|(who, wake)| *who != us || !wake));
            woken.contains(&(them, true))
        };
        main.writes(conv, "hi");
        assert!(woken(&mut main).await);
        main.e.command(Command::SetDisplayName("Bob".into()));
        assert!(!woken(&mut main).await);
        main.e.command(Command::StartCall(alice.e.me()));
        assert!(woken(&mut main).await);
        main.e.command(Command::LeaveCall);
        assert!(!woken(&mut main).await);
    }
}
