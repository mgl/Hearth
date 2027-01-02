//! The two sessions with the relay: what they tell us, and what they are
//! told again when they come back.

use super::*;

/// How often [`State::last_there`] is noted.
const NOTED_EVERY_MS: u64 = 3600 * 1000;
pub(super) const MIN_ONE_TIME: u32 = 40;

pub(super) const ONE_TIME_BATCH: usize = 100;

/// Messages that the relay has not answered yet. It reads in order, and 200 a
/// second once it had 3,000: what cannot wait, such as entering a call, comes
/// after these at most, however many are left to send.
pub(super) const SENDS_AT_ONCE: usize = 64;
/// And what they cost it, about: it takes 2 MB a second once it had 8. With
/// more at once, it would refuse a large one each time for those after it.
pub(super) const BYTES_AT_ONCE: usize = 2 << 20;
/// How long after the relay had enough: it takes 2 MB more by then.
const SEND_AGAIN: Duration = Duration::from_secs(1);

impl Engine {
    /// Connect to the profile's relay, which just changed.
    pub(super) fn relay_changed(&mut self) {
        if let Some(r) = &self.st.relay {
            self.net.set_target(r, Some(self.id.clone()));
            // it follows once the signed-in session is there
            self.anon.clear_target();
            self.st.devices_kept = None;
            self.st.sessions.repeat_handshakes(u64::MAX);
            let r = r.clone();
            self.leave_door();
            self.emit(Event::Relay(r.clone()));
            self.emit(Event::RelayNames(self.st.relay_names.clone()));
            self.dirty = true;
            self.max_file = MAX_FILE;
            self.st.last_there = 0;
            self.relay_does(Health::default());
            self.upload_again();
        }
    }

    /// We are connected, to a relay that keeps messages for `keep` seconds:
    /// tell the user if we were away for longer.
    pub(super) fn back_after(&mut self, keep: u64, now: u64) {
        let gone = now.saturating_sub(keep.saturating_mul(1000));
        let from = std::mem::replace(&mut self.st.last_there, now);
        // it has nothing older, and nothing from before we left
        self.backlog_from = from.max(gone);
        self.dirty = true;
        self.relay_keeps = Some(keep);
        self.emit(Event::KeepsMessages(keep));
        if from != 0 && from < gone {
            self.emit(Event::Away { from, to: gone });
        }
    }

    /// What the relay calls itself may change at each connection.
    pub(super) fn relay_says_its_name(&mut self, name: &str) {
        let name = clean(name, MAX_RELAY_NAME, false);
        if name != self.st.relay_names.announced {
            self.st.relay_names.announced = name;
            self.relay_named();
        }
    }

    pub(super) fn relay_does(&mut self, mut health: Health) {
        if let Some(m) = &mut health.maintenance {
            m.note = clean(&m.note, MAX_NOTE, false);
        }
        if health != self.relay_health {
            self.relay_health = health.clone();
            self.emit(Event::RelayHealth(health));
        }
    }

    /// The user calls the relay so, or with an empty name as it says.
    pub(super) fn rename_relay(&mut self, name: &str) {
        self.st.relay_names.chosen = clean(name, MAX_RELAY_NAME, false);
        self.relay_named();
    }

    fn relay_named(&mut self) {
        self.dirty = true;
        self.emit(Event::RelayNames(self.st.relay_names.clone()));
    }

    /// From time to time while connected, in case the app is killed.
    pub(super) fn note_presence(&mut self, now: u64) {
        if self.connected && now.saturating_sub(self.st.last_there) >= NOTED_EVERY_MS {
            self.st.last_there = now;
            self.dirty = true;
        }
    }

    /// Reach the relay this way from now on.
    pub(super) fn set_proxy(&mut self, proxy: ProxySettings) {
        if proxy.mode == ProxyMode::Manual && proxy.server().is_none() {
            return self.error(text!("This is not the address of an HTTP proxy."));
        }
        if proxy == self.st.proxy {
            return;
        }
        let linking = self.linking.as_ref().map(|l| &l.net);
        for net in [&self.net, &self.anon].into_iter().chain(linking) {
            net.set_proxy(proxy.clone());
        }
        self.st.proxy = proxy;
        self.dirty = true;
    }

    pub(super) fn net_event(&mut self, e: NetEvent) {
        match e {
            NetEvent::Connecting { attempt } => {
                self.tell_connection(ConnState::Connecting { attempt })
            }
            NetEvent::Offline {
                retry_in_ms,
                reason,
            } => {
                if self.connected {
                    self.st.last_there = now_millis();
                    self.dirty = true;
                }
                self.connected = false;
                if reason == crate::net::CROWDED {
                    self.notice(About::Crowded, |_| {
                        text!(
                            "This relay takes no more connections for now, or not from your \
                             network. The app tries again by itself."
                        )
                    });
                }
                self.tell_connection(ConnState::Offline {
                    retry_in_ms,
                    reason,
                });
            }
            NetEvent::Rtt(rtt_ms) => self.tell_connection(ConnState::Connected {
                rtt_ms,
                tcp: self.over_tcp,
            }),
            NetEvent::Pins => {
                // not those of a relay left since
                let pins = self.net.pins();
                if let Some(r) = self.st.relay.as_mut().filter(|r| r.pins != pins) {
                    r.pins = pins;
                    let r = r.clone();
                    self.dirty = true;
                    if self.connected {
                        // the anonymous session checks the same certificates
                        self.anon.set_target(&r, None);
                    }
                    self.emit(Event::Relay(r));
                }
            }
            NetEvent::Connected {
                one_time_remaining,
                signed_prekey,
                pass,
                max_file,
                keep_messages,
                keep_files,
                name,
                waking,
                tcp,
                standing,
            } => {
                self.connected = true;
                self.welcomed(standing);
                self.back_after(keep_messages, now_millis());
                self.relay_keeps_files = Some(keep_files);
                self.emit(Event::KeepsFiles(keep_files));
                self.relay_says_its_name(&name);
                // it says so next if something is wrong
                self.relay_does(Health::default());
                self.share_presence_again();
                self.over_tcp = tcp;
                // those for the last connection
                let held = self.saving.iter_mut().chain([&mut self.held]);
                held.for_each(|h| h.prekeys.clear());
                // Only now: two handshakes at once overflow a slow link, and
                // the relay's certificate may just have been learnt.
                if let Some(r) = &self.st.relay
                    && !self.anon.targets(&r.addr, &r.pins)
                {
                    self.anon.set_target(r, None);
                }
                if signed_prekey.is_none() {
                    // fresh server (or it lost its state): our old one-time keys are gone
                    self.st.prekeys.clear_one_time();
                    self.st.devices_kept = None;
                    self.devices_cost = true;
                    self.st.sessions.repeat_handshakes(u64::MAX);
                }
                self.set_max_file(max_file);
                self.woken_at = waking.at;
                self.emit(Event::WakeKey(waking.key));
                if signed_prekey != Some(self.st.prekeys.signed_key())
                    || pass != Some(self.st.pass)
                    || self.wakes_elsewhere()
                {
                    self.publish_bundle();
                }
                if one_time_remaining < MIN_ONE_TIME || signed_prekey.is_none() {
                    self.upload_one_time();
                }
                // The anonymous connection may have come back first: it could
                // then not pay for our list of devices, or took the relay to
                // have it still.
                let again = std::mem::take(&mut self.publish_again);
                if self.anon_connected && (again || !self.devices_kept(now_millis())) {
                    self.publish_devices();
                }
            }
            NetEvent::Outside { name, state } => self.not_let_in(&name, state),
            NetEvent::TurnedAway(code) => self.turned_away_at_door(code),
            NetEvent::EntriesDoubted => self.entries_doubted(),
            NetEvent::Msg(m) => self.server_msg(*m),
        }
    }

    /// The anonymous session's events. The signed-in one tells the user how
    /// the connection is doing and learns the relay's certificate.
    pub(super) fn anon_event(&mut self, e: NetEvent) {
        match e {
            NetEvent::Connected { .. } => {
                self.anon_connected = true;
                self.lists = Some(Lists::default());
                self.unnamed.clear();
                self.stocked = false;
                if !self.devices_kept(now_millis()) {
                    self.publish_devices();
                }
                self.join_room();
                if let Some(c) = self.call.as_mut() {
                    c.back = true;
                }
                self.send_waiting();
            }
            NetEvent::Offline { .. } => {
                self.anon_connected = false;
                self.lists = Some(Lists::default());
                self.unnamed.clear();
                self.send_again = None;
                self.inflight.clear();
                self.st.outbox.iter_mut().for_each(|o| o.sent = false);
            }
            NetEvent::Msg(m) => self.server_msg(*m),
            NetEvent::EntriesDoubted => self.entries_doubted(),
            NetEvent::Connecting { .. }
            | NetEvent::Rtt(_)
            | NetEvent::Pins
            | NetEvent::Outside { .. }
            | NetEvent::TurnedAway(_) => {}
        }
    }

    pub(super) fn publish_bundle(&mut self) {
        let spk = self.st.prekeys.signed_prekey(&self.id);
        self.held.prekeys.push(ClientMsg::PublishBundle {
            key: Box::new(self.id.key().clone()),
            signed_prekey: Box::new(spk),
            pass: self.st.pass,
            wake: self.wake_at.as_ref().unwrap_or(&self.woken_at).clone(),
        });
        self.dirty = true;
    }

    fn upload_one_time(&mut self) {
        let keys = self.st.prekeys.generate_one_time(ONE_TIME_BATCH);
        self.held.prekeys.push(ClientMsg::UploadOneTime { keys });
        self.dirty = true;
    }

    /// Send what this connection has not carried yet, and ask again for the
    /// prekey bundles that messages wait for. A message goes once per
    /// connection: on a slow link, a copy only delays what comes after.
    pub(super) fn send_waiting(&mut self) {
        if !self.anon_connected {
            return;
        }
        let waiting: Vec<IdentityKey> = self.st.pending_plain.keys().copied().collect();
        let people = self.st.pending_envelopes.keys().copied();
        let waiting: HashSet<_> = waiting.into_iter().chain(people).collect();
        for p in waiting {
            self.request_keys(p);
        }
        self.send_outbox();
    }

    /// Send what this connection has not carried yet and is saved, a part at a
    /// time.
    pub(super) fn send_outbox(&mut self) {
        if !self.anon_connected || self.send_again.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let unsaved = |r| {
            let mut held = self.saving.iter().chain([&self.held]);
            held.any(|h| h.outbox.contains(&r))
        };
        // what the relay counts for a message
        let cost = |o: &OutboxItem| o.to.len() * (o.payload.len() + MESSAGE_COST);
        let unanswered = self.st.outbox.iter().filter(|o| o.sent);
        let (mut some, mut bytes) = unanswered.fold((0, 0), |(n, b), o| (n + 1, b + cost(o)));
        let waiting = self.st.outbox.iter().enumerate();
        let waiting = waiting.filter(|(_, o)| !o.sent && !unsaved(o.req));
        let mut waiting: Vec<_> = waiting.map(|(i, o)| (self.rounds.turn(o.req), i)).collect();
        waiting.sort_unstable();
        for (_, i) in waiting {
            let o = &self.st.outbox[i];
            (some, bytes) = (some + 1, bytes + cost(o));
            // a large one goes alone
            if some > SENDS_AT_ONCE || some > 1 && bytes > BYTES_AT_ONCE {
                break;
            }
            let wakes = o.wakes();
            let address = |(d, _): &(IdentityKey, Tag)| self.recipient(*d, wakes).address();
            let to: Vec<_> = o.to.iter().map(address).collect();
            let tags = o.to.iter().map(|(_, tag)| *tag);
            let (req, payload) = (o.req, o.payload.clone());
            // the relay has them, if they are those of an earlier message
            let sent = match self.lists.as_ref().and_then(|l| l.find(&to)) {
                Some(list) => {
                    let tags = tags.collect();
                    let again = ClientMsg::SendAgain {
                        req,
                        list,
                        tags,
                        payload,
                    };
                    let sent = self.anon.send(again);
                    if let Some(lists) = self.lists.as_mut().filter(|_| sent) {
                        lists.again(list);
                        self.unnamed.insert(req);
                    }
                    sent
                }
                None => {
                    let named = to.iter().zip(tags).map(|(a, tag)| a.with(tag)).collect();
                    let sent = self.anon.send(ClientMsg::Send {
                        req,
                        to: named,
                        payload,
                    });
                    if let Some(lists) = self.lists.as_mut().filter(|_| sent) {
                        lists.keep(req, to);
                    }
                    sent
                }
            };
            self.st.outbox[i].sent = sent;
        }
    }

    /// Go on once the relay takes more.
    pub(super) fn send_more(&mut self) {
        if self.send_again.is_some_and(|t| Instant::now() >= t) {
            self.send_again = None;
            self.send_outbox();
        }
    }

    pub(super) fn server_msg(&mut self, m: ServerMsg) {
        match m {
            ServerMsg::Deliver {
                id,
                ts,
                tag,
                payload,
            } => {
                self.held.acks.push(id);
                self.dirty = true;
                self.survive(|e| e.deliver(ts, tag, payload.into()));
            }
            ServerMsg::Signal { payload } => self.survive(|e| e.signaled(&payload)),
            ServerMsg::Refused { strangers, others } => self.mailbox_refused(strangers, others),
            ServerMsg::Sent { req, full } => {
                if let Some(pos) = self.st.outbox.iter().position(|o| o.req == req) {
                    let o = self.st.outbox.remove(pos).unwrap();
                    self.rounds.answered(req);
                    self.unnamed.remove(&req);
                    self.dirty = true;
                    if full.is_empty() {
                        self.taken(&o);
                    }
                    if let Some(h) = o.handshake {
                        let sessions = &mut self.st.sessions;
                        sessions.handshake_kept(&o.to[0].0, h, now_millis());
                    }
                    if let Some((conv, id)) = o.msg {
                        self.set_status(conv, id, MessageStatus::Sent);
                        if let ConvId::Group(g) = conv {
                            self.no_room(g, &full);
                        }
                    }
                    self.send_outbox();
                }
            }
            ServerMsg::Error { req, code } => {
                if let Some(pos) = self.st.outbox.iter().position(|o| o.req == req) {
                    match code {
                        ErrorCode::RateLimited => {
                            self.st.outbox[pos].sent = false;
                            self.send_again = Some(Instant::now() + SEND_AGAIN);
                        }
                        // The relay lacks the recipients that we took it to
                        // have: each message names its own until the next
                        // connection.
                        ErrorCode::NotFound if self.unnamed.remove(&req) => {
                            self.lists = None;
                            self.st.outbox[pos].sent = false;
                            self.send_outbox();
                        }
                        // tried again by maintenance, when there is room or
                        // tomorrow
                        ErrorCode::NetworkLimit => {
                            self.st.outbox[pos].sent = false;
                            self.notice(About::NetworkFull, |_| {
                                text!(
                                    "This relay keeps no more messages from your network for \
                                     now: yours wait here and go out later."
                                )
                            });
                        }
                        _ => {
                            let o = self.st.outbox.remove(pos).unwrap();
                            self.rounds.answered(req);
                            self.dirty = true;
                            self.refused(o, code);
                            self.send_outbox();
                        }
                    }
                } else if code == ErrorCode::RoomFull {
                    self.error(text!("The voice channel is full."));
                    self.leave_call();
                } else if code == ErrorCode::NoWaking {
                    self.not_woken();
                } else if req == 0 && code == ErrorCode::NetworkLimit {
                    self.error(text!(
                        "This relay takes no more new people from your network today: nobody can \
                         write to you until tomorrow."
                    ));
                }
            }
            ServerMsg::Health(health) => self.relay_does(health),
            ServerMsg::OneTimeLow { .. } => self.upload_one_time(),
            ServerMsg::RoomPeers { room, peers } => self.room_peers(room, peers),
            ServerMsg::RateCap {
                room,
                bps,
                loss_pct,
                light,
                video_bps,
                light_video_bps,
                one_video_bps,
            } => {
                if self.call.as_ref().is_some_and(|c| c.room == room) {
                    self.media.set_rate_cap(bps, loss_pct.into(), light);
                    let light = light_video_bps.map(|light| (light, one_video_bps));
                    self.media.video.set_caps(video_bps, light);
                }
            }
            ServerMsg::VideoVersion { room, light } => self.video_version(room, &light),
            ServerMsg::Unheard { room } => self.unheard(room),
            ServerMsg::Asking { waiting } => self.asking(waiting),
            ServerMsg::Welcome { .. }
            | ServerMsg::Outside { .. }
            | ServerMsg::Entry { .. }
            | ServerMsg::Members { .. }
            | ServerMsg::Decided { .. }
            | ServerMsg::Bundle { .. }
            | ServerMsg::Pong { .. }
            | ServerMsg::Replaced
            | ServerMsg::Challenge { .. }
            | ServerMsg::WebCerts { .. }
            | ServerMsg::BlobCreated { .. }
            | ServerMsg::BlobStored { .. }
            | ServerMsg::BlobData { .. }
            | ServerMsg::Tokens { .. }
            | ServerMsg::TokenKey { .. }
            | ServerMsg::RecordStored { .. }
            | ServerMsg::Record { .. } => {}
        }
    }

    pub(super) fn request_bundle(&mut self, peer: IdentityKey) {
        if !self.anon_connected || !self.inflight.insert(peer) {
            return;
        }
        let req = self.st.alloc_req();
        let (net, tx) = (self.anon.clone(), self.internal_tx.clone());
        rt::spawn(async move {
            let ask = || fetch_bundle(&net, req, peer);
            let bundle = super::devices::ask_again(ask).await;
            let _ = tx.send(Internal::Bundle(peer, bundle));
        });
    }

    pub(super) fn set_relay(&mut self, addr: &str) {
        match self.st.use_relay(addr) {
            Ok(_) => self.relay_changed(),
            Err(e) => self.error(text!(
                "This relay cannot be used: %{error}",
                error = format!("{e:#}")
            )),
        }
    }

    /// Someone gave us a link: take their relay if we have none yet, or say
    /// that `who` cannot be reached from ours.
    pub(super) fn use_relay_of(&mut self, theirs: Option<Relay>, who: &str) {
        match (theirs, &self.st.relay) {
            (Some(theirs), None) => {
                self.st.relay = Some(theirs.portable());
                self.relay_changed();
            }
            (Some(theirs), Some(mine)) if theirs.addr != mine.addr => {
                self.error(text!(
                    "%{who} uses the relay %{theirs}, and you use %{mine}: you cannot reach \
                     each other until you use the same one (Settings).",
                    who = who,
                    theirs = theirs.addr,
                    mine = mine.addr,
                ));
            }
            _ => {}
        }
    }

    /// The keys of a device, if the relay has them: write what waited for them.
    pub(super) fn bundle_answer(&mut self, peer: IdentityKey, bundle: Option<Box<PrekeyBundle>>) {
        self.inflight.remove(&peer);
        let Some(b) = bundle.filter(|b| id_of(&b.key) == peer) else {
            return;
        };
        match self.st.sessions.start(&self.id, &b) {
            Ok(_) => {
                self.dirty = true;
                let waiting = self.st.pending_plain.remove(&peer).unwrap_or_default();
                for p in waiting {
                    self.send_to_device(peer, p.content, p.msg);
                }
            }
            Err(e) => self.error(text!(
                "Invalid keys for %{who}: %{error}",
                who = short(&peer),
                error = e
            )),
        }
    }
}

/// The keys of `peer` if the relay answers, which it may not have.
pub(super) async fn fetch_bundle(
    net: &Net,
    req: u32,
    identity: IdentityKey,
) -> Option<Option<Box<PrekeyBundle>>> {
    let fetch = ClientMsg::FetchBundle { req, identity };
    match net.request(req, fetch, Duration::from_secs(8)).await {
        Some(ServerMsg::Bundle { bundle, .. }) => Some(bundle),
        _ => None,
    }
}
