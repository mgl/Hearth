//! A private relay, from both sides of its door: asking to join while it does
//! not let us in, and answering those who ask, for who runs it.

use super::*;

/// What we know of it.
#[derive(Default)]
pub(super) struct Door {
    /// Why it does not let us in.
    outside: Option<Outside>,
    /// Where we stand once in; `None` at a relay that is not private.
    standing: Option<Standing>,
    /// How many wait for an answer, for an operator.
    waiting: u32,
    /// What to say once connected: a request, its name and its note.
    asks: Option<(String, String)>,
    /// The user was told that the relay's entries did not match its key.
    doubted: bool,
}

impl Engine {
    pub(super) fn door(&self) -> DoorView {
        DoorView {
            outside: self.door.outside,
            standing: self.door.standing,
            waiting: self.door.waiting,
        }
    }

    fn door_changed(&mut self, outside: Option<Outside>, standing: Option<Standing>, waiting: u32) {
        let before = self.door();
        (self.door.outside, self.door.standing) = (outside, standing);
        self.door.waiting = waiting;
        if self.door() != before {
            self.emit(Event::Door(self.door()));
        }
    }

    /// Another relay: nothing is known of its door.
    pub(super) fn leave_door(&mut self) {
        self.door.asks = None;
        self.door_changed(None, None, 0);
    }

    pub(super) fn welcomed(&mut self, standing: Option<Standing>) {
        self.door.asks = None;
        let waiting = match standing {
            Some(Standing::Operator) => self.door.waiting,
            _ => 0,
        };
        self.door_changed(None, standing, waiting);
        self.tell_devices();
    }

    pub(super) fn not_let_in(&mut self, name: &str, state: Outside) {
        self.relay_says_its_name(name);
        self.door_changed(Some(state), None, 0);
        // a code from another device of ours opens without asking
        if let Some(ticket) = self.ticket() {
            self.net.knock(ClientMsg::Vouched { ticket });
        } else if state == Outside::Unknown
            && let Some((name, note)) = self.door.asks.clone()
        {
            self.net.knock(ClientMsg::AskToJoin { name, note });
        }
    }

    /// Ask to join, now or once connected.
    pub(super) fn ask_to_join(&mut self, name: &str, note: &str) {
        let name = clean(name, MAX_ASKER_NAME, false);
        if name.is_empty() {
            return self.error(text!(
                "Say who you are: the relay only opens to people it knows."
            ));
        }
        let note = clean(note, MAX_ASKER_NOTE, false);
        self.door.asks = Some((name.clone(), note.clone()));
        if !self.net.knock(ClientMsg::AskToJoin { name, note }) {
            self.net.reconnect_now();
        }
    }

    /// What we said at the door was refused.
    pub(super) fn turned_away_at_door(&mut self, code: ErrorCode) {
        self.door.asks = None;
        match code {
            ErrorCode::NetworkLimit => self.error(text!(
                "Too many people asked to join from your network today. Try again tomorrow."
            )),
            ErrorCode::BadToken => self.error(text!(
                "This private relay does not know this code. Check it, or show a new one on your \
                 other device."
            )),
            code => self.error(text!(
                "The relay did not take your request: %{error}",
                error = format!("{code:?}")
            )),
        }
    }

    /// The relay answered a request for entries with some that are not of the
    /// key it had told our anonymous connection: it may look for whose that
    /// connection is. Told once, however often it happens.
    pub(super) fn entries_doubted(&mut self) {
        if !std::mem::replace(&mut self.door.doubted, true) {
            self.error(text!(
                "This private relay gave two different keys for the same thing. Clos did not \
                 go on: what you send waits. If you see this again, whoever runs the relay may \
                 be trying to tell which connections are yours."
            ));
        }
    }

    pub(super) fn asking(&mut self, waiting: u32) {
        self.door_changed(None, self.door.standing, waiting);
    }

    /// Tell a private relay which devices are ours, for it to let them in:
    /// those of our list, and one that types the code we show.
    pub(super) fn tell_devices(&mut self) {
        if !self.connected || self.door.standing.is_none() || self.st.root.is_none() {
            return;
        }
        let ours = self.st.own_devices.keys();
        let mut devices: Vec<_> = ours.filter(|d| *d != self.id.public).collect();
        let code = self.linking.as_ref().map(|l| l.code());
        devices.extend(code.and_then(|c| c.address().ok()).map(|a| a.public));
        let ticket = code.map(|c| sha256(&[&*c.ticket()]));
        self.net.send(ClientMsg::MyDevices { devices, ticket });
    }

    /// All the people of the relay, page after page.
    pub(super) fn list_members(&mut self) {
        let (net, tx) = (self.net.clone(), self.internal_tx.clone());
        rt::spawn(async move {
            let _ = tx.send(Internal::Members(members(&net).await));
        });
    }

    pub(super) fn members_listed(&mut self, all: Option<Vec<MemberInfo>>) {
        match all {
            Some(all) => self.emit(Event::Members(all)),
            None => self.error(text!("The relay did not give the list of its members.")),
        }
    }

    pub(super) fn decide(&mut self, ask: impl Fn(u32) -> ClientMsg) {
        let (net, tx) = (self.net.clone(), self.internal_tx.clone());
        let req = transfer::next_req();
        let ask = ask(req);
        rt::spawn(async move {
            let answer = net.request(req, ask, transfer::RESPONSE_TIMEOUT).await;
            let _ = tx.send(match answer {
                Some(ServerMsg::Decided { .. }) => Internal::Members(members(&net).await),
                _ => Internal::NotDecided,
            });
        });
    }

    pub(super) fn not_decided(&mut self) {
        self.error(text!("The relay did not take your answer. Try again."));
        self.list_members();
    }
}

async fn members(net: &Net) -> Option<Vec<MemberInfo>> {
    let mut all: Vec<MemberInfo> = Vec::new();
    loop {
        let req = transfer::next_req();
        let after = all.last().map(|m| m.id);
        let ask = ClientMsg::GetMembers { req, after };
        let answer = net.request(req, ask, transfer::RESPONSE_TIMEOUT).await;
        let Some(ServerMsg::Members { members, more, .. }) = answer else {
            return None;
        };
        // each page goes further, or a relay could have us ask without end
        let further = members.first().is_some_and(|m| Some(m.id) > after);
        all.extend(members.into_iter().map(|m| MemberInfo {
            name: clean(&m.name, MAX_ASKER_NAME, false),
            note: clean(&m.note, MAX_ASKER_NOTE, false),
            ..m
        }));
        if !more || !further {
            return Some(all);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::Bench;
    use super::*;

    fn outside(b: &mut Bench, state: Outside) {
        let name = "Club".into();
        b.e.net_event(NetEvent::Outside { name, state });
    }

    fn doors(b: &Bench) -> Vec<DoorView> {
        let events = std::iter::from_fn(|| b.events.try_recv().ok());
        let door = |e| match e {
            Event::Door(d) => Some(d),
            _ => None,
        };
        events.filter_map(door).collect()
    }

    #[tokio::test]
    async fn entries_that_do_not_match_the_key_told_are_told_once() {
        let mut b = Bench::new("doubted");
        let errors = |b: &Bench| {
            let events = std::iter::from_fn(|| b.events.try_recv().ok());
            events.filter(|e| matches!(e, Event::Error(_))).count()
        };
        assert_eq!(errors(&b), 0);
        // from the connection that signed in, or from the other
        b.e.anon_event(NetEvent::EntriesDoubted);
        assert_eq!(errors(&b), 1);
        b.e.anon_event(NetEvent::EntriesDoubted);
        b.e.net_event(NetEvent::EntriesDoubted);
        assert_eq!(errors(&b), 0);
        let mut b = Bench::new("doubted-signed-in");
        b.e.net_event(NetEvent::EntriesDoubted);
        assert_eq!(errors(&b), 1);
    }

    #[tokio::test]
    async fn what_a_private_relay_says_of_us_is_told_once() {
        let mut b = Bench::new("door");
        doors(&b);
        for _ in 0..2 {
            outside(&mut b, Outside::Waiting);
        }
        let waits = DoorView {
            outside: Some(Outside::Waiting),
            ..DoorView::default()
        };
        assert_eq!(doors(&b), [waits]);
        assert_eq!(b.e.snapshot().relay_names.announced, "Club");
        b.e.welcomed(Some(Standing::Operator));
        b.e.server_msg(ServerMsg::Asking { waiting: 2 });
        let runs = |waiting| DoorView {
            outside: None,
            standing: Some(Standing::Operator),
            waiting,
        };
        assert_eq!(doors(&b), [runs(0), runs(2)]);
        // back after a cut: they still wait, until the relay says more
        b.e.welcomed(Some(Standing::Operator));
        assert_eq!(doors(&b), []);
        b.e.leave_door();
        assert_eq!(doors(&b), [DoorView::default()]);
    }

    #[tokio::test]
    async fn a_request_waits_for_the_connection_and_is_dropped_once_refused() {
        let mut b = Bench::new("door-asks");
        b.e.ask_to_join(" \n", "");
        assert_eq!(b.e.door.asks, None, "nobody");
        b.e.ask_to_join(" Zoé\n", "from school");
        let asks = Some(("Zoé".to_string(), "from school".to_string()));
        assert_eq!(b.e.door.asks, asks);
        b.e.turned_away_at_door(ErrorCode::NetworkLimit);
        assert_eq!(b.e.door.asks, None);
    }

    #[tokio::test]
    async fn a_request_leaves_once_the_relay_can_take_it() {
        let mut b = Bench::new("door-leaves");
        b.e.net.hurries();
        b.e.ask_to_join("Zoé", "");
        assert!(b.e.net.hurries(), "nobody to say it to yet");
        let mut said = b.e.net.fake_door();
        outside(&mut b, Outside::Unknown);
        let asks = ClientMsg::AskToJoin {
            name: "Zoé".into(),
            note: String::new(),
        };
        assert_eq!(said.try_recv().ok(), Some(asks.clone()));
        for state in [Outside::Waiting, Outside::Crowded, Outside::Refused] {
            outside(&mut b, state);
        }
        assert!(said.try_recv().is_err(), "once is enough");
        b.e.ask_to_join("Zoé", "");
        assert_eq!(said.try_recv().ok(), Some(asks));
        assert!(!b.e.net.hurries());
    }

    #[tokio::test]
    async fn only_a_private_relay_learns_of_our_devices() {
        let mut b = Bench::new("door-devices");
        b.e.connected = true;
        b.e.welcomed(None);
        assert!(b.out.try_recv().is_err());
        b.e.welcomed(Some(Standing::Member));
        // it knows the one that speaks
        let none = ClientMsg::MyDevices {
            devices: vec![],
            ticket: None,
        };
        assert_eq!(b.out.try_recv().ok(), Some(none));
        b.e.connected = false;
        b.e.tell_devices();
        assert!(b.out.try_recv().is_err());
    }

    fn someone(n: u8) -> MemberInfo {
        MemberInfo {
            id: [n; 32],
            name: format!("{n}\n"),
            note: format!("note {n}\n"),
            since: 0,
            standing: Standing::Member,
            devices: 0,
        }
    }

    /// What is to come at once, or the test fails rather than wait for ever.
    async fn soon<T>(what: impl Future<Output = Option<T>>) -> T {
        let limit = std::time::Duration::from_secs(10);
        let came = tokio::time::timeout(limit, what).await;
        came.expect("nothing came").unwrap()
    }

    /// The relay answers the next request for members, after `after`.
    async fn page(b: &mut Bench, after: Option<u8>, members: &[u8], more: bool) {
        let ClientMsg::GetMembers { req, after: a } = soon(b.out.recv()).await else {
            panic!("no page asked for");
        };
        assert_eq!(a, after.map(|n| [n; 32]));
        let members = members.iter().map(|n| someone(*n)).collect();
        b.e.net
            .answer(req, ServerMsg::Members { req, members, more });
    }

    /// What the engine then says: the people, or why not.
    async fn listed(b: &mut Bench) -> Result<Vec<u8>, String> {
        let i = soon(b.internal.recv()).await;
        while b.events.try_recv().is_ok() {}
        b.e.internal(i);
        match b.events.try_recv().unwrap() {
            Event::Members(all) => {
                let shown = |m: &MemberInfo| (m.name.clone(), m.note.clone());
                let clean = |n| (format!("{n}"), format!("note {n}"));
                assert!(all.iter().all(|m| shown(m) == clean(m.id[0])));
                Ok(all.iter().map(|m| m.id[0]).collect())
            }
            Event::Error(e) => Err(e.to_string()),
            e => panic!("{e:?}"),
        }
    }

    #[tokio::test]
    async fn the_members_come_in_pages_that_end() {
        let mut b = Bench::new("door-pages");
        b.e.list_members();
        page(&mut b, None, &[1, 2], true).await;
        page(&mut b, Some(2), &[3], false).await;
        assert_eq!(listed(&mut b).await, Ok(vec![1, 2, 3]));
        // a relay that says the same again is not asked for ever
        for again in [&[2][..], &[1], &[]] {
            b.e.list_members();
            page(&mut b, None, &[1, 2], true).await;
            page(&mut b, Some(2), again, true).await;
            assert!(listed(&mut b).await.is_ok());
        }
        b.e.list_members();
        let ClientMsg::GetMembers { req, .. } = soon(b.out.recv()).await else {
            panic!("no page asked for");
        };
        b.e.net.answer(req, ServerMsg::Decided { req });
        assert!(listed(&mut b).await.is_err());
    }

    #[tokio::test]
    async fn an_answer_shows_the_new_list_taken_or_not() {
        let mut b = Bench::new("door-decides");
        for taken in [true, false] {
            b.e.decide(|req| ClientMsg::RefuseAll { req });
            let ClientMsg::RefuseAll { req } = soon(b.out.recv()).await else {
                panic!("nothing asked");
            };
            let code = ErrorCode::NotOperator;
            b.e.net.answer(
                req,
                match taken {
                    true => ServerMsg::Decided { req },
                    false => ServerMsg::Error { req, code },
                },
            );
            if !taken {
                assert!(listed(&mut b).await.is_err());
            }
            page(&mut b, None, &[1], false).await;
            assert_eq!(listed(&mut b).await, Ok(vec![1]));
        }
    }
}
