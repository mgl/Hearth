//! The call in progress: who is in it, its keys, its sound and its videos.

use super::*;
use crate::calls;
use hearth_crypto::media::{MediaKey, MediaSender, OwnKey};
use hearth_proto::media::MAX_PROOFS;
use std::collections::BTreeMap;

/// How long the microphone is still heard once the key of push-to-talk is
/// released.
pub(super) const TALK_TAIL: Duration = Duration::from_millis(200);

/// How long someone's previous key still opens what they sent with it, once
/// they gave the next one.
pub(super) const OLD_KEY_KEPT: Duration = Duration::from_secs(10);

/// How long a key waits for the relay to say that its owner is in the call.
/// Keys come over another connection than the relay's word.
pub(super) const EARLY_KEY_KEPT: Duration = Duration::from_secs(60);

/// Who comes back to the room unseen by the relay has everyone take a new
/// key and give it to all: at once the first time, then once in so long.
pub(super) const BACK_EVERY: Duration = Duration::from_secs(10);

pub(super) struct Call {
    pub(super) id: CallId,
    pub(super) room: RoomId,
    /// Ours in the room, across connections.
    pub(super) seat: [u8; 16],
    pub(super) conv: ConvId,
    pub(super) phase: CallPhase,
    pub(super) allowed: BTreeSet<IdentityKey>,
    /// Who has our key, and so hears us.
    pub(super) in_room: BTreeSet<IdentityKey>,
    /// Those of them whose key we have, and the epoch of the last one.
    pub(super) keyed: BTreeMap<IdentityKey, u32>,
    /// The last key of those who are not in the room, as far as we know.
    pub(super) early: BTreeMap<IdentityKey, (Instant, u32, MediaKey)>,
    /// Since when each one has the key of this epoch: those before it are to
    /// be forgotten.
    pub(super) current: BTreeMap<IdentityKey, (Instant, u32)>,
    /// We entered the room again: the others may have seen us leave, and
    /// forgotten our key.
    pub(super) back: bool,
    /// Since when each one who came back unseen waits, and whether they did
    /// again since: our next key is still to come.
    pub(super) came_back: BTreeMap<IdentityKey, (Instant, bool)>,
    pub(super) epoch: u32,
    pub(super) muted: bool,
    pub(super) deafened: bool,
    pub(super) audio: Option<AudioEngine>,
    pub(super) audio_error: Option<String>,
    /// We called.
    pub(super) ours: bool,
    pub(super) started: Instant,
    /// Since the other one came.
    pub(super) talking: Option<Instant>,
}

impl Call {
    /// Hear someone in the room with the key they gave us. Returns whether it
    /// is their first.
    fn hear(&mut self, media: &MediaShared, from: IdentityKey, epoch: u32, key: &MediaKey) -> bool {
        media.receiver.lock().add_key(from, epoch, key);
        self.current.insert(from, (Instant::now(), epoch));
        self.keyed.insert(from, epoch).is_none()
    }
}

/// The key of push-to-talk.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Talk {
    #[default]
    Up,
    Down,
    /// Released a moment ago: the end of the last word is still heard.
    Released(Instant),
}

/// A group's calls: one at a time, which changes with the group's secret.
pub(super) fn group_call(g: &GroupState) -> CallId {
    sha256(&[b"hearth-group-call-v1", &g.secret, &g.id])
}

impl Engine {
    /// A group's call follows its secret: move to the new one if we are in
    /// the old one.
    pub(super) fn follow_group_call(&mut self, g: GroupId) {
        if self
            .call
            .as_ref()
            .is_some_and(|c| c.conv == ConvId::Group(g))
        {
            // our videos go on in the new one
            let shown = Source::ALL.map(|s| (s, self.media.video.is_on(s)));
            let absence = self.absence.clone();
            let nothing = video::platform::Devices::new(
                self.media.clone(),
                Arc::default(),
                self.internal_tx.clone(),
                self.audio_enabled,
            );
            let video = std::mem::replace(&mut self.video, nothing);
            self.join_voice(g);
            self.video = video;
            for (s, on) in shown {
                if self.call.is_none() {
                    self.video.stop(s);
                } else if on {
                    self.media.video.show(s, true);
                }
            }
            if self.call.is_some() {
                self.absence = absence;
                self.look();
            }
            self.emit_call();
        }
    }

    pub(super) fn enter_call(
        &mut self,
        id: CallId,
        conv: ConvId,
        phase: CallPhase,
        allowed: BTreeSet<IdentityKey>,
    ) {
        self.tell_own(&Own::Call(id));
        self.media.reset();
        self.media.deafened.store(false, Ordering::Relaxed);
        // initial own key, (re)distributed as peers show up in the room
        self.set_media_key(1, &OwnKey::new(0), None);
        self.media.set_active(true);
        self.end_notes();
        let (audio, audio_error) = self.start_audio(true);
        self.call = Some(Call {
            id,
            room: calls::room(&id),
            seat: random(),
            conv,
            ours: phase == CallPhase::Outgoing,
            phase,
            allowed,
            in_room: BTreeSet::new(),
            keyed: BTreeMap::new(),
            early: BTreeMap::new(),
            current: BTreeMap::new(),
            back: false,
            came_back: BTreeMap::new(),
            epoch: 1,
            muted: false,
            deafened: false,
            audio,
            audio_error,
            started: Instant::now(),
            talking: None,
        });
        self.set_mic();
        self.absence = Absent::new();
        self.join_room();
        self.ask_system();
        self.emit_call();
    }

    fn set_media_key(&self, epoch: u32, key: &OwnKey, delay: Option<Duration>) {
        let me = self.me();
        self.media
            .set_sender(MediaSender::new(&me, epoch, key), delay);
        self.media.video.set_key(me, epoch, key, delay);
    }

    /// Whether the microphone is heard in the call in progress.
    pub(super) fn set_mic(&self) {
        let silent = self.st.push_to_talk.on && self.talk == Talk::Up;
        let muted = self.call.as_ref().is_some_and(|c| c.muted || silent);
        self.media.muted.store(muted, Ordering::Relaxed);
    }

    pub(super) fn talk_ends(&mut self) {
        if matches!(self.talk, Talk::Released(at) if at.elapsed() >= TALK_TAIL) {
            self.talk = Talk::Up;
            self.set_mic();
        }
    }

    /// Enter the room of the call in progress, or enter it again on a new
    /// connection.
    pub(super) fn join_room(&self) {
        if let Some(c) = &self.call {
            self.anon.send(ClientMsg::JoinRoom {
                room: c.room,
                member: calls::member(&c.id, &self.st.me),
                seat: c.seat,
            });
            self.say_if_looking();
        }
    }

    pub(super) fn start_audio(&self, mic: bool) -> (Option<AudioEngine>, Option<String>) {
        self.apply_volumes();
        if !self.audio_enabled {
            return (None, Some("audio disabled".into()));
        }
        match AudioEngine::start(
            self.media.clone(),
            self.events.clone(),
            self.internal_tx.clone(),
            &self.st.devices,
            mic,
        ) {
            Ok(a) => (Some(a), None),
            Err(e) => (None, Some(format!("{e:#}"))),
        }
    }

    /// Reopen the sound devices of the call in progress (new device choice).
    /// Keys, jitter buffers' peers and the room are untouched: only ~100 ms
    /// of audio is lost while the streams restart.
    pub(super) fn restart_audio(&mut self) {
        let Some(c) = self.call.as_mut() else {
            return;
        };
        // release the old devices before opening the new ones
        c.audio = None;
        c.audio_error = None;
        let (audio, audio_error) = self.start_audio(true);
        if let Some(c) = self.call.as_mut() {
            c.audio = audio;
            c.audio_error = audio_error;
        }
        self.emit_call();
    }

    pub(super) fn show(&mut self, source: Source, what: Option<What>) {
        if self.call.is_none() {
            return;
        }
        match what {
            Some(w) => self.video.start(w),
            None => self.video.stop(source),
        }
        self.emit_call();
    }

    pub(super) fn leave_call(&mut self) {
        let Some(c) = self.call.take() else { return };
        for s in Source::ALL {
            self.video.stop(s);
        }
        self.set_mic();
        self.anon.send(ClientMsg::LeaveRoom);
        self.media.reset();
        if self.notes.playing.take().is_some() {
            self.emit(Event::Playing(None));
        }
        drop(c.audio);
        match c.conv {
            ConvId::Direct(peer) => {
                let end = match c.talking {
                    Some(since) => CallEnd::Ended {
                        secs: since.elapsed().as_secs() as u32,
                    },
                    None => {
                        self.send_direct(peer, DirectContent::CallCancel { call: c.id }, None);
                        CallEnd::Missed
                    }
                };
                self.log_call(peer, &c.id, now_millis(), c.ours, end);
            }
            ConvId::Group(g) => {
                self.tell_presence(g, &c.allowed, false);
                self.st.entered = None;
                self.dirty = true;
                if let Some(v) = self.st.in_voice.get_mut(&g).filter(|_| !self.mirroring) {
                    v.remove(&self.st.me);
                }
                self.emit_group(&g);
            }
        }
        self.emit_call();
    }

    /// The relay told us who is in the room. Only peers we allow (the contact,
    /// or current group members) ever receive our media key: a malicious relay
    /// cannot add an eavesdropper.
    pub(super) fn room_peers(&mut self, room: RoomId, peers: Vec<MemberId>) {
        let Some(c) = self.call.as_mut().filter(|c| c.room == room) else {
            return;
        };
        let here = |id: &IdentityKey| peers.iter().any(|m| calls::is_member(&c.id, m, id));
        let now_in: BTreeSet<IdentityKey> = (c.allowed.iter().copied().filter(here))
            // the relay may say anything, a call holds no more
            .take(MAX_PROOFS)
            .collect();
        let back = std::mem::take(&mut c.back);
        if now_in == c.in_room && !back {
            return;
        }
        let left: Vec<IdentityKey> = c.in_room.difference(&now_in).copied().collect();
        let joined = now_in.difference(&c.in_room).next().is_some();
        let had_peers = !c.in_room.is_empty();
        c.in_room = now_in.clone();
        for l in &left {
            c.keyed.remove(l);
            self.media.receiver.lock().remove_sender(l);
            self.media.video.remove(l);
        }
        for p in &now_in {
            if let Some((_, epoch, key)) = c.early.remove(p) {
                c.hear(&self.media, *p, epoch, &key);
            }
        }
        if !now_in.is_empty() {
            c.talking.get_or_insert_with(Instant::now);
            c.phase = CallPhase::Active;
        }
        let conv = c.conv;
        let direct_ended = matches!(conv, ConvId::Direct(_)) && had_peers && now_in.is_empty();
        // on every membership change: leavers can't listen to the future,
        // joiners can't decrypt the past
        self.change_media_key();
        if direct_ended {
            self.emit(Event::Notice(text!("Call ended.")));
            self.end_call();
            return;
        }
        self.sound_of_peers(joined, !left.is_empty());
        if let ConvId::Group(g) = conv {
            self.emit_group(&g);
        }
        self.emit_call();
    }

    /// Take a new media key, and give it to those in the room.
    fn change_media_key(&mut self) {
        let Some(c) = self.call.as_mut() else { return };
        c.epoch = c.epoch.wrapping_add(1);
        let (call, epoch, to) = (c.id, c.epoch, c.in_room.clone());
        let key = OwnKey::new(to.len());
        self.set_media_key(epoch, &key, Some(Duration::from_millis(150)));
        for (place, p) in to.into_iter().enumerate() {
            let key = key.given_to(place);
            self.send_direct(p, DirectContent::CallKey { call, epoch, key }, None);
        }
    }

    /// Forget the keys that are no longer used: what was said must stay secret
    /// even from who takes the memory of this device later in the call.
    pub(super) fn forget_old_keys(&mut self) {
        self.media.change_key();
        let Some(c) = self.call.as_mut() else { return };
        c.early.retain(|_, (since, ..)| {
            let late = since.elapsed() >= EARLY_KEY_KEPT;
            !late
        });
        let old =
            |_: &IdentityKey, (since, _): &mut (Instant, u32)| since.elapsed() >= OLD_KEY_KEPT;
        for (who, (_, epoch)) in c.current.extract_if(.., old) {
            self.media.receiver.lock().keep_only(&who, epoch);
        }
        let waited =
            |_: &IdentityKey, (since, _): &mut (Instant, bool)| since.elapsed() >= BACK_EVERY;
        let late = c.came_back.extract_if(.., waited);
        // all of them: only one key is taken for those who came back again
        if late.filter(|(_, (_, again))| *again).count() > 0 {
            self.change_media_key();
        }
    }

    /// Call someone.
    pub(super) fn start_call(&mut self, peer: IdentityKey) {
        let conv = ConvId::Direct(peer);
        if !self.may_send(conv, guard::CALL_COST) {
            return;
        }
        self.leave_call();
        self.ensure_contact(peer, true);
        let call: CallId = random();
        self.enter_call(call, conv, CallPhase::Outgoing, [peer].into());
        self.send_direct(peer, DirectContent::CallInvite { call }, None);
    }

    pub(super) fn accept_call(&mut self, call: CallId) {
        if let Some((from, _)) = self.ringing.remove(&call) {
            self.leave_call();
            let conv = ConvId::Direct(from);
            self.enter_call(call, conv, CallPhase::Active, [from].into());
        }
    }

    pub(super) fn decline_call(&mut self, call: CallId) {
        if let Some((from, _)) = self.ringing.remove(&call) {
            self.tell_own(&Own::Call(call));
            self.send_direct(from, DirectContent::CallDecline { call }, None);
            self.log_call(from, &call, now_millis(), false, CallEnd::Declined);
        }
    }

    /// Join the voice channel of a group.
    pub(super) fn join_voice(&mut self, g: GroupId) {
        let me = self.me();
        let Some(gr) = self.st.groups.get(&g) else {
            return;
        };
        let call = group_call(&gr.state);
        if self.call.as_ref().is_some_and(|c| c.id == call) {
            return;
        }
        let members = gr.state.members.iter().copied();
        let members: BTreeSet<IdentityKey> = members.filter(|m| *m != me).collect();
        self.leave_call();
        self.enter_call(call, ConvId::Group(g), CallPhase::Active, members.clone());
        self.tell_presence(g, &members, true);
        self.st.in_voice.entry(g).or_default().insert(me);
        self.st.entered = Some(g);
        self.dirty = true;
        self.emit_group(&g);
    }

    /// Tell `members` that we join or leave the voice channel of their group.
    fn tell_presence(&mut self, group: GroupId, members: &BTreeSet<IdentityKey>, joined: bool) {
        for m in members {
            let presence = DirectContent::VoicePresence { group, joined };
            self.send_direct(*m, presence, None);
        }
        self.tell_own(&Own::Voice { group, joined });
    }

    /// Tell `to`, who may not know it, that we are in the voice channel of
    /// their group, if we are.
    pub(super) fn tell_if_in_voice(&mut self, to: IdentityKey, group: GroupId) {
        let call = self.call.as_ref();
        if call.is_some_and(|c| c.conv == ConvId::Group(group)) {
            let joined = true;
            let here = DirectContent::VoicePresence { group, joined };
            self.send_direct(to, here, None);
        }
    }

    /// The app starts: if it stopped without leaving a voice channel, say now
    /// that we are no longer there.
    pub(super) fn not_in_voice(&mut self) {
        let Some(g) = self.st.entered.take() else {
            return;
        };
        self.dirty = true;
        if let Some(gr) = self.st.groups.get(&g) {
            let members = gr.state.members.iter().copied().collect();
            self.tell_presence(g, &members, false);
        }
        if let Some(v) = self.st.in_voice.get_mut(&g) {
            v.remove(&self.st.me);
        }
        self.emit_group(&g);
    }

    /// Someone calls us.
    pub(super) fn peer_calls(&mut self, from: IdentityKey, ts: u64, call: CallId) {
        if !self.st.trusts(&from) {
            return; // only accepted contacts may ring us
        }
        let conv = ConvId::Direct(from);
        if !self.takes(conv, from, guard::CALL_COST, ts) {
            return;
        }
        if !self.st.rings_for(&from) {
            // they are told nothing: a refusal at once would say that we are
            // there
            self.log_call(from, &call, ts, false, CallEnd::Missed);
            return;
        }
        // they gave up on the one before
        let before = self.ringing.iter().find(|(_, (f, _))| *f == from);
        if let Some(before) = before.map(|(c, _)| *c).filter(|c| *c != call) {
            self.stop_ringing(before, CallEnd::Missed);
        }
        if now_millis().saturating_sub(ts) > RING_TIMEOUT.as_millis() as u64 {
            // delivered after being offline
            self.log_call(from, &call, ts, false, CallEnd::Missed);
            return;
        }
        self.ringing.insert(call, (from, Instant::now()));
        self.emit(Event::IncomingCall { call, from });
        self.ring();
    }

    pub(super) fn peer_declines(&mut self, from: IdentityKey, call: CallId) {
        let ours = |c: &Call| c.id == call && c.conv == ConvId::Direct(from);
        if self.call.as_ref().is_some_and(ours) {
            self.log_call(from, &call, now_millis(), true, CallEnd::Declined);
            self.emit(Event::Notice(text!("Call declined.")));
            self.end_call();
        }
    }

    /// The key of someone's sound and videos in the call in progress. It is of
    /// no use until the relay says that they are in the room: they are shown
    /// from then on, and hear us.
    pub(super) fn peer_media_key(
        &mut self,
        from: IdentityKey,
        call: CallId,
        epoch: u32,
        key: &MediaKey,
    ) {
        let expected = |c: &&mut Call| c.id == call && c.allowed.contains(&from);
        let Some(c) = self.call.as_mut().filter(expected) else {
            return;
        };
        if !c.in_room.contains(&from) {
            let early = (Instant::now(), epoch, key.clone());
            c.early.insert(from, early);
            return;
        }
        // Keys only go up: they stopped and came back before the relay saw
        // them leave. They lost our key, and theirs starts over.
        let back = c.keyed.get(&from).is_some_and(|last| epoch <= *last);
        if back {
            self.media.receiver.lock().remove_sender(&from);
            self.media.video.remove(&from);
        }
        let mut soon = false;
        if back {
            match c.came_back.get_mut(&from) {
                Some((_, again)) => (*again, soon) = (true, true),
                None => drop(c.came_back.insert(from, (Instant::now(), false))),
            }
        }
        if c.hear(&self.media, from, epoch, key) || back {
            self.emit_call();
        }
        if back && !soon {
            self.change_media_key();
        }
    }

    pub(super) fn peer_presence(&mut self, from: IdentityKey, ts: u64, g: GroupId, joined: bool) {
        let group = self.st.groups.get(&g);
        if !group.is_some_and(|gr| gr.state.members.contains(&from)) {
            return;
        }
        let v = self.st.in_voice.entry(g).or_default();
        // one delivered after being offline may be long over
        let now = now_millis().saturating_sub(ts) <= RING_TIMEOUT.as_millis() as u64;
        let opens = joined && now && v.is_empty();
        if joined {
            v.insert(from);
        } else {
            v.remove(&from);
        }
        self.dirty = true;
        self.emit_group(&g);
        if opens {
            self.alert_voice(&from, &g);
        }
    }

    /// Calls that rang for too long: theirs is missed, ours is given up.
    pub(super) fn stop_unanswered(&mut self) {
        let ringing = self.ringing.iter();
        let expired = ringing.filter(|(_, (_, since))| since.elapsed() > RING_TIMEOUT);
        for call in expired.map(|(c, _)| *c).collect::<Vec<_>>() {
            self.stop_ringing(call, CallEnd::Missed);
        }
        if let Some(c) = &self.call
            && c.phase == CallPhase::Outgoing
            && c.started.elapsed() > RING_TIMEOUT
        {
            self.emit(Event::Notice(text!(
                "No answer. They may be away, or not be taking calls."
            )));
            self.end_call();
        }
    }

    pub(super) fn set_muted(&mut self, muted: bool) {
        if let Some(c) = self.call.as_mut() {
            c.muted = muted;
        }
        self.set_mic();
        self.emit_call();
    }

    pub(super) fn set_deafened(&mut self, deafened: bool) {
        self.media.deafened.store(deafened, Ordering::Relaxed);
        if let Some(c) = self.call.as_mut() {
            c.deafened = deafened;
        }
        self.emit_call();
    }

    pub(super) fn set_push_to_talk(&mut self, p: PushToTalk) {
        self.st.push_to_talk = p.clone();
        self.dirty = true;
        self.set_mic();
        self.emit(Event::PushToTalk(p));
    }

    /// The key of push-to-talk is held or released.
    pub(super) fn talk(&mut self, down: bool) {
        self.talk = match self.talk {
            _ if down => Talk::Down,
            Talk::Down => Talk::Released(Instant::now()),
            before => before,
        };
        self.set_mic();
    }

    pub(super) fn set_voice_settings(&mut self, v: VoiceSettings) {
        if v != self.st.voice {
            self.st.voice = v;
            self.dirty = true;
            self.media.voice.store(v.to_bits(), Ordering::Relaxed);
        }
        self.emit(Event::VoiceSettings(v));
    }

    pub(super) fn set_loudness(&mut self, l: Loudness) {
        let l = Loudness {
            microphone: l.microphone.min(MAX_VOLUME),
            speakers: l.speakers.min(MAX_VOLUME),
        };
        self.st.loudness = l;
        self.dirty = true;
        self.media.microphone.set(l.microphone);
        self.media.speakers.set(l.speakers);
    }

    /// Use other sound devices or another camera, at once in a call.
    pub(super) fn set_devices(&mut self, d: DeviceChoice) {
        if d != self.st.devices {
            let old = std::mem::replace(&mut self.st.devices, d.clone());
            self.dirty = true;
            if AudioEngine::RESTART_ON_DEVICE_CHANGE
                && (&old.input, &old.output) != (&d.input, &d.output)
            {
                self.restart_audio();
            }
            if old.camera != d.camera && self.video.on(Source::Camera) {
                self.video.start(What::Camera(d.camera.clone()));
            }
        }
        self.emit(Event::DeviceChoice(d));
    }

    /// One of our videos stopped by itself, or could not start.
    pub(super) fn video_ended(&mut self, source: Source, run: u32, error: Option<String>) {
        if !self.video.ended(source, run) {
            return;
        }
        if let Some(e) = error {
            self.error(match source {
                Source::Camera => text!("The camera stopped: %{error}", error = e),
                Source::Screen => text!("Screen sharing stopped: %{error}", error = e),
            });
        }
        self.emit_call();
    }
}
