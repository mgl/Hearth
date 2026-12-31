//! What is left of a call: a line in the conversation, and the volume of each
//! person.

use super::*;

impl Engine {
    /// Write in our conversation with `peer` how a call with them went. The
    /// first end told of a call counts.
    pub(super) fn log_call(
        &mut self,
        peer: IdentityKey,
        call: &CallId,
        ts: u64,
        ours: bool,
        end: CallEnd,
    ) {
        let Some(id) = call.first_chunk::<16>().copied() else {
            return;
        };
        // someone removed or blocked leaves no conversation
        if !self.st.contacts.contains_key(&peer) || !self.st.mark_seen(id) {
            return;
        }
        let conv = ConvId::Direct(peer);
        let view = MessageView {
            id,
            conv,
            channel: None,
            from: if ours { self.me() } else { peer },
            body: String::new(),
            ts: ts.min(now_millis()),
            outgoing: ours,
            status: if ours {
                MessageStatus::Sent
            } else {
                MessageStatus::Received
            },
            attachment: None,
            reply: None,
            edited: false,
            reactions: Vec::new(),
            pin: None,
            read_by: Vec::new(),
            expires: None,
            removed: None,
            given: None,
            parts: None,
            call: Some(end),
            preview: None,
            forwarded: false,
        };
        self.dirty = true;
        self.st.push_history(view.clone());
        if view.is_news() {
            if let Some(unread) = self.unread(&conv, None) {
                *unread += 1;
            }
            self.alert_message(&view);
        }
        self.emit(Event::Message(view));
        self.emit_conv(&conv);
    }

    /// Stop ringing for `call`, which ended so before we answered it.
    pub(super) fn stop_ringing(&mut self, call: CallId, end: CallEnd) {
        if let Some((from, _)) = self.ringing.remove(&call) {
            self.emit(Event::IncomingCallCancelled { call });
            self.log_call(from, &call, now_millis(), false, end);
        }
    }

    pub(super) fn set_volume(&mut self, id: IdentityKey, percent: u8) {
        let percent = percent.min(MAX_VOLUME);
        if percent == 100 {
            self.st.volumes.remove(&id);
        } else {
            self.st.volumes.insert(id, percent);
        }
        self.dirty = true;
        self.apply_volumes();
    }

    /// Hand the volumes to the mixer, a new one of which starts with each
    /// call.
    pub(super) fn apply_volumes(&self) {
        let gains = self.st.volumes.iter();
        let gains = gains.map(|(id, v)| (*id, f32::from(*v) / 100.0)).collect();
        *self.media.gains.lock() = Some(gains);
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, PEER};
    use super::*;
    use hearth_crypto::media::OwnKey;

    impl Bench {
        fn with_bob(name: &str) -> Self {
            let mut b = Self::new(name);
            b.e.command(Command::AddContact {
                id: *PEER,
                name: "Bob".into(),
            });
            b
        }

        fn peer_says(&mut self, ts: u64, c: DirectContent) {
            self.e.direct(*PEER, ts, c);
        }

        /// How the calls of the conversation went, and what is unread.
        fn log(&self) -> (Vec<(bool, CallEnd)>, u32) {
            let h = self.e.st.history.get(&ConvId::Direct(*PEER));
            let calls = h.into_iter().flatten();
            let calls = calls.filter_map(|m| Some((m.outgoing, m.call?)));
            (calls.collect(), self.e.st.contacts[&*PEER].unread)
        }
    }

    #[tokio::test]
    async fn a_call_we_miss_is_unread_and_told() {
        let mut b = Bench::with_bob("missed");
        let now = now_millis();
        let (given_up, expired, offline): (CallId, CallId, CallId) = (random(), random(), random());
        b.peer_says(now, DirectContent::CallInvite { call: given_up });
        assert_eq!(b.log(), (vec![], 0));
        b.peer_says(now, DirectContent::CallCancel { call: given_up });
        assert_eq!(b.log(), (vec![(false, CallEnd::Missed)], 1));
        let told = std::iter::from_fn(|| b.events.try_recv().ok())
            .filter(|e| matches!(e, Event::Alert(a) if a.body.to_string() == "Missed call"));
        assert_eq!(told.count(), 1);

        b.peer_says(now, DirectContent::CallInvite { call: expired });
        let long_ago = Instant::now().checked_sub(2 * RING_TIMEOUT).unwrap();
        b.e.ringing.get_mut(&expired).unwrap().1 = long_ago;
        b.e.maintenance(now);
        // while we were away: at the time of the call, and only once
        let stale = now - 2 * RING_TIMEOUT.as_millis() as u64;
        for _ in 0..2 {
            b.peer_says(stale, DirectContent::CallInvite { call: offline });
        }
        b.peer_says(now, DirectContent::CallCancel { call: offline });
        assert_eq!(b.log(), (vec![(false, CallEnd::Missed); 3], 3));
        let h = &b.e.st.history[&ConvId::Direct(*PEER)];
        assert_eq!(h.back().unwrap().ts, stale);
    }

    #[tokio::test]
    async fn a_call_we_answer_or_refuse_is_no_news() {
        let mut b = Bench::with_bob("answered");
        let (refused, answered): (CallId, CallId) = (random(), random());
        b.peer_says(now_millis(), DirectContent::CallInvite { call: refused });
        b.e.command(Command::DeclineCall(refused));
        b.peer_says(now_millis(), DirectContent::CallInvite { call: answered });
        b.e.command(Command::AcceptCall(answered));
        b.in_room(&[*PEER]);
        let key = DirectContent::CallKey {
            call: answered,
            epoch: 1,
            key: OwnKey::new(1).given_to(0),
        };
        b.peer_says(now_millis(), key);
        let talking = &mut b.e.call.as_mut().unwrap().talking;
        *talking = talking.unwrap().checked_sub(Duration::from_secs(75));
        b.e.command(Command::LeaveCall);
        let log = vec![
            (false, CallEnd::Declined),
            (false, CallEnd::Ended { secs: 75 }),
        ];
        assert_eq!(b.log(), (log, 0));
    }

    #[tokio::test]
    async fn our_calls_say_how_they_ended() {
        let mut b = Bench::with_bob("ours");
        b.e.command(Command::StartCall(*PEER));
        b.e.command(Command::LeaveCall);
        b.e.command(Command::StartCall(*PEER));
        let call = b.e.call.as_ref().unwrap().id;
        b.peer_says(now_millis(), DirectContent::CallDecline { call });
        let log = vec![(true, CallEnd::Missed), (true, CallEnd::Declined)];
        assert_eq!(b.log(), (log, 0));
        // blocked in the middle of a call: nothing stays
        b.e.command(Command::StartCall(*PEER));
        b.e.command(Command::Block(*PEER));
        assert!(b.e.st.history.is_empty());
    }

    #[tokio::test]
    async fn a_line_about_a_call_only_goes_from_here() {
        let mut b = Bench::with_bob("line");
        let call: CallId = random();
        b.peer_says(now_millis(), DirectContent::CallInvite { call });
        b.peer_says(now_millis(), DirectContent::CallCancel { call });
        let (conv, id) = (ConvId::Direct(*PEER), *call.first_chunk().unwrap());
        for change in [Change::Edit("hi".into()), Change::Delete] {
            b.peer_says(1, DirectContent::Change { id, change });
        }
        b.e.command(Command::React {
            conv,
            id,
            emoji: "👍".into(),
            on: true,
        });
        let line = b.e.st.history[&conv][0].clone();
        assert!(line.body.is_empty() && line.reactions.is_empty());
        b.e.command(Command::DeleteMessage { conv, id });
        assert_eq!(b.log(), (vec![], 0));
        assert!(b.e.st.pending_plain.is_empty(), "nothing is sent");
    }

    #[tokio::test]
    async fn volumes_reach_the_mixer_and_stay() {
        let mut b = Bench::with_bob("volume");
        let gains = |b: &Bench| b.e.media.gains.lock().take().unwrap();
        for (percent, gain) in [(50, Some(0.5)), (250, Some(2.0)), (100, None)] {
            let id = *PEER;
            b.e.command(Command::SetVolume { id, percent });
            assert_eq!(gains(&b).get(&*PEER).copied(), gain);
        }
        b.e.command(Command::SetVolume {
            id: *PEER,
            percent: 0,
        });
        gains(&b);
        assert_eq!(b.e.snapshot().volumes, [(*PEER, 0)]);
        b.e.command(Command::StartCall(*PEER));
        assert_eq!(gains(&b)[&*PEER], 0.0, "in each call");
    }
}
