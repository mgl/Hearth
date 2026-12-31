//! Version 8: nothing about backups, nor how loud the microphone and the
//! speakers are.

use super::Format;
use super::state;
use crate::api::*;
use crate::content::FileRef;
use crate::group::Group;
use crate::seen::Seen;
use crate::store::history::History;
use crate::store::state::*;
use crate::wallet::Stock;
use hearth_crypto::devices::{Root, SignedDevices};
use hearth_crypto::identity::IdentitySecret;
use hearth_crypto::seal::SharedSeal;
use hearth_crypto::sender_key::{GroupId, GroupKeyStore};
use hearth_crypto::session::SessionStore;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::{IdentityKey, Pass};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

#[derive(Serialize, Deserialize)]
pub struct State {
    identity: IdentitySecret,
    me: IdentityKey,
    root: Option<Root>,
    own_devices: SignedDevices,
    people: HashMap<IdentityKey, Person>,
    strangers: VecDeque<IdentityKey>,
    pass: Pass,
    pass_told: HashSet<IdentityKey>,
    passes: HashMap<IdentityKey, Pass>,
    left_out: HashMap<ConvId, u32>,
    list_sent: HashMap<IdentityKey, u64>,
    heard: HashMap<IdentityKey, u64>,
    did: HashMap<(u8, ConvId), u64>,
    display_name: String,
    picture: Option<Arc<Vec<u8>>>,
    status: Option<Status>,
    sharing: Sharing,
    privacy: Privacy,
    turned_away: BTreeSet<IdentityKey>,
    auto_lock: Option<u16>,
    receipts: bool,
    status_given: HashMap<IdentityKey, (SharedSeal, u64)>,
    status_keys: HashMap<IdentityKey, SharedSeal>,
    prekeys: PrekeyStore,
    sessions: SessionStore,
    group_keys: GroupKeyStore,
    own_keys: HashMap<GroupId, OwnGroupKey>,
    contacts: HashMap<IdentityKey, Contact>,
    groups: HashMap<GroupId, Group>,
    joining: HashMap<GroupId, BTreeSet<IdentityKey>>,
    blocked: BTreeMap<IdentityKey, String>,
    history: HashMap<ConvId, History>,
    outbox: VecDeque<OutboxItem>,
    pending_plain: HashMap<IdentityKey, VecDeque<PendingPlain>>,
    pending_envelopes: HashMap<IdentityKey, VecDeque<PendingEnvelope>>,
    pending_group: VecDeque<PendingGroup>,
    pending_sealed: VecDeque<PendingSealed>,
    relay: Option<Relay>,
    relay_names: RelayNames,
    seen: Seen,
    next_req: u32,
    voice: VoiceSettings,
    push_to_talk: PushToTalk,
    background: Option<bool>,
    updates: bool,
    graphics_card: bool,
    screen_sound: bool,
    appearance: Appearance,
    proxy: ProxySettings,
    picker: PickerSettings,
    preferences: Preferences,
    last_there: u64,
    language: Option<String>,
    devices: DeviceChoice,
    alerts: AlertSettings,
    volumes: HashMap<IdentityKey, u8>,
    files: HashMap<MsgId, FileRef>,
    uploads: HashMap<MsgId, Outgoing>,
    saves: HashMap<MsgId, (ConvId, String)>,
    tokens: Arc<Mutex<Stock>>,
    restored: bool,
    device_names: HashMap<IdentityKey, String>,
    removed: bool,
    in_voice: HashMap<GroupId, BTreeSet<IdentityKey>>,
    entered: Option<GroupId>,
}

impl Format for State {
    type Message = MessageView;
    type Id = MsgId;

    fn add_page(&mut self, conv: ConvId, messages: Vec<MessageView>) -> u64 {
        match messages.is_empty() {
            true => 0,
            false => self.history.entry(conv).or_default().append(messages),
        }
    }

    fn set_seen(&mut self, ids: VecDeque<MsgId>) {
        self.seen = ids.into();
    }

    fn first_id(page: &[MsgId]) -> Option<MsgId> {
        page.first().copied()
    }
}

impl From<State> for state::State {
    fn from(old: State) -> Self {
        Self {
            identity: old.identity,
            me: old.me,
            root: old.root,
            own_devices: old.own_devices,
            people: old.people,
            strangers: old.strangers,
            pass: old.pass,
            pass_told: old.pass_told,
            passes: old.passes,
            left_out: old.left_out,
            list_sent: old.list_sent,
            heard: old.heard,
            did: old.did,
            display_name: old.display_name,
            picture: old.picture,
            status: old.status,
            sharing: old.sharing,
            privacy: old.privacy,
            turned_away: old.turned_away,
            auto_lock: old.auto_lock,
            receipts: old.receipts,
            status_given: old.status_given,
            status_keys: old.status_keys,
            prekeys: old.prekeys,
            sessions: old.sessions,
            group_keys: old.group_keys,
            own_keys: old.own_keys,
            contacts: old.contacts,
            groups: old.groups,
            joining: old.joining,
            blocked: old.blocked,
            history: old.history,
            outbox: old.outbox,
            pending_plain: old.pending_plain,
            pending_envelopes: old.pending_envelopes,
            pending_group: old.pending_group,
            pending_sealed: old.pending_sealed,
            relay: old.relay,
            relay_names: old.relay_names,
            seen: old.seen,
            next_req: old.next_req,
            voice: old.voice,
            push_to_talk: old.push_to_talk,
            background: old.background,
            updates: old.updates,
            graphics_card: old.graphics_card,
            screen_sound: old.screen_sound,
            appearance: old.appearance,
            proxy: old.proxy,
            picker: old.picker,
            preferences: old.preferences,
            last_there: old.last_there,
            language: old.language,
            devices: old.devices,
            alerts: old.alerts,
            volumes: old.volumes,
            files: old.files,
            uploads: old.uploads,
            saves: old.saves,
            tokens: old.tokens,
            restored: old.restored,
            device_names: old.device_names,
            removed: old.removed,
            in_voice: old.in_voice,
            entered: old.entered,
            // it was never spoken of: at once
            backups: Backups::default(),
            loudness: Loudness::default(),
        }
    }
}
