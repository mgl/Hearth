//! Tests of the engine: here what it exchanges with the relay, and in the
//! modules what it is about.

use super::bench::{Bench, PEER};
use super::call::{BACK_EVERY, EARLY_KEY_KEPT, OLD_KEY_KEPT, TALK_TAIL, group_call};
use super::relay::{MIN_ONE_TIME, ONE_TIME_BATCH};
use super::*;
use crate::calls;
use hearth_crypto::CryptoError;
use hearth_crypto::media::{MediaSender, OwnKey};
use hearth_proto::media::MAX_PROOFS;
use std::sync::LazyLock;

mod bots;
mod call;
mod channels;
mod club;
mod crowd;
mod files;
mod groups;
mod limits;
mod moderation;
mod past;
mod people;
mod progress;
mod scale;
mod wishes;

fn connected() -> NetEvent {
    NetEvent::Connected {
        one_time_remaining: 0,
        signed_prekey: None,
        pass: None,
        max_file: MAX_FILE,
        keep_messages: 2_592_000,
        keep_files: 2_592_000,
        waking: Default::default(),
        name: String::new(),
        tcp: false,
        standing: None,
    }
}

fn offline() -> NetEvent {
    NetEvent::Offline {
        retry_in_ms: Some(0),
        reason: String::new(),
    }
}

// random as real ones are: CodeQL takes a fixed one for a hard-coded salt
static OTHER: LazyLock<IdentityKey> = LazyLock::new(random);
static GROUP: LazyLock<GroupId> = LazyLock::new(random);
static SECRET: LazyLock<[u8; 32]> = LazyLock::new(random);

/// Our group with `PEER`, its administrator, and `OTHER`.
fn group(b: &Bench) -> GroupState {
    group_of(b, *PEER)
}

fn group_of(b: &Bench, admin: IdentityKey) -> GroupState {
    GroupState {
        id: *GROUP,
        secret: *SECRET,
        ..GroupState::new("team".into(), admin, vec![*PEER, *OTHER, b.e.me()])
    }
}

fn members(b: &Bench) -> &[IdentityKey] {
    &b.e.st.groups[&*GROUP].state.members
}

#[tokio::test]
async fn a_message_from_a_clock_ahead_is_dated_when_the_relay_got_it() {
    let mut b = Bench::new("clock");
    for (n, sent) in [(1, 900), (2, u64::MAX)] {
        let (id, body) = ([n; 16], "hi".into());
        let m = Message::text(id, sent, body);
        b.e.direct(*PEER, 1000, DirectContent::Message(m));
    }
    let dates = b.e.st.history[&ConvId::Direct(*PEER)].iter().map(|m| m.ts);
    assert_eq!(dates.collect::<Vec<_>>(), [900, 1000]);
}

#[tokio::test]
async fn a_voice_message_plays_once_downloaded_unless_stopped() {
    let mut b = Bench::new("voice");
    let (conv, id, blob) = (ConvId::Direct(*PEER), MsgId::default(), [1; 16]);
    let file = FileRef {
        parts: vec![Part { blob, key: [1; 32] }],
        size: 1,
        name: String::new(),
        mime: String::new(),
        dims: None,
        duration_ms: Some(1),
    };
    b.e.st.files.insert(id, file);
    for stopped in [true, false] {
        b.e.files = MemoryCache::default();
        b.e.command(Command::PlayVoice { conv, id });
        if stopped {
            b.e.command(Command::StopVoice);
        }
        b.e.internal(Internal::Fetched {
            conv,
            id,
            blob,
            result: Ok(vec![0]),
            from_disk: true,
        });
        let events: Vec<_> = std::iter::from_fn(|| b.events.try_recv().ok()).collect();
        assert!(events.iter().any(|e| matches!(e, Event::File { .. })));
        // playing fails here, without sound devices
        let played = events.iter().any(|e| matches!(e, Event::Error(_)));
        assert_eq!(played, !stopped, "{events:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_prekey_is_replaced_once_connected() {
    let mut b = Bench::new("rotation");
    let current = |b: &Bench| b.e.st.prekeys.signed_prekey(&b.e.id).id;
    b.e.st.prekeys.rotate_signed(0);
    let old = current(&b);
    b.e.maintenance(now_millis());
    assert_eq!(current(&b), old, "nobody would learn the new one");
    b.e.net_event(connected());
    b.e.maintenance(now_millis());
    let new = current(&b);
    assert_ne!(new, old);
    b.e.maintenance(now_millis());
    assert_eq!(current(&b), new, "it is recent");
}

/// What each session was asked to send, as is.
fn left(b: &mut Bench) -> (Vec<ClientMsg>, Vec<ClientMsg>) {
    let out = std::iter::from_fn(|| b.out.try_recv().ok()).collect();
    (
        out,
        std::iter::from_fn(|| b.anon_out.try_recv().ok()).collect(),
    )
}

fn payloads(sent: Vec<ClientMsg>) -> Vec<u8> {
    let payload = |m| match m {
        ClientMsg::Send { payload, .. } => payload[0],
        m => panic!("{m:?}"),
    };
    sent.into_iter().map(payload).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_leaves_before_the_state_it_comes_from_is_saved() {
    let mut b = Bench::new("held");
    b.e.connected = true;
    b.e.enqueue(vec![*PEER], vec![1], None, false);
    b.e.publish_bundle();
    b.e.held.acks.push(7);
    b.e.maintenance(now_millis());
    assert_eq!(left(&mut b), (vec![], vec![]));
    // the disk is full: here a directory takes the place of the file
    let tmp = b.dir.join("state.hearth.tmp");
    std::fs::create_dir(&tmp).unwrap();
    b.flush().await;
    assert!(failed(&b.told()));
    assert_eq!(left(&mut b), (vec![], vec![]));
    // it is not tried again at once
    std::fs::remove_dir(&tmp).unwrap();
    b.flush().await;
    assert_eq!(left(&mut b), (vec![], vec![]));
    assert!(b.e.dirty && b.told().is_empty());
    b.e.save_again = Some(Instant::now());
    b.flush().await;
    let (out, anon) = left(&mut b);
    let [ClientMsg::Ack { ids }, ClientMsg::PublishBundle { .. }] = &out[..] else {
        panic!("{out:?}");
    };
    assert_eq!((&ids[..], payloads(anon)), (&[7][..], vec![1]));
    assert!(!b.e.dirty);
    b.flush().await;
    assert_eq!(left(&mut b), (vec![], vec![]), "once");
}

#[tokio::test]
async fn what_changes_during_a_save_waits_for_the_next() {
    let mut b = Bench::new("saving");
    b.e.enqueue(vec![*PEER], vec![1], None, false);
    b.e.held.acks.push(1);
    b.e.saving = Some(std::mem::take(&mut b.e.held));
    b.e.enqueue(vec![*PEER], vec![2], None, false);
    b.e.held.acks.push(2);
    b.e.dirty = false;
    b.e.flush();
    b.e.internal(Internal::Saved(Err("full".into())));
    assert!(b.e.dirty && b.e.saving.is_none() && failed(&b.told()));
    assert_eq!(b.e.held.acks, [1, 2]);
    assert_eq!(left(&mut b), (vec![], vec![]));
    b.e.saving = Some(std::mem::take(&mut b.e.held));
    b.e.enqueue(vec![*PEER], vec![3], None, false);
    b.e.internal(Internal::Saved(Ok(())));
    let (out, anon) = left(&mut b);
    assert_eq!(out, [ClientMsg::Ack { ids: vec![1, 2] }]);
    assert_eq!(payloads(anon), [1, 2]);
    b.saved();
    assert_eq!(payloads(left(&mut b).1), [3]);
}

/// A disk that takes a second holds back what is to be sent, not the rest.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_disk_does_not_hold_the_engine() {
    let mut b = Bench::new("slow");
    let slow = Duration::from_secs(1);
    b.e.storage.slow = slow;
    b.e.connected = true;
    b.e.enqueue(vec![*PEER], vec![1], None, false);
    let write = |b: &mut Bench, id| {
        let m = Message::text([id; 16], 1, "hi".into());
        b.e.direct(*PEER, 1, DirectContent::Message(m));
    };
    write(&mut b, 1);
    let start = Instant::now();
    b.e.flush();
    // meanwhile
    write(&mut b, 2);
    b.e.command(Command::SetDisplayName("alice".into()));
    b.e.storage.set_passphrase(Some("a new one")).unwrap();
    b.e.flush();
    assert!(start.elapsed() < slow);
    assert_eq!(left(&mut b).1, []);
    b.flush().await;
    assert!(start.elapsed() >= slow);
    assert_eq!(payloads(left(&mut b).1), [1]);
    assert!(b.e.dirty, "the name is for the next save");
    // the last one waits for the one under way, then has it all
    let (tx, mut internal) = mpsc::unbounded_channel();
    b.e.internal_tx = tx;
    b.e.flush();
    b.e.command(Command::SetDisplayName("bob".into()));
    for _ in 0..5 {
        // other news do not count
        b.e.internal_tx.send(Internal::DevicesNotKept).unwrap();
    }
    b.e.last_save(&mut internal).await;
    assert!(b.e.saving.is_none() && !b.e.dirty);
    let dir = b.dir.clone();
    let copy = dir.with_extension("copy");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::copy(dir.join("state.hearth"), copy.join("state.hearth")).unwrap();
    let (_s, st) = Storage::open(&copy, Some("a new one"), 0).unwrap();
    assert_eq!(st.display_name, "bob");
    let pages = std::fs::read_dir(dir.join("history")).unwrap().count();
    assert_eq!(
        pages, 2,
        "messages and ids, without those of the first save"
    );
    let keys = std::fs::read_dir(&dir).unwrap().flatten();
    let key = |f: &std::fs::DirEntry| f.file_name().to_string_lossy().ends_with(".key");
    assert_eq!(keys.filter(key).count(), 0, "the passphrase replaces it");
    std::fs::remove_dir_all(copy).unwrap();
}

#[tokio::test]
async fn prekeys_are_for_the_connection_they_were_made_for() {
    let mut b = Bench::new("prekeys");
    b.e.net_event(connected());
    b.e.saving = Some(std::mem::take(&mut b.e.held));
    b.e.net_event(connected());
    b.e.net_event(connected());
    b.e.saved(Ok(()));
    b.saved();
    let sent = left(&mut b).0;
    let keys = |m: &&ClientMsg| matches!(m, ClientMsg::UploadOneTime { .. });
    assert_eq!((sent.len(), sent.iter().filter(keys).count()), (2, 1));
}

#[tokio::test]
async fn the_whole_outbox_is_sent_again_when_the_session_is_back() {
    let mut b = Bench::new("outbox");
    for n in 0..3 {
        b.e.enqueue(vec![*PEER], vec![n], None, false);
    }
    assert_eq!(b.sent().await.len(), 3);
    b.e.anon_event(offline());
    b.e.anon_event(connected());
    let again: Vec<_> = b
        .sent()
        .await
        .into_iter()
        .map(|m| match m {
            ClientMsg::Send { payload, .. } => payload,
            m => panic!("{m:?}"),
        })
        .collect();
    assert_eq!(again, [[0], [1], [2]], "all of them, in order");
}

#[tokio::test]
async fn a_message_is_sent_once_per_connection_unless_refused() {
    let mut b = Bench::new("once");
    // the signed-in session has no part in it
    for signed_in in [false, true] {
        b.e.connected = signed_in;
        b.e.anon_event(connected());
        b.e.enqueue(vec![*PEER], vec![1], None, false);
        assert_eq!(b.sent().await.len(), 1);
        b.e.maintenance(now_millis());
        assert_eq!(b.sent().await.len(), 0, "on its way");
        let req = b.e.st.outbox[0].req;
        b.e.server_msg(ServerMsg::Error {
            req,
            code: ErrorCode::RateLimited,
        });
        b.e.enqueue(vec![*PEER], vec![2], None, false);
        b.e.maintenance(now_millis());
        b.e.tick();
        assert_eq!(b.sent().await.len(), 0, "it takes no more for now");
        assert!(b.e.is_busy(), "or nothing would wake us");
        b.e.st.outbox.pop_back();
        b.e.send_again = Some(Instant::now());
        b.e.tick();
        assert!(b.e.send_again.is_none());
        assert_eq!(b.sent().await.len(), 1, "signed in: {signed_in}");
        b.e.anon_event(offline());
        b.e.maintenance(now_millis());
        assert_eq!(b.sent().await.len(), 0, "offline");
        b.e.anon_event(connected());
        assert_eq!(b.sent().await.len(), 1, "a new connection");
        b.e.server_msg(ServerMsg::Sent { req, full: vec![] });
        b.e.anon_event(offline());
    }
}

// saving the new one-time keys needs a runtime with threads
#[tokio::test(flavor = "multi_thread")]
async fn the_anonymous_session_follows_the_signed_in_one() {
    let mut b = Bench::new("order");
    let to = |b: &Bench, addr, pin: Option<u8>| {
        let pins: Vec<_> = pin.iter().map(|p| [*p; 32]).collect();
        b.e.anon.targets(addr, &pins)
    };
    b.e.command(Command::SetRelay("one:1".into()));
    assert!(!to(&b, "one:1", None), "not before");
    b.e.net.learn(vec![[1; 32]]);
    b.e.net_event(NetEvent::Pins);
    assert!(!to(&b, "one:1", Some(1)), "nor when the pin is learnt");
    b.e.net_event(connected());
    assert!(to(&b, "one:1", Some(1)), "with the pin just learnt");
    assert!(!to(&b, "one:1", None) && !to(&b, "two:2", Some(1)));
    b.e.net.learn(vec![[2; 32]]);
    b.e.net_event(NetEvent::Pins);
    assert!(to(&b, "one:1", Some(2)), "renewed certificates");
    b.e.command(Command::SetRelay("two:2".into()));
    assert!(!to(&b, "one:1", Some(2)), "still on the previous relay");
    b.e.net_event(NetEvent::Pins); // sent by the connection just left
    b.e.net_event(offline());
    b.e.net_event(connected());
    assert!(to(&b, "two:2", None));
}

#[tokio::test]
async fn a_bundle_is_asked_for_once_per_connection() {
    let fetches = |sent: Vec<ClientMsg>| {
        sent.iter()
            .filter(|m| matches!(m, ClientMsg::FetchBundle { identity, .. } if *identity == *PEER))
            .count()
    };
    let mut b = Bench::new("bundle");
    b.e.anon_connected = false;
    b.e.request_bundle(*PEER);
    assert_eq!(fetches(b.sent().await), 0, "offline");
    b.e.anon_event(connected());
    b.e.request_bundle(*PEER);
    b.e.request_bundle(*PEER);
    assert_eq!(fetches(b.sent().await), 1, "one request in flight");
    b.e.anon_event(offline());
    b.e.request_bundle(*PEER);
    assert_eq!(fetches(b.sent().await), 0, "offline again");
    b.e.anon_event(connected());
    b.e.request_bundle(*PEER);
    assert_eq!(fetches(b.sent().await), 1, "the lost request is repeated");
}

impl Bench {
    /// What the anonymous session was asked to send so far.
    async fn sent(&mut self) -> Vec<ClientMsg> {
        self.saved();
        // requests are sent from tasks of their own
        tokio::task::yield_now().await;
        let all = std::iter::from_fn(|| self.anon_out.try_recv().ok());
        // each connection sends our devices
        all.filter(|m| !matches!(m, ClientMsg::PutRecord { .. }))
            .collect()
    }

    /// What the user was told since the last call.
    pub(super) fn told(&mut self) -> Vec<Event> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }

    /// What `peer`, whose keys we do not have, is to be sent since the
    /// last call.
    fn waiting(&mut self, peer: IdentityKey) -> Vec<DirectContent> {
        let queue = self.e.st.pending_plain.remove(&peer);
        queue.into_iter().flatten().map(|p| p.content).collect()
    }

    /// What a group of this secret was told that waits for `peer`, who was
    /// `told` our key.
    pub(super) fn told_in_group(
        &mut self,
        peer: IdentityKey,
        secret: &[u8; 32],
        told: &[DirectContent],
    ) -> Vec<GroupContent> {
        let mut keys = hearth_crypto::sender_key::GroupKeyStore::default();
        for c in told {
            if let DirectContent::SenderKey(d) = c {
                keys.add(self.e.id.public, d);
            }
        }
        let waiting = self.e.st.pending_envelopes.remove(&peer);
        let opened = waiting.into_iter().flatten().map(|e| {
            let inner = SharedSeal::group(secret).open(&e.payload).unwrap();
            let (message, tag) = (decode(&inner).unwrap(), e.tagger.tag(&peer));
            let plain = keys.decrypt(&peer, &Tagged { message, tag }).unwrap();
            decode(&plain).unwrap()
        });
        opened.collect()
    }

    /// Whether the profile was to be saved.
    pub(super) fn changed(&mut self) -> bool {
        std::mem::take(&mut self.e.dirty)
    }

    /// The names `ids` go by in the call in progress.
    fn names(&self, ids: &[IdentityKey]) -> Vec<MemberId> {
        let call = self.e.call.as_ref().unwrap().id;
        ids.iter().map(|id| calls::member(&call, id)).collect()
    }

    /// The relay says who is in the room of the call in progress.
    pub(super) fn in_room(&mut self, ids: &[IdentityKey]) {
        let (room, names) = (self.e.call.as_ref().unwrap().room, self.names(ids));
        self.e.room_peers(room, names);
    }

    /// In [`group`], as its admin if `ours`.
    pub(super) fn join_group(&mut self, ours: bool) -> GroupId {
        let admin = if ours { self.e.me() } else { *PEER };
        let state = group_of(self, admin);
        let id = state.id;
        self.e.st.groups.insert(id, Group::new(state, admin, true));
        id
    }

    fn state(&self) -> &GroupState {
        &self.e.st.groups[&*GROUP].state
    }

    /// How many times we changed the group.
    fn our_changes(&self) -> u64 {
        self.state().changes_of(&self.e.me())
    }

    fn contact(&self, id: IdentityKey) -> &Contact {
        &self.e.st.contacts[&id]
    }

    fn send_text(&mut self, conv: ConvId, body: &str) {
        self.e.command(Command::SendText {
            conv,
            channel: None,
            body: body.into(),
            reply: None,
        });
    }

    fn receive_text(&mut self, from: IdentityKey) {
        let (id, body) = (random(), "hello".into());
        let text = DirectContent::Message(Message::text(id, 0, body));
        self.e.direct(from, 0, text);
    }

    fn statuses(&self, conv: ConvId) -> Vec<MessageStatus> {
        self.e.st.history[&conv].iter().map(|m| m.status).collect()
    }
}

fn failed(events: &[Event]) -> bool {
    events.iter().any(|e| matches!(e, Event::Error(_)))
}

fn noticed(events: &[Event], what: &str) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::Notice(n) if n.to_string() == what))
}

fn profiles(sent: &[DirectContent]) -> usize {
    sent.iter()
        .filter(|c| matches!(c, DirectContent::Profile { .. }))
        .count()
}

#[test]
fn text_keeps_its_line_breaks_only_where_there_are_lines() {
    assert_eq!(clean(" a\n\tb\u{7} ", 10, true), "a\n\tb");
    assert_eq!(clean(" a\n\tb\u{7} ", 10, false), "ab");
    assert_eq!(clean("abc", 2, true), "ab");
}

#[tokio::test]
async fn signals_too_old_to_matter_are_dropped_and_messages_kept() {
    let mut b = Bench::new("stale");
    let call = [1; 32];
    for ephemeral in [true, false] {
        b.e.enqueue(vec![*PEER], vec![1], None, ephemeral);
    }
    b.e.send_direct(*PEER, DirectContent::CallInvite { call }, None);
    b.e.send_direct(*OTHER, DirectContent::CallInvite { call }, None);
    let (name, picture) = ("me".into(), None);
    b.e.send_direct(
        *OTHER,
        DirectContent::Profile {
            name,
            picture,
            status: None,
        },
        None,
    );
    b.e.st.outbox.iter_mut().for_each(|o| o.created = 1000);
    let waiting = b.e.st.pending_plain.values_mut().flatten();
    waiting.for_each(|p| p.created = 1000);
    let left = |b: &Bench| (b.e.st.outbox.len(), b.e.st.pending_plain.len());
    b.changed();
    b.e.maintenance(1000 + EPHEMERAL_TTL_MS - 1);
    assert_eq!((left(&b), b.changed()), ((2, 2), false));
    b.e.maintenance(1000 + EPHEMERAL_TTL_MS);
    assert_eq!((left(&b), b.changed()), ((1, 1), true));
    assert!(!b.e.st.outbox[0].ephemeral);
    assert_eq!(profiles(&b.waiting(*OTHER)), 1);
}

// saving the new one-time keys needs a runtime with threads
#[tokio::test(flavor = "multi_thread")]
async fn the_relay_gets_one_time_keys_when_it_runs_low() {
    let mut b = Bench::new("one-time");
    let cases = [
        (MIN_ONE_TIME, true, 0),
        (MIN_ONE_TIME - 1, true, ONE_TIME_BATCH),
        // it lost them: those we had are of no use
        (MIN_ONE_TIME, false, ONE_TIME_BATCH),
    ];
    for (one_time_remaining, has_bundle, sent) in cases {
        b.e.st.prekeys.clear_one_time();
        b.e.st.prekeys.generate_one_time(1);
        let signed_prekey = has_bundle.then(|| b.e.st.prekeys.signed_key());
        b.e.net_event(NetEvent::Connected {
            one_time_remaining,
            signed_prekey,
            pass: Some(b.e.st.pass),
            max_file: MAX_FILE,
            keep_messages: 2_592_000,
            keep_files: 2_592_000,
            waking: Default::default(),
            name: String::new(),
            tcp: false,
            standing: None,
        });
        b.saved();
        let kept = usize::from(has_bundle);
        assert_eq!(b.e.st.prekeys.one_time_count(), kept + sent);
        let (out, _) = left(&mut b);
        let count = |f: fn(&ClientMsg) -> bool| out.iter().filter(|m| f(m)).count();
        let uploads = count(|m| matches!(m, ClientMsg::UploadOneTime { .. }));
        assert_eq!(uploads, sent / ONE_TIME_BATCH);
        // the bundle is large: not again for nothing
        let bundles = count(|m| matches!(m, ClientMsg::PublishBundle { .. }));
        assert_eq!(bundles, usize::from(!has_bundle));
    }
}

#[tokio::test]
async fn the_relay_s_answer_is_for_the_message_it_names() {
    let mut b = Bench::new("answers");
    let conv = ConvId::Direct(*PEER);
    for _ in 0..3 {
        b.send_text(conv, "hello");
    }
    let ids: Vec<_> = b.e.st.history[&conv].iter().map(|m| m.id).collect();
    for id in ids {
        b.e.enqueue(vec![*PEER], vec![1], Some((conv, id)), false);
    }
    let reqs: Vec<_> = b.e.st.outbox.iter().map(|o| o.req).collect();
    b.told();
    b.e.server_msg(ServerMsg::Sent {
        req: reqs[1],
        full: vec![],
    });
    use MessageStatus::{Pending, Sent};
    assert_eq!(b.statuses(conv), [Pending, Sent, Pending]);
    let code = ErrorCode::BadRequest;
    b.e.server_msg(ServerMsg::Error { req: reqs[2], code });
    assert!(failed(&b.told()));
    assert_eq!(b.e.st.outbox.len(), 1);
    assert_eq!(b.e.st.outbox[0].req, reqs[0]);
}

#[tokio::test]
async fn the_keys_of_someone_else_are_not_used() {
    let mut b = Bench::new("keys");
    b.e.anon_connected = false;
    let id = Identity::generate();
    let bundle = PrekeyBundle {
        key: id.key().clone(),
        signed_prekey: State::new(now_millis()).prekeys.signed_prekey(&id),
        one_time: None,
    };
    let bundle = Some(Box::new(bundle));
    b.e.internal(Internal::Bundle(*PEER, bundle.clone()));
    assert!(!b.e.st.sessions.has_session(&id.public));
    b.send_text(ConvId::Direct(id.public), "hello");
    b.e.internal(Internal::Bundle(id.public, bundle));
    assert!(b.e.st.sessions.has_session(&id.public));
    b.e.anon_connected = true;
    assert_eq!(b.sent().await.len(), 1);
}

#[tokio::test]
async fn a_file_of_the_maximum_size_is_sent_from_memory() {
    let mut b = Bench::new("size");
    for (more, uploads) in [(1, 0), (0, 1)] {
        b.e.command(Command::SendFile {
            conv: ConvId::Direct(*PEER),
            channel: None,
            name: String::new(),
            data: vec![0; MAX_IN_MEMORY as usize + more],
            caption: String::new(),
            reply: None,
            original: false,
        });
        assert_eq!(b.e.uploads.len(), uploads);
        assert_eq!(failed(&b.told()), uploads == 0);
    }
}

#[tokio::test]
async fn reading_a_conversation_is_told_once() {
    let mut b = Bench::new("read");
    let g = b.join_group(false);
    let mut key = OwnSenderKey::generate();
    b.knows(*PEER);
    b.e.sender_key(*PEER, &key.distribution(g, &b.e.me()));
    for _ in 0..2 {
        b.receive_text(*PEER);
        let text = GroupContent::Message {
            channel: "nowhere".into(),
            message: Message::text(random(), 0, "hello".into()),
        };
        let m = b.sealed_by(&mut key, g, *PEER, &encode(&text).unwrap());
        b.e.group_message(m, 0);
    }
    assert_eq!(b.contact(*PEER).unread, 2);
    assert_eq!(b.e.unread_in(&ConvId::Group(g), None), 2);
    let channel = b.e.st.history[&ConvId::Group(g)][0].channel.clone();
    assert_eq!(channel.as_deref(), Some("general"), "one there is");
    for conv in [ConvId::Direct(*PEER), ConvId::Group(g)] {
        b.told();
        b.changed();
        b.e.command(Command::MarkRead(conv));
        assert_eq!((b.told().len(), b.changed()), (1, true));
        b.e.command(Command::MarkRead(conv));
        assert_eq!((b.told().len(), b.changed()), (0, false));
    }
    assert_eq!(b.contact(*PEER).unread, 0);
    assert_eq!(b.e.unread_in(&ConvId::Group(g), None), 0);
}

#[tokio::test]
async fn messages_that_cannot_be_read_yet_are_kept_up_to_a_limit() {
    let mut b = Bench::new("early");
    let mut key = OwnSenderKey::generate();
    for ts in 0..=PENDING_GROUP_MAX as u64 {
        b.e.group_message(b.sealed_by(&mut key, *GROUP, *PEER, &[]), ts);
    }
    assert_eq!(b.e.st.pending_group.len(), PENDING_GROUP_MAX);
    assert_eq!(b.e.st.pending_group[0].ts, 1, "the oldest goes");
}

#[tokio::test]
async fn who_sends_files_gets_tokens_ahead_once_per_connection() {
    let mut b = Bench::new("tokens");
    // how often the relay was asked for its key, which it gives, but
    // no tokens
    async fn asked(b: &mut Bench) -> usize {
        b.e.maintenance(now_millis());
        let mut asked = 0;
        for m in b.sent().await {
            if let ClientMsg::GetTokenKey { req } = m {
                asked += 1;
                let key = [1; 32];
                b.e.anon.answer(req, ServerMsg::TokenKey { req, key });
            }
        }
        tokio::task::yield_now().await;
        while let Ok(m) = b.out.try_recv() {
            if let ClientMsg::GetTokens { req, .. } = m {
                let code = ErrorCode::QuotaExceeded;
                b.e.net.answer(req, ServerMsg::Error { req, code });
            }
        }
        tokio::task::yield_now().await;
        asked
    }
    b.e.connected = true;
    b.e.anon_event(connected());
    assert_eq!(asked(&mut b).await, 0, "no file was ever sent");
    let wallet = b.e.wallet.clone();
    let first = tokio::spawn(async move { wallet.take(1).await });
    assert_eq!(asked(&mut b).await, 1, "for that file");
    assert_eq!(first.await.unwrap(), Err(crate::wallet::Short::Today));
    for _ in 0..2 {
        assert_eq!(asked(&mut b).await, 1);
        assert_eq!(asked(&mut b).await, 0, "once");
        b.e.anon_event(offline());
        assert_eq!(asked(&mut b).await, 0);
        b.e.anon_event(connected());
    }
    b.e.connected = false;
    assert_eq!(asked(&mut b).await, 0, "it could not grant them");
}

#[tokio::test]
async fn a_file_sent_again_does_not_replace_the_first() {
    let mut b = Bench::new("same-file");
    let id = random();
    for (from, blob) in [(*PEER, [1; 16]), (*PEER, [2; 16]), (*OTHER, [3; 16])] {
        let file = FileRef {
            parts: vec![Part {
                blob,
                key: random(),
            }],
            size: 1,
            name: "notes.txt".into(),
            mime: "text/plain".into(),
            dims: None,
            duration_ms: None,
        };
        let m = Message {
            file: Some(file),
            ..Message::text(id, 0, String::new())
        };
        b.e.direct(from, 0, DirectContent::Message(m));
        assert_eq!(b.e.st.files[&id].id(), [1; 16]);
    }
}

#[tokio::test]
async fn a_passphrase_is_set_and_removed() {
    let mut b = Bench::new("passphrase");
    let secret: String = hearth_crypto::prims::random::<8>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    for p in [Some(Passphrase(secret)), None] {
        let set = p.is_some();
        b.told();
        b.e.dirty = false;
        b.e.command(Command::SetPassphrase(p));
        assert_eq!(b.e.storage.sealer.has_passphrase(), set);
        assert!(b.e.dirty, "the profile is sealed again");
        let told = |e: &Event| matches!(e, Event::Passphrase(on) if *on == set);
        assert!(b.told().iter().any(told));
    }
}
