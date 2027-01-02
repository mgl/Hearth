//! Main window: one sidebar (direct messages, groups with their channels and
//! voice room, call controls, identity), the conversation view and its
//! composer. Pure view-model: every action is a non-blocking command to the
//! client core; every update arrives as an event.

use crate::i18n::{counted, decimal};
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Edges, ElementId, Entity,
    FocusHandle, FollowMode, FontWeight, Hsla, KeyBinding, ListAlignment, ListState, Pixels, Role,
    SharedString, Stateful, Subscription, Task, Window, actions, div, list, prelude::*, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{self, Escape, Input, InputEvent, InputState, MoveUp, Textarea, TextareaState},
    notification::Notification,
    popover::Popover,
    slider::SliderState,
    tooltip::Tooltip,
    v_flex, window_paddings,
};
use gpui_kit_assets::IconName as I;
use hearth_client::antivirus::{self, Scan};
use hearth_client::*;
use rust_i18n::t;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

mod about;
mod alerts;
mod backup;
mod bots;
mod calls;
mod cards;
mod condition;
mod conversation;
#[cfg(not(target_arch = "wasm32"))]
mod detached;
mod dialogs;
mod door;
mod events;
mod faces;
mod files;
mod form;
mod invites;
#[cfg(not(target_arch = "wasm32"))]
mod kept;
mod keys;
mod lock;
mod media;
mod mention;
mod menus;
mod messages;
mod moving;
mod names;
mod notifications;
mod panes;
mod parts;
mod picker;
mod preferences;
mod privacy;
mod proxy;
mod reading;
mod relays;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod ring;
mod search;
mod sending;
mod settings;
mod shortcuts;
mod sidebar;
mod stage;
mod status;
mod talk;
mod text;
mod typing;
mod viewer;
mod voice_notes;
mod waits;
#[cfg(target_arch = "wasm32")]
mod waking;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use alerts::ToRead;
pub(crate) use alerts::{About, Notices, whose};
use calls::{SPEAKING, volume_slider};
use conversation::COLUMN_W;
use dialogs::{KeptPart, Modal, ShownLink, fits, fmt_lifetime, relay_example, relay_help, typed};
use faces::Faces;
use files::{FileSlot, Lookup, Offers};
use gpui_component::scroll::ScrollableElement;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use kept::Kept;
use lock::Lock;
use menus::OnMenu;
use messages::{Composing, is_slow};
use panes::Panes;
use parts::*;
use picker::Picking;
pub(crate) use relays::Relays;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use relays::left::{Left, Was};
use settings::Settings;
use sidebar::SIDEBAR_W;
pub(crate) use talk::TalkKey;
use talk::{Held, Talking, key_name};

actions!(
    hearth,
    [
        Quit,
        OpenSettings,
        OpenShortcuts,
        AddContact,
        NewGroup,
        ConversationInfo,
        Search,
        ToggleMute,
        ToggleDeafen,
        ToggleCamera,
        CopySelection,
        LockNow,
        Back,
        PreviousConversation,
        NextConversation
    ]
);

/// Narrower than that, the window shows the conversations or the open one. The
/// bar of the relays changes nothing to it.
const NARROW: f32 = 720. + relays::RAIL_W;

/// Width of what shows, without the shadow around the window on Linux.
fn width(window: &Window) -> Pixels {
    let around = window_paddings(window);
    window.viewport_size().width - around.left - around.right
}

/// What the keyboard of a phone and its system bars hide of the window.
fn covered(window: &Window) -> Edges<Pixels> {
    let (all, seen) = (window.viewport_size(), window.fully_visible_bounds());
    Edges {
        top: seen.top(),
        right: all.width - seen.right(),
        bottom: all.height - seen.bottom(),
        left: seen.left(),
    }
}

/// Bring the window before the others. A browser does it for a page when its
/// notification is clicked: asking GPUI too would hide from it that the page
/// has the focus again.
fn come_forward(window: &Window) {
    if cfg!(not(target_arch = "wasm32")) {
        window.activate_window();
    }
}

fn is_narrow(window: &Window) -> bool {
    width(window) < px(NARROW)
}

/// Notices keep a margin on both sides of the narrowest windows.
fn fit_notices(window: &Window, cx: &mut App) {
    let width = (width(window) - px(32.)).min(px(382.));
    gpui_component::Theme::global_mut(cx).notification.width = width;
}

/// The key of the shortcuts, as it is written.
pub(crate) const COMMAND_KEY: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl"
};

pub fn bind_keys(cx: &mut App) {
    // Cmd on macOS, Ctrl elsewhere.
    macro_rules! k {
        ($key:literal) => {
            if cfg!(target_os = "macos") {
                concat!("cmd-", $key)
            } else {
                concat!("ctrl-", $key)
            }
        };
    }
    cx.bind_keys([
        KeyBinding::new(k!("q"), Quit, None),
        KeyBinding::new(k!(","), OpenSettings, Some("HearthApp")),
        KeyBinding::new(k!("/"), OpenShortcuts, Some("HearthApp")),
        KeyBinding::new(k!("n"), AddContact, Some("HearthApp")),
        KeyBinding::new(k!("shift-n"), NewGroup, Some("HearthApp")),
        KeyBinding::new(k!("i"), ConversationInfo, Some("HearthApp")),
        KeyBinding::new(k!("f"), Search, Some("HearthApp")),
        KeyBinding::new(k!("shift-m"), ToggleMute, Some("HearthApp")),
        KeyBinding::new(k!("shift-d"), ToggleDeafen, Some("HearthApp")),
        KeyBinding::new(k!("shift-e"), ToggleCamera, Some("HearthApp")),
        KeyBinding::new(k!("c"), CopySelection, Some("HearthApp")),
        KeyBinding::new(k!("l"), LockNow, Some("HearthApp")),
        KeyBinding::new("alt-up", PreviousConversation, Some("HearthApp")),
        KeyBinding::new("alt-down", NextConversation, Some("HearthApp")),
        KeyBinding::new("escape", Back, Some("HearthSettings")),
    ]);
    relays::bind_keys(cx);
}

/// What a view is told as it is made.
pub(crate) struct Start {
    /// The name of its profile.
    pub(crate) profile: String,
    /// What the profile was opened with.
    pub(crate) passphrase: Option<String>,
    /// Whether it is the one on screen.
    pub(crate) shown: bool,
    /// Its name and its relay are on their way: they are not to be asked.
    pub(crate) given: bool,
    /// The profile is open, and its state here ([`Asked::Ready`]).
    pub(crate) ready: bool,
    /// All the relays, for the settings.
    pub(crate) relays: gpui::AnyView,
    /// The name of the relay, which leads to the others while their bar is
    /// hidden.
    pub(crate) relay_menu: gpui::AnyView,
}

/// What it asks of the window, where the other relays are.
pub(crate) enum Asked {
    /// The profile is open, and its state here.
    Ready,
    /// Back up all the relays in one file, sealed with this.
    BackUp(Passphrase),
    /// The backup of this one.
    BackedUp(Vec<u8>),
    /// Bring back what a file holds: here first, then beside.
    Restore(Vec<u8>, Passphrase),
    /// The profile of a backup, or that of our main device, took the place of
    /// this one.
    Restored,
    /// It has not: its identity is `here`, or the file does not open.
    NotRestored {
        here: bool,
    },
    /// Follow a link to someone on another relay.
    Follow(Link),
    /// Ask for the passphrase again, or count the time until then anew.
    Lock,
    LockChanged,
    /// It was typed here.
    Unlocked,
    /// The user chose something here while another relay is on screen.
    Show,
}

impl gpui::EventEmitter<Asked> for HearthApp {}

/// One relay, and the profile we have on it.
pub struct HearthApp {
    start: Start,
    panes: Panes,
    client: ClientHandle,
    me: IdentityKey,
    me_str: SharedString,
    display_name: String,
    /// The relay's address, `None` until one is set.
    relay: Option<Relay>,
    relay_names: RelayNames,
    /// Whether a passphrase protects the profile.
    passphrase: bool,
    /// The main one first.
    own_devices: Vec<DeviceView>,
    linking: LinkStep,
    /// The code on screen for a new device, as a phone scans it.
    device_link: Option<ShownLink>,
    /// Our main device removed this one.
    removed: bool,
    voice: VoiceSettings,
    push_to_talk: PushToTalk,
    /// Whether its key is held.
    talking: Talking,
    /// Hears the key to hold while another app has the focus, in a call.
    hotkey: Option<(TalkKey, Task<()>)>,
    /// Set while its key is being chosen.
    choosing_key: Option<Subscription>,
    faces: Faces,
    /// Look for updates (desktop).
    updates: bool,
    /// The graphics card may encode and decode videos (desktop).
    loudness: Loudness,
    /// Where a trial of the microphone is.
    trial: Option<Trial>,
    graphics_card: bool,
    screen_sound: bool,
    /// Movement comes before what is written in the screen we show.
    smooth_screen: bool,
    /// Go on once the window is closed (desktop); `None` until the user was
    /// told that it does.
    background: Option<bool>,
    /// What the window before this one left, until the profile is there.
    #[cfg(not(target_arch = "wasm32"))]
    kept: Option<Kept>,
    devices: DeviceChoice,
    proxy: ProxySettings,
    alerts: AlertSettings,
    preferences: Preferences,
    /// When the core was last told that the user is there.
    told_present: u64,
    /// Whether the system asks for fewer animations, once ours says so.
    system_still: Option<bool>,
    /// How loud people are in calls, in percent, when not 100.
    volumes: HashMap<IdentityKey, u8>,
    /// The slider of the volume being changed.
    volume: Option<(IdentityKey, Entity<SliderState>)>,
    /// The notifications of the system.
    notices: Notices,
    #[cfg(target_arch = "wasm32")]
    waking: waking::Waking,
    /// What can be shown, once known, in the dialog that asks.
    screens: Option<Vec<ScreenView>>,
    conn: ConnState,
    /// Where we stand at a private relay, what we write to be let in, and who
    /// uses it if we run it.
    door: DoorView,
    asking: Option<door::Asking>,
    members: Vec<MemberInfo>,
    /// Why the last attempt to connect failed, until one works.
    trouble: Option<SharedString>,
    contacts: BTreeMap<IdentityKey, ContactView>,
    blocked: BTreeMap<IdentityKey, String>,
    groups: BTreeMap<GroupId, GroupView>,
    /// Who is there, among those who tell.
    online: HashMap<IdentityKey, Presence>,
    /// What we say of ourselves, and who sees when we are online.
    saying: Option<Status>,
    sharing: Sharing,
    /// Who may reach us, and how many people that turned away.
    privacy: Privacy,
    turned_away: u32,
    lock: Lock,
    /// Who read what is told, both ways.
    receipts: bool,
    collapsed: BTreeSet<GroupId>,
    nav: sidebar::Nav,
    history: HashMap<ConvId, Vec<MessageView>>,
    current: Option<ConvId>,
    channel: Option<String>,
    visible: Vec<MessageView>,
    /// Conversations asked for in full ([`Command::LoadHistory`]).
    whole: HashSet<ConvId>,
    /// Long messages shown to their end.
    unfolded: HashSet<MsgId>,
    /// Messages whose hidden passages were clicked.
    uncovered: HashSet<MsgId>,
    /// The message we went to, by a search or an answer.
    marked: Option<MsgId>,
    /// What that search was for, word by word.
    sought: Vec<String>,
    search: Entity<InputState>,
    /// Messages that match the search.
    found: Vec<MessageView>,
    list: ListState,
    /// Its width when it was last drawn.
    list_width: Rc<Cell<Option<Pixels>>>,
    composer: Entity<TextareaState>,
    /// What the composer is for, other than a new message.
    composing: Option<Composing>,
    /// The first message that was unread when its conversation opened.
    fresh: Option<MsgId>,
    /// Where the user marked messages as unread: seeing them there does not
    /// make them read.
    kept_unread: Option<(ConvId, Option<String>)>,
    /// What was left in the composer of each conversation.
    drafts: HashMap<(ConvId, Option<String>), SharedString>,
    /// Saves what is being written, after a pause.
    saves_draft: Option<Task<()>>,
    /// Who types where.
    typing: HashMap<(ConvId, Option<String>), Vec<IdentityKey>>,
    /// Whether we say that we type, and are told.
    shares_typing: bool,
    link_previews: bool,
    /// Whether the antivirus looks at files before they are saved.
    file_scan: bool,
    /// Pictures of what links lead to.
    link_pictures: HashMap<MsgId, Arc<gpui::Image>>,
    /// Which messages the search is about, and whether that is on screen.
    filter: Query,
    filter_days: Option<u16>,
    filtering: bool,
    /// For how many seconds the relay keeps files.
    keep_files: Option<u64>,
    /// The message whose reactions are being picked.
    reacting: Option<MsgId>,
    acts: cards::Acts,
    /// The message under the pointer, which shows what can be done with it.
    hovered: Option<MsgId>,
    /// The one whose actions are under the pointer, over another message.
    handled: Option<MsgId>,
    /// The emoji being picked, for the composer or as a reaction.
    picking: Option<Picking>,
    picker_settings: PickerSettings,
    /// What a right click offers.
    menu: Option<menus::Opened>,
    /// The link it was on.
    aimed: text::Aimed,
    /// The picture seen on its own.
    viewer: Option<viewer::Viewer>,
    /// The bar of the relays is beside this.
    relay_bar: bool,
    several_relays: bool,
    /// Which of the names offered for an `@`, or of the emojis for a `:`, is
    /// selected; `None` once they are refused.
    mention: Option<usize>,
    modal: Option<Modal>,
    settings: Option<Settings>,
    waits: waits::Waits,
    /// The window has room for the conversations or for the open one, not for
    /// both ([`NARROW`]).
    narrow: bool,
    /// The title bar shows the app's name.
    titled: bool,
    /// Which of the two shows then.
    listing: bool,
    call: Option<CallView>,
    stage: stage::Stage,
    /// Link quality of the call in progress, once it has been measured.
    quality: Option<CallQuality>,
    incoming: Vec<(CallId, IdentityKey)>,
    levels: HashMap<Option<IdentityKey>, f32>,
    files: HashMap<MsgId, FileSlot>,
    /// Pictures asked for: the others give them their room among the decoded
    /// ones, even those that show.
    asked: HashSet<MsgId>,
    /// The largest that the relay takes, once known.
    max_file: Option<u64>,
    /// For how many seconds it keeps the messages of who is away.
    keep_messages: Option<u64>,
    /// How it does, and what of it the user has closed.
    relay_health: Health,
    health_seen: Health,
    /// Files to save as soon as they arrive.
    save_when_ready: HashSet<MsgId>,
    /// What the antivirus says of those saved.
    scans: HashMap<MsgId, Scan>,
    /// The file whose page on VirusTotal was asked for.
    lookup: Option<(MsgId, Lookup)>,
    /// Those going to the folder chosen for all of them.
    saving: HashMap<MsgId, std::path::PathBuf>,
    /// The voice message being recorded, and the one being played.
    recording: Option<RecordingView>,
    playing: Option<PlayingView>,
    /// The video or the sound being played, the one that will be once it is
    /// there, and why others are not.
    media: Option<Entity<media::Media>>,
    to_play: Option<MsgId>,
    unplayable: HashMap<MsgId, Cow<'static, str>>,
    focus: FocusHandle,
    /// What listens to the core and to clicks on notifications.
    _pumps: Vec<Task<()>>,
    _subs: Vec<Subscription>,
}

impl HearthApp {
    pub(crate) fn new(
        client: ClientHandle,
        start: Start,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder(t!("Select a conversation"))
        });
        let sub = cx.subscribe_in(
            &composer,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift, secondary }
                    if this.enter_sends(*shift, *secondary) =>
                {
                    this.send_composer(window, cx)
                }
                InputEvent::Change => this.typed_more(window, cx),
                _ => {}
            },
        );
        let search = Self::text_input(t!("Search"), None, window, cx);
        let searching = cx.subscribe_in(&search, window, |this, _, ev, window, cx| match ev {
            InputEvent::Change => this.search_changed(cx),
            InputEvent::PressEnter { .. } => this.open_first(window, cx),
            _ => {}
        });
        // Event pump: everything pending is applied in one update and one frame.
        let events = client.events.clone();
        let events = cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 512 {
                    match events.try_recv() {
                        Ok(e) => batch.push(e),
                        Err(_) => break,
                    }
                }
                let alive =
                    this.update_in(cx, |this, window, cx| this.on_events(batch, window, cx));
                if alive.is_err() {
                    break;
                }
            }
        });
        Self::follow_pictures(&client, window, cx);
        let active = cx.observe_window_activation(window, |this, window, cx| {
            this.look(window, cx);
            // the pictures that move start again
            this.panes.draw_main(cx);
            if !window.is_window_active() {
                this.talk(Held::Here, false); // its release would go unseen
            }
        });
        let resized = cx.observe_window_bounds(window, |this, window, cx| {
            fit_notices(window, cx);
            this.picker_resized(window, cx);
            let narrow = is_narrow(window);
            if std::mem::replace(&mut this.narrow, narrow) != narrow {
                this.settings_resized();
                this.look(window, cx);
                cx.notify();
            }
        });
        fit_notices(window, cx);
        let panes = Panes::new(&search, &composer, cx);
        let list = ListState::new(0, ListAlignment::Bottom, px(800.));
        list.set_follow_mode(FollowMode::Tail);
        let me = client.me;
        let focus = cx.focus_handle();
        if start.shown {
            window.focus(&focus, cx);
        }
        let profile = start.profile.clone();
        Self {
            start,
            panes,
            me_str: identity_to_string(&me).into(),
            me,
            client,
            display_name: String::new(),
            relay: None,
            relay_names: RelayNames::default(),
            passphrase: false,
            own_devices: Vec::new(),
            linking: LinkStep::Idle,
            device_link: None,
            removed: false,
            voice: VoiceSettings::default(),
            push_to_talk: PushToTalk::default(),
            talking: Talking::default(),
            hotkey: None,
            choosing_key: None,
            faces: Faces::default(),
            updates: true,
            loudness: Loudness::default(),
            trial: None,
            graphics_card: true,
            screen_sound: true,
            smooth_screen: false,
            background: None,
            #[cfg(not(target_arch = "wasm32"))]
            kept: None,
            devices: DeviceChoice::default(),
            proxy: ProxySettings::default(),
            alerts: AlertSettings::default(),
            preferences: Preferences::default(),
            told_present: 0,
            system_still: None,
            volumes: HashMap::new(),
            volume: None,
            notices: Notices::new(profile),
            #[cfg(target_arch = "wasm32")]
            waking: Default::default(),
            screens: None,
            conn: ConnState::Connecting { attempt: 0 },
            door: DoorView::default(),
            asking: None,
            members: Vec::new(),
            trouble: None,
            contacts: BTreeMap::new(),
            blocked: BTreeMap::new(),
            groups: BTreeMap::new(),
            online: HashMap::new(),
            saying: None,
            sharing: Sharing::default(),
            privacy: Privacy::default(),
            turned_away: 0,
            lock: Lock::default(),
            receipts: false,
            collapsed: BTreeSet::new(),
            nav: sidebar::Nav::default(),
            history: HashMap::new(),
            current: None,
            channel: None,
            visible: Vec::new(),
            whole: HashSet::new(),
            unfolded: HashSet::new(),
            uncovered: HashSet::new(),
            marked: None,
            sought: Vec::new(),
            search,
            found: Vec::new(),
            list,
            list_width: Rc::default(),
            composer,
            composing: None,
            fresh: None,
            kept_unread: None,
            drafts: HashMap::new(),
            saves_draft: None,
            typing: HashMap::new(),
            shares_typing: false,
            link_previews: true,
            file_scan: false,
            link_pictures: HashMap::new(),
            filter: Query::default(),
            filter_days: None,
            filtering: false,
            keep_files: None,
            reacting: None,
            acts: cards::Acts::default(),
            hovered: None,
            handled: None,
            picking: None,
            picker_settings: PickerSettings::default(),
            menu: None,
            aimed: text::Aimed::default(),
            viewer: None,
            relay_bar: false,
            several_relays: false,
            mention: None,
            modal: None,
            settings: None,
            waits: Default::default(),
            narrow: is_narrow(window),
            titled: crate::frame::has_title_bar(window),
            listing: false,
            call: None,
            stage: stage::Stage::default(),
            recording: None,
            playing: None,
            media: None,
            to_play: None,
            unplayable: HashMap::new(),
            quality: None,
            incoming: Vec::new(),
            levels: HashMap::new(),
            files: HashMap::new(),
            asked: HashSet::new(),
            max_file: None,
            keep_messages: None,
            relay_health: Health::default(),
            health_seen: Health::default(),
            saving: HashMap::new(),
            scans: HashMap::new(),
            lookup: None,
            save_when_ready: HashSet::new(),
            focus,
            _pumps: vec![events],
            _subs: vec![sub, searching, active, resized],
        }
    }

    /// Whether the profile has a name and a relay.
    pub(crate) fn is_set_up(&self) -> bool {
        !self.display_name.is_empty() && self.relay.is_some()
    }

    /// Nobody known yet: a backup can take the place of this profile.
    fn is_new(&self) -> bool {
        self.own_devices.len() < 2 && self.contacts.is_empty() && self.groups.is_empty()
    }

    pub fn shutdown(&self) {
        self.client.send(Command::Shutdown);
    }

    /// What a button does when it only asks the client core for something.
    fn sends(&self, command: Command) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let client = self.client.clone();
        move |_, _, _| client.send(command.clone())
    }

    /// Whether the conversations show in the place of the open one, in a
    /// narrow window.
    fn lists(&self) -> bool {
        let some = !self.contacts.is_empty() || !self.groups.is_empty();
        self.listing || (self.current.is_none() && some)
    }

    /// The same, unless the settings are open.
    fn shows_list(&self) -> bool {
        self.settings.is_none() && self.lists()
    }

    /// Whether the open conversation is on screen.
    fn reads(&self) -> bool {
        self.start.shown
            && self.settings.is_none()
            && !self.lock.on()
            && !(self.narrow && self.lists())
    }

    /// Beside the sidebar: the videos of the call and the conversation.
    fn render_main(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let whole = self.stage_is_whole();
        v_flex()
            .size_full()
            .children(self.render_stage(p, cx))
            .when(!whole, |d| {
                let conversation = self.render_conversation(p, cx);
                d.child(div().flex().flex_1().min_h_0().w_full().child(conversation))
            })
    }
}

impl Render for HearthApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        if let Some(screen) = self.render_lock(cx) {
            return screen;
        }
        let picker = self.render_picker(window, cx);
        let menu = self.render_menu(window);
        let viewer = self.render_viewer(window, cx);
        let titled = crate::frame::has_title_bar(window);
        if std::mem::replace(&mut self.titled, titled) != titled {
            self.panes.draw_sidebar(cx);
        }
        self.nav.fit(window);
        let incoming = self.render_incoming(p, cx).map(|e| e.into_any_element());
        let settings = self.settings.as_ref();
        let settings = settings.map(|s| self.render_settings(s, p, cx));
        // the sidebar has the controls of the call
        let no_sidebar = settings.is_some() || (self.narrow && !self.lists());
        let call = self.call.as_ref().filter(|_| no_sidebar);
        let call = call.map(|c| self.render_call_bar(c, p, cx));
        let body = match settings {
            Some(settings) => settings.into_any_element(),
            None => self
                .panes
                .render(self.narrow.then(|| self.lists()), window)
                .into_any_element(),
        };
        messages::with_emojis(v_flex().size_full())
            .children(call)
            .child(div().flex_1().min_h_0().w_full().child(body))
            .key_context("HearthApp")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, e, window, cx| {
                this.key_down(e, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.close_top(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &input::Copy, window, cx| {
                // nothing is selected where one writes: what is, elsewhere
                let none = this.composer.read(cx).selected_range().is_empty()
                    && this.search.read(cx).selected_range().is_empty();
                if none && this.reads() && this.copy_selection(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelection, window, cx| {
                this.copy_selection(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenShortcuts, window, cx| this.open_shortcuts(window, cx)),
            )
            .on_action(cx.listener(|this, _: &PreviousConversation, window, cx| {
                this.next_conversation(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NextConversation, window, cx| {
                this.next_conversation(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &AddContact, window, cx| {
                this.open_add_contact(None, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &NewGroup, window, cx| this.open_new_group(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ConversationInfo, window, cx| {
                if let Some(conv) = this.current.filter(|_| this.reads()) {
                    this.open_info(conv, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.close_settings(window, cx);
                this.listing = true;
                cx.notify();
                this.search.update(cx, |s, cx| s.focus(window, cx))
            }))
            .on_action(cx.listener(|this, _: &LockNow, window, cx| this.lock_now(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                this.shutdown();
                cx.quit();
            }))
            .relative()
            .bg(p.bg)
            .text_color(p.fg)
            .children(viewer)
            .children(picker)
            .children(menu)
            .children(incoming)
            .into_any_element()
    }
}
