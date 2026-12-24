//! Main window: one sidebar (direct messages, groups with their channels and
//! voice room, call controls, identity), the conversation view and its
//! composer. Pure view-model: every action is a non-blocking command to the
//! client core; every update arrives as an event.

use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, ElementId, Entity, FocusHandle,
    FollowMode, FontWeight, Hsla, KeyBinding, ListAlignment, ListState, SharedString, Stateful,
    Subscription, SystemNotification, SystemNotificationAction, SystemNotificationResponse, Task,
    Window, actions, div, list, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt,
    avatar::Avatar,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    dialog::{Dialog, DialogFooter},
    h_flex,
    input::{Escape, Input, InputEvent, InputState, MoveUp, Textarea, TextareaState},
    notification::Notification,
    popover::Popover,
    searchable_list::SearchableListItem,
    select::{Select, SelectState},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    v_flex,
};
use gpui_kit_assets::IconName as I;
use hearth_client::*;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

mod devices;
mod faces;
mod mention;
mod messages;
mod search;
mod stage;
mod talk;
use crate::hotkey::Hotkey;
use faces::Faces;
use messages::{Composing, Pasted};
use talk::{Held, Talking, key_name};

actions!(
    hearth,
    [
        Quit,
        OpenSettings,
        AddContact,
        NewGroup,
        ConversationInfo,
        Search,
        ToggleMute,
        ToggleDeafen,
        ToggleCamera
    ]
);

/// Longest message the composer accepts (the protocol caps payloads anyway).
const MAX_MESSAGE_CHARS: usize = 8000;
const SIDEBAR_W: f32 = 272.;
const SPEAKING: f32 = 0.08;
/// Images up to this size are fetched and shown in the conversation.
const INLINE_IMAGE: u64 = 16 << 20;
/// Largest preview of an image, in pixels.
const PREVIEW_W: f32 = 360.;
const PREVIEW_H: f32 = 280.;

/// What the view knows of a message's file.
enum FileSlot {
    /// Uploading or downloading.
    Transfer {
        done: u64,
        total: u64,
    },
    Ready {
        data: Arc<Vec<u8>>,
        image: Option<Arc<gpui::Image>>,
    },
    Failed(String),
}

fn image_format(mime: &str) -> Option<gpui::ImageFormat> {
    use gpui::ImageFormat as F;
    Some(match mime {
        "image/png" => F::Png,
        "image/jpeg" => F::Jpeg,
        "image/gif" => F::Gif,
        "image/webp" => F::Webp,
        "image/bmp" => F::Bmp,
        _ => return None,
    })
}

/// A voice message's length or position: `m:ss`, to the nearest second.
fn fmt_ms(ms: u32) -> String {
    let s = (ms + 500) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

fn fmt_size(n: u64) -> String {
    match n {
        0..1_000 => format!("{n} B"),
        1_000..1_000_000 => format!("{:.1} KB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.2} GB", n as f64 / 1e9),
    }
}

/// The size of an image's preview: at most [`PREVIEW_W`] x [`PREVIEW_H`],
/// never enlarged.
fn preview_size((w, h): (u32, u32)) -> (f32, f32) {
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let k = (PREVIEW_W / w).min(PREVIEW_H / h).min(1.);
    ((w * k).max(24.), (h * k).max(24.))
}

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
        KeyBinding::new(k!("n"), AddContact, Some("HearthApp")),
        KeyBinding::new(k!("shift-n"), NewGroup, Some("HearthApp")),
        KeyBinding::new(k!("i"), ConversationInfo, Some("HearthApp")),
        KeyBinding::new(k!("f"), Search, Some("HearthApp")),
        KeyBinding::new(k!("shift-m"), ToggleMute, Some("HearthApp")),
        KeyBinding::new(k!("shift-d"), ToggleDeafen, Some("HearthApp")),
        KeyBinding::new(k!("shift-e"), ToggleCamera, Some("HearthApp")),
    ]);
}

/// Colours read once per render from the active theme.
#[derive(Clone, Copy)]
struct Pal {
    bg: Hsla,
    fg: Hsla,
    muted: Hsla,
    muted_fg: Hsla,
    border: Hsla,
    side: Hsla,
    side_fg: Hsla,
    side_active: Hsla,
    side_active_fg: Hsla,
    side_border: Hsla,
    primary: Hsla,
    primary_fg: Hsla,
    success: Hsla,
    warning: Hsla,
    danger: Hsla,
    popover: Hsla,
    radius: gpui::Pixels,
}

impl Pal {
    fn of(cx: &App) -> Self {
        let t = cx.theme();
        Self {
            bg: t.background,
            fg: t.foreground,
            muted: t.muted,
            muted_fg: t.muted_foreground,
            border: t.border,
            side: t.sidebar,
            side_fg: t.sidebar_foreground,
            side_active: t.sidebar_accent,
            side_active_fg: t.sidebar_accent_foreground,
            side_border: t.sidebar_border,
            primary: t.primary,
            primary_fg: t.primary_foreground,
            success: t.success,
            warning: t.warning,
            danger: t.danger,
            popover: t.popover,
            radius: t.radius,
        }
    }
}

enum Modal {
    AddContact {
        id: Entity<InputState>,
        name: Entity<InputState>,
        error: Option<SharedString>,
    },
    CreateGroup {
        name: Entity<InputState>,
        selected: BTreeSet<IdentityKey>,
    },
    AddMembers {
        group: GroupId,
        selected: BTreeSet<IdentityKey>,
    },
    AddChannel {
        group: GroupId,
        name: Entity<InputState>,
    },
    RenameGroup {
        group: GroupId,
        name: Entity<InputState>,
    },
    /// Remove a channel, for everyone.
    RemoveChannel(GroupId, String),
    Settings {
        name: Entity<InputState>,
        relay: Entity<InputState>,
        /// Edited copy, applied on save.
        voice: VoiceSettings,
        talk: PushToTalk,
        /// Notifications show the text of messages.
        preview: bool,
        updates: bool,
        mic: Entity<DeviceSelect>,
        speakers: Entity<DeviceSelect>,
        camera: Entity<DeviceSelect>,
    },
    /// Choose the screen or the window to show.
    ShareScreen,
    /// The passphrase of a backup, to restore it.
    Restore {
        backup: Vec<u8>,
        passphrase: Entity<InputState>,
    },
    /// Set, change or remove the passphrase, or give a backup its own: the
    /// new one typed twice.
    Passphrase {
        backup: bool,
        new: [Entity<InputState>; 2],
        error: Option<SharedString>,
    },
    /// Our devices, and adding one.
    Devices,
    RemoveDevice(IdentityKey, SharedString),
    /// Become a device of someone: the code, and the name of this one.
    Join([Entity<InputState>; 2]),
    ContactInfo(IdentityKey),
    /// Everyone blocked.
    Blocked,
    GroupInfo(GroupId),
    /// Take back a message we sent.
    DeleteMessage(ConvId, MsgId),
    ClearHistory(ConvId),
    /// Send what was pasted.
    Paste(Pasted),
}

enum ModalKind {
    /// Filled in from a link, to a contact or to a group.
    AddContact(Option<Link>),
    CreateGroup,
    AddMembers(GroupId),
    AddChannel(GroupId),
    RenameGroup(GroupId),
    /// Remove a channel, for everyone.
    RemoveChannel(GroupId, String),
    Settings,
    ShareScreen,
    Passphrase,
    /// Its own passphrase, for a backup to make.
    Backup,
    Restore(Vec<u8>),
    /// Our devices, and adding one.
    Devices,
    RemoveDevice(IdentityKey, SharedString),
    /// Become a device of someone.
    Join,
    ContactInfo(IdentityKey),
    /// Everyone blocked.
    Blocked,
    GroupInfo(GroupId),
    /// Take back a message we sent.
    DeleteMessage(ConvId, MsgId),
    ClearHistory(ConvId),
    /// Send what was pasted.
    Paste(Pasted),
}

/// An entry of the microphone or speaker list; `None` is the system default.
#[derive(Clone)]
struct DeviceItem {
    title: SharedString,
    value: Option<AudioDevice>,
}

impl SearchableListItem for DeviceItem {
    type Value = Option<AudioDevice>;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &Self::Value {
        &self.value
    }
}

type DeviceSelect = SelectState<Vec<DeviceItem>>;

/// "System default", the devices present, and the chosen one if it is not
/// plugged in right now (kept, so that saving does not lose it).
fn device_items(list: &[AudioDevice], chosen: Option<&AudioDevice>) -> Vec<DeviceItem> {
    let mut items = vec![DeviceItem {
        title: "System default".into(),
        value: None,
    }];
    items.extend(list.iter().map(|d| DeviceItem {
        title: d.name.clone().into(),
        value: Some(d.clone()),
    }));
    if let Some(c) = chosen
        && !list.contains(c)
    {
        items.push(DeviceItem {
            title: format!("{} (absent)", c.name).into(),
            value: Some(c.clone()),
        });
    }
    items
}

/// What a system notification is about.
#[derive(Clone, PartialEq, Eq)]
enum About {
    Conv(ConvId, Option<String>),
    Call(CallId),
}

fn voice_setting(set: fn(&mut VoiceSettings, bool)) -> impl Fn(&mut Modal, bool) {
    move |modal, on| {
        if let Modal::Settings { voice, .. } = modal {
            set(voice, on);
        }
    }
}

pub struct HearthApp {
    client: ClientHandle,
    me: IdentityKey,
    me_str: SharedString,
    display_name: String,
    /// The relay's address, `None` until one is set.
    relay: Option<Relay>,
    /// Whether a passphrase protects the profile.
    passphrase: bool,
    /// The main one first.
    own_devices: Vec<DeviceView>,
    linking: LinkStep,
    /// Our main device removed this one.
    removed: bool,
    voice: VoiceSettings,
    push_to_talk: PushToTalk,
    /// Whether its key is held.
    talking: Talking,
    /// Hears the key to hold while another app has the focus, in a call.
    hotkey: Option<(String, Option<Hotkey>, Task<()>)>,
    /// Set while its key is being chosen.
    choosing_key: Option<Subscription>,
    faces: Faces,
    /// Look for updates (desktop).
    pub(crate) updates: bool,
    devices: DeviceChoice,
    alerts: AlertSettings,
    /// How loud people are in calls, in percent, when not 100.
    volumes: HashMap<IdentityKey, u8>,
    /// The slider of the volume being changed.
    volume: Option<(IdentityKey, Entity<SliderState>)>,
    /// What notifications were shown about: the tag of one is its place.
    notified: Vec<About>,
    /// Unread messages counted in the window's title.
    badge: u32,
    /// Devices last shown in the open settings dialog, to redraw its lists
    /// only when something was plugged or unplugged.
    device_lists: Option<(Vec<AudioDevice>, Vec<AudioDevice>)>,
    cameras: Option<Vec<AudioDevice>>,
    /// What can be shown, once known, in the dialog that asks.
    screens: Option<Vec<ScreenView>>,
    /// Bumped each time the settings dialog opens: ends the previous
    /// dialog's device polling.
    settings_opened: u32,
    conn: ConnState,
    contacts: BTreeMap<IdentityKey, ContactView>,
    blocked: BTreeMap<IdentityKey, String>,
    groups: BTreeMap<GroupId, GroupView>,
    collapsed: BTreeSet<GroupId>,
    history: HashMap<ConvId, Vec<MessageView>>,
    current: Option<ConvId>,
    channel: Option<String>,
    visible: Vec<MessageView>,
    /// Conversations asked for in full ([`Command::LoadHistory`]).
    whole: HashSet<ConvId>,
    /// The message we went to, by a search or an answer.
    marked: Option<MsgId>,
    search: Entity<InputState>,
    /// Messages that match the search.
    found: Vec<MessageView>,
    list: ListState,
    composer: Entity<TextareaState>,
    /// What the composer is for, other than a new message.
    composing: Option<Composing>,
    /// What was left in the composer of each conversation.
    drafts: HashMap<(ConvId, Option<String>), SharedString>,
    /// The message whose reactions are being picked.
    reacting: Option<MsgId>,
    /// The message under the pointer, which shows what can be done with it.
    hovered: Option<MsgId>,
    /// Whether an emoji is being picked for the composer.
    picking: bool,
    /// Which of the names offered for an `@` is selected, `None` once they
    /// are refused.
    mention: Option<usize>,
    modal: Option<Modal>,
    call: Option<CallView>,
    stage: stage::Stage,
    /// Link quality of the call in progress, once it has been measured.
    quality: Option<CallQuality>,
    incoming: Vec<(CallId, IdentityKey)>,
    levels: HashMap<Option<IdentityKey>, f32>,
    files: HashMap<MsgId, FileSlot>,
    /// Files to save as soon as they arrive.
    save_when_ready: HashSet<MsgId>,
    /// The voice message being recorded, and the one being played.
    recording: Option<RecordingView>,
    playing: Option<PlayingView>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

fn short(id: &IdentityKey) -> String {
    identity_to_string(id).chars().take(8).collect()
}

fn fmt_time(ts: u64) -> String {
    let Ok(t) = jiff::Timestamp::from_millisecond(ts as i64) else {
        return String::new();
    };
    let tz = jiff::tz::TimeZone::system();
    let z = t.to_zoned_datetime(tz.clone());
    let today = jiff::Timestamp::now().to_zoned_datetime(tz).date();
    if z.date() == today {
        z.strftime("%H:%M").to_string()
    } else {
        z.strftime("%Y-%m-%d %H:%M").to_string()
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().take(12).map(|x| format!("{x:02x}")).collect()
}

fn icon(name: I, size: f32, color: Hsla) -> Icon {
    Icon::new(name).size(px(size)).text_color(color)
}

/// Initials come from words that start with a letter or digit
/// ("Alice (web)" -> "AW", not "A(").
fn avatar(name: &str, size: f32) -> Avatar {
    let clean: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let clean = if clean.is_empty() {
        name.to_string()
    } else {
        clean
    };
    Avatar::new()
        .name(SharedString::from(clean))
        .with_size(px(size))
}

/// Avatar with a ring that lights up while the person is speaking.
fn voice_ring(avatar: Avatar, speaking: bool, p: Pal) -> Div {
    div()
        .flex_none()
        .rounded_full()
        .border_2()
        .border_color(if speaking {
            p.success
        } else {
            gpui::transparent_black()
        })
        .child(avatar)
}

fn count_pill(n: u32, p: Pal) -> Div {
    div()
        .flex_none()
        .min_w(px(18.))
        .h(px(18.))
        .px_1p5()
        .rounded_full()
        .bg(p.primary)
        .text_color(p.primary_fg)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(if n > 99 {
            "99+".to_string()
        } else {
            n.to_string()
        })
}

fn dot(color: Hsla, size: f32) -> Div {
    div().flex_none().size(px(size)).rounded_full().bg(color)
}

fn section(label: &str, p: Pal) -> Div {
    h_flex().px_2().pt_4().pb_1().justify_between().child(
        div()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.muted_fg)
            .child(label.to_string()),
    )
}

fn nav_row(id: impl Into<ElementId>, selected: bool, p: Pal) -> Stateful<Div> {
    let hover = p.side_active.opacity(0.6);
    h_flex()
        .id(id)
        .gap_2()
        .px_2()
        .h(px(32.))
        .rounded(p.radius)
        .text_sm()
        .cursor_pointer()
        .when(selected, |d| {
            d.bg(p.side_active).text_color(p.side_active_fg)
        })
        .when(!selected, move |d| {
            d.text_color(p.side_fg).hover(move |s| s.bg(hover))
        })
}

/// Whether this build looks for updates.
#[cfg(not(target_arch = "wasm32"))]
const UPDATES: bool = hearth_client::update::ENABLED;
#[cfg(target_arch = "wasm32")]
const UPDATES: bool = false;

/// How long messages may be asked to live.
const LIFETIMES: [(Option<u32>, &str); 5] = [
    (None, "Never"),
    (Some(3600), "1 hour"),
    (Some(24 * 3600), "1 day"),
    (Some(7 * 24 * 3600), "1 week"),
    (Some(30 * 24 * 3600), "30 days"),
];

/// Another version of Hearth may offer others.
fn fmt_lifetime(secs: u32) -> String {
    let known = LIFETIMES.iter().find(|(s, _)| *s == Some(secs));
    known.map_or_else(|| format!("{} hours", secs / 3600), |(_, l)| (*l).into())
}

fn field(label: &str, body: impl IntoElement, p: Pal) -> Div {
    v_flex()
        .gap_1p5()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg)
                .child(label.to_string()),
        )
        .child(body)
}

fn section_title(label: &str, p: Pal) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.muted_fg)
        .child(label.to_uppercase())
}

fn mono_box(text: impl Into<SharedString>, p: Pal) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded(p.radius)
        .border_1()
        .border_color(p.border)
        .bg(p.muted.opacity(0.5))
        .font_family("monospace")
        .text_xs()
        .text_color(p.fg)
        .child(text.into())
}

/// The profile of a backup took the place of the one shown.
#[cfg(not(target_arch = "wasm32"))]
pub struct Restored;
#[cfg(not(target_arch = "wasm32"))]
impl gpui::EventEmitter<Restored> for HearthApp {}

impl HearthApp {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder("Select a conversation")
        });
        let sub = cx.subscribe_in(
            &composer,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift: false, .. } => this.send_composer(window, cx),
                InputEvent::Change => this.mention = Some(0),
                _ => {}
            },
        );
        let search = Self::text_input("Search", None, window, cx);
        let searching = cx.subscribe_in(&search, window, |this, _, ev, window, cx| match ev {
            InputEvent::Change => this.search_changed(cx),
            InputEvent::PressEnter { .. } => this.open_first(window, cx),
            _ => {}
        });
        // Event pump: everything pending is applied in one update and one frame.
        let events = client.events.clone();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 512 {
                    match events.try_recv() {
                        Ok(e) => batch.push(e),
                        Err(_) => break,
                    }
                }
                let alive = this.update_in(cx, |this, window, cx| {
                    for e in batch {
                        this.on_event(e, window, cx);
                    }
                    this.show_badge(window);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self::follow_pictures(&client, window, cx);
        let clicks = crate::notify::responses(cx);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(r) = clicks.recv().await {
                let shown = this.update_in(cx, |this, window, cx| {
                    this.on_notification(r, window, cx);
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
        let active = cx.observe_window_activation(window, |this, window, cx| {
            this.mark_read(window, cx);
            if !window.is_window_active() {
                this.talk(Held::Here, false); // its release would go unseen
            }
        });
        let list = ListState::new(0, ListAlignment::Bottom, px(800.));
        list.set_follow_mode(FollowMode::Tail);
        let me = client.me;
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            me_str: identity_to_string(&me).into(),
            me,
            client,
            display_name: String::new(),
            relay: None,
            passphrase: false,
            own_devices: Vec::new(),
            linking: LinkStep::Idle,
            removed: false,
            voice: VoiceSettings::default(),
            push_to_talk: PushToTalk::default(),
            talking: Talking::default(),
            hotkey: None,
            choosing_key: None,
            faces: Faces::default(),
            updates: true,
            devices: DeviceChoice::default(),
            alerts: AlertSettings::default(),
            volumes: HashMap::new(),
            volume: None,
            notified: Vec::new(),
            badge: 0,
            device_lists: None,
            cameras: None,
            screens: None,
            settings_opened: 0,
            conn: ConnState::Connecting { attempt: 0 },
            contacts: BTreeMap::new(),
            blocked: BTreeMap::new(),
            groups: BTreeMap::new(),
            collapsed: BTreeSet::new(),
            history: HashMap::new(),
            current: None,
            channel: None,
            visible: Vec::new(),
            whole: HashSet::new(),
            marked: None,
            search,
            found: Vec::new(),
            list,
            composer,
            composing: None,
            drafts: HashMap::new(),
            reacting: None,
            hovered: None,
            picking: false,
            mention: None,
            modal: None,
            call: None,
            stage: stage::Stage::default(),
            recording: None,
            playing: None,
            quality: None,
            incoming: Vec::new(),
            levels: HashMap::new(),
            files: HashMap::new(),
            save_when_ready: HashSet::new(),
            focus,
            _subs: vec![sub, searching, active],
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

    // -------------------------------------------------------------- files

    fn remeasure(&mut self, id: MsgId) {
        if let Some(ix) = self.visible.iter().rposition(|m| m.id == id) {
            self.list.remeasure_items(ix..ix + 1);
        }
    }

    /// Send files to the open conversation; the composer's text becomes the
    /// caption of the first one.
    fn send_files(
        &mut self,
        files: Vec<(String, Vec<u8>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conv) = self.current.filter(|c| !self.is_request(*c)) else {
            return;
        };
        if files.is_empty() {
            return;
        }
        // the text being edited is another message's
        if matches!(self.composing, Some(Composing::Edit(_))) {
            self.stop_composing(window, cx);
        }
        let mut caption = self.composer.read(cx).value().trim().to_string();
        let mut reply = self.reply_to();
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
        for (name, data) in files {
            if data.len() as u64 > MAX_FILE {
                window.push_notification(
                    Notification::warning(format!(
                        "{name} is too large (at most {}).",
                        fmt_size(MAX_FILE)
                    )),
                    cx,
                );
                continue;
            }
            self.client.send(Command::SendFile {
                conv,
                channel: self.channel.clone(),
                name,
                data,
                caption: std::mem::take(&mut caption),
                reply: reply.take(),
            });
        }
    }

    /// Read files from disk off the UI thread, then send them.
    #[cfg(not(target_arch = "wasm32"))]
    fn send_paths(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = cx.background_spawn(async move {
            paths
                .into_iter()
                .filter(|p| p.is_file())
                .map(|p| {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    let too_big = std::fs::metadata(&p).is_ok_and(|m| m.len() > MAX_FILE);
                    let data = if too_big {
                        Ok(Vec::new())
                    } else {
                        std::fs::read(&p)
                    };
                    (name, too_big, data)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let files = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let mut ok = Vec::new();
                for (name, too_big, data) in files {
                    match data {
                        _ if too_big => window.push_notification(
                            Notification::warning(format!(
                                "{name} is too large (at most {}).",
                                fmt_size(MAX_FILE)
                            )),
                            cx,
                        ),
                        Ok(d) => ok.push((name, d)),
                        Err(e) => window.push_notification(
                            Notification::error(format!("Could not read {name}: {e}")),
                            cx,
                        ),
                    }
                }
                if !ok.is_empty() {
                    this.send_files(ok, window, cx);
                }
            });
        })
        .detach();
    }

    fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current.is_none() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Send".into()),
            });
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(Ok(Some(paths))) = rx.await {
                    let _ =
                        this.update_in(cx, |this, window, cx| this.send_paths(paths, window, cx));
                }
            })
            .detach();
        }
        #[cfg(target_arch = "wasm32")]
        {
            // opened here, during the click: the task below may run too late
            // for the browser to still count it as the user's
            tracing::debug!("ui: file picker");
            let picked = crate::web::pick_files();
            cx.spawn_in(window, async move |this, cx| {
                let picked = picked.await;
                let _ = this.update_in(cx, |this, window, cx| match picked {
                    Ok(files) => this.send_files(files, window, cx),
                    Err(e) => window.push_notification(
                        Notification::error(format!("Could not open the files: {e}")),
                        cx,
                    ),
                });
            })
            .detach();
        }
    }

    /// Have the user choose a file, and read it. In the browser, call this in
    /// a click handler.
    fn pick_file(
        #[cfg_attr(target_arch = "wasm32", allow(unused))] prompt: &'static str,
        #[cfg_attr(target_arch = "wasm32", allow(unused))] cx: &mut Context<Self>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, String>> + use<> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(prompt.into()),
            });
            async move {
                match rx.await {
                    Ok(Ok(Some(paths))) => {
                        let read = paths.first().map(std::fs::read).transpose();
                        read.map_err(|e| e.to_string())
                    }
                    _ => Ok(None),
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let picked = crate::web::pick_files();
            async move { Ok::<_, String>(picked.await?.pop().map(|(_, data)| data)) }
        }
    }

    /// Have the user choose a backup, then ask for its passphrase.
    fn pick_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = Self::pick_file("Restore", cx);
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            let _ = this.update_in(cx, |this, window, cx| match picked {
                Ok(Some(backup)) => this.open_modal(ModalKind::Restore(backup), window, cx),
                Ok(None) => {}
                Err(e) => window.push_notification(
                    Notification::error(format!("Could not open the file: {e}")),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Save a message's file where the user chooses (desktop) or to the
    /// browser's downloads; fetches it first when needed.
    fn save(&mut self, m: &MessageView, window: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = m.attachment.clone() else {
            return;
        };
        match self.files.get(&m.id) {
            Some(FileSlot::Ready { data, .. }) => {
                let data = data.clone();
                self.write_file(&a.name, &a.mime, data, window, cx);
            }
            Some(FileSlot::Transfer { .. }) => {
                self.save_when_ready.insert(m.id);
            }
            _ => {
                self.save_when_ready.insert(m.id);
                self.fetch(m);
            }
        }
    }

    fn fetch(&mut self, m: &MessageView) {
        let total = m.attachment.as_ref().map_or(0, |a| a.size);
        self.files
            .insert(m.id, FileSlot::Transfer { done: 0, total });
        self.client.send(Command::FetchFile {
            conv: m.conv,
            id: m.id,
        });
    }

    fn write_file(
        &mut self,
        name: &str,
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused))] mime: &str,
        data: Arc<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let home = std::env::home_dir().unwrap_or_default();
            let dir = [home.join("Downloads"), home]
                .into_iter()
                .find(|d| d.is_dir())
                .unwrap_or_default();
            let rx = cx.prompt_for_new_path(&dir, Some(name));
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(Some(path))) = rx.await else {
                    return;
                };
                let written = cx
                    .background_spawn(async move { std::fs::write(&path, &*data) })
                    .await;
                if let Err(e) = written {
                    let _ = this.update_in(cx, |_, window, cx| {
                        window.push_notification(
                            Notification::error(format!("Could not save the file: {e}")),
                            cx,
                        )
                    });
                }
            })
            .detach();
        }
        #[cfg(target_arch = "wasm32")]
        if let Err(e) = crate::web::download(name, &data, mime) {
            window.push_notification(
                Notification::error(format!("Could not save the file: {e}")),
                cx,
            );
        }
    }

    // ------------------------------------------------------------- events

    fn on_event(&mut self, e: Event, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            Event::Ready(s) => {
                self.display_name = s.display_name;
                self.contacts = s.contacts.into_iter().map(|c| (c.id, c)).collect();
                self.groups = s.groups.into_iter().map(|g| (g.id, g)).collect();
                self.blocked = s.blocked.into_iter().collect();
                self.history = s.history.into_iter().collect();
                for h in self.history.values_mut() {
                    h.sort_by_key(|m| m.ts);
                }
                // reopen the most recently active conversation
                let latest = self
                    .history
                    .iter()
                    .filter_map(|(c, h)| h.last().map(|m| (m.ts, *c, m.channel.clone())))
                    .max_by_key(|(ts, _, _)| *ts);
                if let Some((_, conv, channel)) = latest {
                    self.select(Some(conv), channel, window, cx);
                }
                self.voice = s.voice;
                self.push_to_talk = s.push_to_talk;
                self.faces.set_me(s.picture);
                self.contacts.values().for_each(|c| self.faces.contact(c));
                self.groups.values().for_each(|g| self.faces.group(g));
                self.devices = s.devices;
                self.alerts = s.alerts;
                self.volumes = s.volumes.into_iter().collect();
                self.relay = s.relay;
                self.passphrase = s.passphrase;
                self.own_devices = s.own_devices;
                self.removed = s.removed;
                self.updates = s.updates;
                #[cfg(not(target_arch = "wasm32"))]
                self.look_for_updates(window, cx);
                if !self.is_set_up() {
                    self.open_modal(ModalKind::Settings, window, cx);
                }
                tracing::debug!("ui: ready");
            }
            Event::Connection(c) => self.conn = c,
            Event::Profile {
                display_name,
                picture,
            } => {
                self.display_name = display_name;
                self.faces.set_me(picture);
            }
            Event::Relay(r) => self.relay = Some(r),
            Event::Passphrase(on) => {
                self.passphrase = on;
                tracing::debug!("ui: passphrase {}", if on { "set" } else { "removed" });
                window.push_notification(
                    Notification::success(if on {
                        "Passphrase set: Hearth asks for it at each start."
                    } else {
                        "Passphrase removed."
                    }),
                    cx,
                );
            }
            Event::Backup(data) => {
                let mime = "application/octet-stream";
                self.write_file("hearth-backup.hearth", mime, Arc::new(data), window, cx);
            }
            Event::OwnDevices(d) => self.own_devices = d,
            Event::Linking(step) => self.linking_changed(step),
            Event::Removed => {
                self.removed = true;
                window.push_notification(
                    Notification::warning("Your main device removed this one: it stays offline."),
                    cx,
                );
            }
            Event::Restored => {
                self.close_modal(window, cx);
                #[cfg(not(target_arch = "wasm32"))]
                cx.emit(Restored);
                #[cfg(target_arch = "wasm32")]
                crate::web::reload();
            }
            Event::Contact(c) => {
                let current = self.current == Some(ConvId::Direct(c.id));
                let changed = self
                    .contacts
                    .get(&c.id)
                    .is_none_or(|old| old.name != c.name || old.accepted != c.accepted);
                self.faces.contact(&c);
                self.contacts.insert(c.id, c);
                if current && changed {
                    // refresh the composer: shown once they are accepted,
                    // with their name in its placeholder
                    let (conv, channel) = (self.current, self.channel.clone());
                    self.select(conv, channel, window, cx);
                }
            }
            Event::ContactRemoved(id) => {
                self.contacts.remove(&id);
                self.history.remove(&ConvId::Direct(id));
                if self.current == Some(ConvId::Direct(id)) {
                    self.select(None, None, window, cx);
                }
            }
            Event::Group(g) => {
                if self.current == Some(ConvId::Group(g.id))
                    && let Some(ch) = &self.channel
                    && !g.channels.contains(ch)
                {
                    let first = g.channels.first().cloned();
                    self.select(self.current, first, window, cx);
                }
                let id = g.id;
                let taken = g.accepted && self.is_request(ConvId::Group(id));
                self.faces.group(&g);
                self.groups.insert(id, g);
                if taken && self.current == Some(ConvId::Group(id)) {
                    let channel = self.channel.clone();
                    self.select(self.current, channel, window, cx);
                }
            }
            Event::Blocked(ids) => self.blocked = ids.into_iter().collect(),
            Event::GroupRemoved(g) => {
                self.groups.remove(&g);
                self.history.remove(&ConvId::Group(g));
                if self.current == Some(ConvId::Group(g)) {
                    self.select(None, None, window, cx);
                }
            }
            Event::Message(m) => {
                let is_current = self.current == Some(m.conv)
                    && (m.channel.is_none() || m.channel == self.channel);
                if !m.outgoing && m.attachment.as_ref().is_some_and(|a| a.is_voice()) {
                    tracing::debug!("ui: voice message received");
                }
                if is_current {
                    let n = self.visible.len();
                    self.visible.push(m.clone());
                    self.list.splice(n..n, 1);
                    if !m.outgoing {
                        self.mark_read(window, cx);
                    } else {
                        self.list.scroll_to_end();
                    }
                }
                self.history.entry(m.conv).or_default().push(m);
            }
            Event::MessageStatus { conv, id, status } => {
                self.update_message(conv, id, |m| m.status = status)
            }
            Event::MessageChanged(m) => self.update_message(m.conv, m.id, |old| *old = m.clone()),
            Event::MessageDeleted { conv, id } => self.remove_message(conv, id, window, cx),
            Event::Found { text, messages } => self.on_found(&text, messages, cx),
            Event::History { conv, messages } => self.on_history(conv, messages, cx),
            Event::HistoryCleared(conv) => self.on_history_cleared(conv, window, cx),
            Event::IncomingCall { call, from } => {
                if !self.incoming.iter().any(|(c, _)| *c == call) {
                    self.incoming.push((call, from));
                    self.notify_call(call, &from, window, cx);
                }
            }
            Event::IncomingCallCancelled { call } => self.call_answered(call, cx),
            Event::Alert(a) => {
                if !window.is_window_active() {
                    let about = About::Conv(a.conv, a.channel);
                    self.notify(about, a.title, a.body, Vec::new(), cx);
                }
            }
            Event::AlertSettings(a) => self.alerts = a,
            Event::CallQuality(q) => self.quality = Some(q),
            Event::Call(c) => {
                if c.is_none() {
                    self.levels.clear();
                    self.quality = None;
                    self.talk(Held::Here, false);
                }
                if let Some(err) = c.as_ref().and_then(|cv| cv.audio_error.as_ref())
                    && self
                        .call
                        .as_ref()
                        .is_none_or(|old| old.audio_error.as_ref() != Some(err))
                {
                    window.push_notification(
                        Notification::error(format!("Audio unavailable: {err}")),
                        cx,
                    );
                }
                self.set_call(c, window);
                self.listen_to_talk_key(cx);
            }
            Event::Levels(l) => self.levels.extend(l),
            Event::VoiceSettings(v) => self.voice = v,
            Event::PushToTalk(t) => {
                self.push_to_talk = t;
                self.listen_to_talk_key(cx);
            }
            Event::DeviceChoice(d) => self.devices = d,
            Event::AudioDevices { inputs, outputs } => {
                let lists = Some((inputs.clone(), outputs.clone()));
                if let Some(Modal::Settings { mic, speakers, .. }) = &self.modal
                    && lists != self.device_lists
                {
                    tracing::debug!(
                        "ui: device lists ({} inputs, {} outputs)",
                        inputs.len(),
                        outputs.len()
                    );
                    self.device_lists = lists;
                    for (state, list) in [(mic.clone(), inputs), (speakers.clone(), outputs)] {
                        state.update(cx, |s, cx| {
                            // keep what the user picked while the list was loading
                            let picked = s.selected_value().cloned().flatten();
                            s.set_items(device_items(&list, picked.as_ref()), window, cx);
                            s.set_selected_value(&picked, window, cx);
                        });
                    }
                }
            }
            Event::Cameras(list) => {
                if let Some(Modal::Settings { camera, .. }) = &self.modal
                    && self.cameras.as_ref() != Some(&list)
                {
                    camera.clone().update(cx, |s, cx| {
                        let picked = s.selected_value().cloned().flatten();
                        s.set_items(device_items(&list, picked.as_ref()), window, cx);
                        s.set_selected_value(&picked, window, cx);
                    });
                    self.cameras = Some(list);
                }
            }
            Event::Screens(list) => self.screens = Some(list),
            Event::Transfer {
                id, done, total, ..
            } => {
                if !matches!(self.files.get(&id), Some(FileSlot::Ready { .. })) {
                    self.files.insert(id, FileSlot::Transfer { done, total });
                    self.remeasure(id);
                }
            }
            Event::File { conv, id, data } => {
                let att = self
                    .history
                    .get(&conv)
                    .and_then(|h| h.iter().rev().find(|m| m.id == id))
                    .and_then(|m| m.attachment.clone());
                let image = att
                    .as_ref()
                    .filter(|a| a.is_image())
                    .and_then(|a| image_format(&a.mime))
                    .map(|f| Arc::new(gpui::Image::from_bytes(f, data.clone())));
                let data = Arc::new(data);
                if self.save_when_ready.remove(&id)
                    && let Some(a) = &att
                {
                    self.write_file(&a.name, &a.mime, data.clone(), window, cx);
                }
                if image.is_some() {
                    tracing::debug!("ui: picture shown");
                }
                self.files.insert(id, FileSlot::Ready { data, image });
                self.remeasure(id);
            }
            Event::FileFailed { id, reason, .. } => {
                if self.save_when_ready.remove(&id) {
                    window.push_notification(Notification::error(reason.clone()), cx);
                }
                self.files.insert(id, FileSlot::Failed(reason));
                self.remeasure(id);
            }
            Event::Recording(r) => {
                if self.recording.is_none() && r.is_some() {
                    tracing::debug!("ui: recording");
                }
                self.recording = r;
            }
            Event::Playing(p) => {
                // (the end-to-end test waits for this)
                if let Some(v) = p.filter(|v| v.total_ms > 0)
                    && !self.playing.is_some_and(|o| o.id == v.id && o.total_ms > 0)
                {
                    tracing::debug!("ui: voice message playing, {} ms", v.total_ms);
                }
                self.playing = p;
            }
            Event::Notice(s) => window.push_notification(Notification::info(s), cx),
            Event::Error(s) => window.push_notification(Notification::error(s), cx),
        }
    }

    // ------------------------------------------------------- notifications

    fn notify(
        &mut self,
        about: About,
        title: String,
        body: String,
        actions: Vec<SystemNotificationAction>,
        cx: &App,
    ) {
        // one for each conversation, about its last message
        let same = |a: &About| match (a, &about) {
            (About::Conv(a, _), About::Conv(b, _)) => a == b,
            _ => *a == about,
        };
        let tag = match self.notified.iter().position(same) {
            Some(i) => {
                self.notified[i] = about;
                i
            }
            None => {
                self.notified.push(about);
                self.notified.len() - 1
            }
        };
        tracing::debug!("ui: notification");
        let n = SystemNotification {
            tag: tag.to_string().into(),
            title: title.into(),
            body: body.into(),
            actions,
        };
        crate::notify::show(n, cx);
    }

    fn notify_call(&mut self, call: CallId, from: &IdentityKey, window: &Window, cx: &App) {
        if window.is_window_active() || self.alerts.do_not_disturb {
            return;
        }
        window.request_attention();
        let actions = [("answer", "Answer"), ("decline", "Decline")]
            .map(|(id, label)| SystemNotificationAction {
                id: id.into(),
                label: label.into(),
            })
            .to_vec();
        let (about, name) = (About::Call(call), self.name_of(from));
        self.notify(about, name, "Incoming call".into(), actions, cx);
    }

    fn dismiss(&self, about: impl Fn(&About) -> bool, cx: &App) {
        if let Some(i) = self.notified.iter().position(about) {
            crate::notify::dismiss(&i.to_string(), cx);
        }
    }

    fn on_notification(
        &mut self,
        r: SystemNotificationResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let about = r.tag.parse().ok().and_then(|i: usize| self.notified.get(i));
        let Some(about) = about.cloned() else { return };
        match about {
            About::Call(call) if r.action_id.as_deref() == Some("decline") => {
                self.answer(call, false, cx);
                return;
            }
            About::Call(call) if r.action_id.as_deref() == Some("answer") => {
                self.answer(call, true, cx)
            }
            About::Call(_) => {}
            About::Conv(conv, channel) => {
                let known = match (&conv, &channel) {
                    (ConvId::Direct(p), _) => self.contacts.contains_key(p),
                    (ConvId::Group(g), None) => self.groups.contains_key(g),
                    (ConvId::Group(g), Some(c)) => {
                        self.groups.get(g).is_some_and(|g| g.channels.contains(c))
                    }
                };
                if known {
                    self.select(Some(conv), channel, window, cx);
                }
            }
        }
        window.activate_window();
    }

    /// Answer or decline a call that rings; one that no longer does is left.
    fn answer(&mut self, call: CallId, yes: bool, cx: &mut Context<Self>) {
        if self.incoming.iter().any(|(c, _)| *c == call) {
            self.client.send(if yes {
                Command::AcceptCall(call)
            } else {
                Command::DeclineCall(call)
            });
            self.call_answered(call, cx);
            cx.notify();
        }
    }

    fn call_answered(&mut self, call: CallId, cx: &App) {
        self.incoming.retain(|(c, _)| *c != call);
        self.dismiss(|a| *a == About::Call(call), cx);
    }

    /// The open conversation is read, if someone looks at it.
    fn mark_read(&self, window: &Window, cx: &App) {
        if let Some(conv) = self.current.filter(|_| window.is_window_active()) {
            self.client.send(Command::MarkRead(conv));
            self.dismiss(|a| matches!(a, About::Conv(c, _) if *c == conv), cx);
        }
    }

    /// Unread messages in the window's title, muted conversations aside.
    fn show_badge(&mut self, window: &mut Window) {
        let contacts = self.contacts.values().map(|c| (c.muted, c.unread));
        let groups = self.groups.values().map(|g| (g.muted, g.unread));
        let n = contacts
            .chain(groups)
            .filter_map(|(muted, n)| (!muted).then_some(n))
            .sum();
        if std::mem::replace(&mut self.badge, n) != n {
            window.set_window_title(&match n {
                0 => "Hearth".into(),
                n => format!("({n}) Hearth"),
            });
        }
    }

    fn is_muted(&self, conv: &ConvId) -> bool {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p).is_some_and(|c| c.muted),
            ConvId::Group(g) => self.groups.get(g).is_some_and(|g| g.muted),
        }
    }

    fn mute_button(&self, conv: ConvId, cx: &mut Context<Self>) -> Button {
        let muted = self.is_muted(&conv);
        let (icon, tip) = match muted {
            false => (I::Bell, "Mute this conversation"),
            true => (I::BellOff, "Unmute this conversation"),
        };
        Button::new("mute-conv")
            .icon(icon)
            .ghost()
            .tooltip(tip)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                let muted = !muted;
                this.client.send(Command::MuteConv { conv, muted })
            }))
    }

    fn is_pinned(&self, conv: &ConvId) -> bool {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p).is_some_and(|c| c.pinned),
            ConvId::Group(g) => self.groups.get(g).is_some_and(|g| g.pinned),
        }
    }

    fn pin_button(&self, conv: ConvId, cx: &mut Context<Self>) -> Button {
        let pinned = self.is_pinned(&conv);
        let (icon, tip) = match pinned {
            false => (I::Pin, "Keep this conversation first"),
            true => (I::PinOff, "Unpin this conversation"),
        };
        Button::new("pin-conv")
            .icon(icon)
            .ghost()
            .tooltip(tip)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                let pinned = !pinned;
                this.client.send(Command::PinConv { conv, pinned })
            }))
    }

    fn lifetime_of(&self, conv: &ConvId) -> Option<u32> {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p)?.lifetime,
            ConvId::Group(g) => self.groups.get(g)?.lifetime,
        }
    }

    /// What the header says of a conversation under its name.
    fn secrecy(&self, conv: &ConvId, start: String) -> String {
        match self.lifetime_of(conv) {
            Some(s) => format!("{start} · messages disappear after {}", fmt_lifetime(s)),
            None => start,
        }
    }

    /// How long the messages of a conversation live, to choose if we may.
    fn lifetime_field(&self, conv: ConvId, ours: bool, p: Pal, cx: &mut Context<Self>) -> Div {
        let now = self.lifetime_of(&conv);
        let choices = h_flex().gap_1().children(LIFETIMES.map(|(secs, label)| {
            Button::new(label)
                .label(label)
                .small()
                .map(|b| {
                    if secs == now {
                        b.primary()
                    } else {
                        b.outline()
                    }
                })
                .disabled(!ours && secs != now)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                    this.client.send(Command::SetLifetime { conv, secs })
                }))
        }));
        field("New messages disappear after", choices, p)
    }

    fn clear_button(&self, conv: ConvId, cx: &mut Context<Self>) -> Button {
        Button::new("clear-history")
            .icon(I::Eraser)
            .outline()
            .tooltip("Clear the conversation")
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_modal(ModalKind::ClearHistory(conv), window, cx)
            }))
    }

    // ---------------------------------------------------------- navigation

    fn name_of(&self, id: &IdentityKey) -> String {
        if *id == self.me {
            return if self.display_name.is_empty() {
                "Me".into()
            } else {
                self.display_name.clone()
            };
        }
        self.contacts
            .get(id)
            .map(|c| &c.name)
            .or_else(|| self.blocked.get(id))
            .cloned()
            .or_else(|| self.name_in_groups(id))
            .unwrap_or_else(|| short(id))
    }

    /// What someone we do not know calls themselves in a group, with a doubt:
    /// they could take the name of anyone.
    fn name_in_groups(&self, id: &IdentityKey) -> Option<String> {
        let mut people = self.groups.values().flat_map(|g| &g.people);
        let (_, who) = people.find(|(p, who)| p == id && !who.name.is_empty())?;
        Some(format!("{} (?)", who.name))
    }

    /// Whether a stranger waits there for an answer.
    fn is_request(&self, conv: ConvId) -> bool {
        match conv {
            ConvId::Direct(p) => self.contacts.get(&p).is_some_and(|c| !c.accepted),
            ConvId::Group(g) => self.groups.get(&g).is_some_and(|g| !g.accepted),
        }
    }

    fn conv_title(&self, conv: &ConvId) -> String {
        match conv {
            ConvId::Direct(p) => self.name_of(p),
            ConvId::Group(g) => self
                .groups
                .get(g)
                .map(|g| g.name.clone())
                .unwrap_or_default(),
        }
    }

    fn level_of(&self, id: &IdentityKey) -> f32 {
        if *id == self.me {
            self.levels.get(&None)
        } else {
            self.levels.get(&Some(*id))
        }
        .copied()
        .unwrap_or(0.0)
    }

    fn open_messages(&self) -> Vec<MessageView> {
        let all = self.current.and_then(|c| self.history.get(&c));
        let here = |m: &&MessageView| m.channel.is_none() || m.channel == self.channel;
        all.into_iter().flatten().filter(here).cloned().collect()
    }

    fn rebuild_visible(&mut self) {
        self.visible = self.open_messages();
        self.list.reset(self.visible.len());
        self.list.scroll_to_end();
    }

    fn select(
        &mut self,
        conv: Option<ConvId>,
        channel: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_draft((conv, &channel), window, cx);
        self.current = conv;
        self.channel = channel;
        self.marked = None;
        if let Some(ConvId::Group(g)) = conv {
            self.collapsed.remove(&g);
        }
        self.rebuild_visible();
        if self.visible.is_empty() {
            self.load_older();
        }
        let placeholder = match (&conv, &self.channel) {
            (Some(ConvId::Direct(p)), _) => format!("Message {}", self.name_of(p)),
            (Some(ConvId::Group(_)), Some(ch)) => format!("Message #{ch}"),
            _ => "Select a conversation".into(),
        };
        let writable = conv.is_some_and(|c| !self.is_request(c));
        self.composer.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
            if writable {
                s.focus(window, cx);
            }
        });
        if !writable {
            window.focus(&self.focus, cx);
        }
        if conv.is_some() {
            tracing::debug!("ui: conversation open");
            self.mark_read(window, cx);
        }
        cx.notify();
    }

    /// Our relay, for a link. The browser leaves its pins out: they are the
    /// short-lived certificate hashes of the page, not the relay's own.
    fn shared_relay(&self) -> Option<Relay> {
        let mut relay = self.relay.clone()?;
        if cfg!(target_arch = "wasm32") {
            relay.pins.clear();
        }
        Some(relay)
    }

    /// The link a friend pastes to add us and, if they have no relay yet, to
    /// join ours.
    fn invite_link(&self) -> String {
        Invite {
            id: self.me,
            name: self.display_name.clone(),
            relay: self.shared_relay(),
        }
        .link()
    }

    /// The link to a group of ours, if it has one.
    fn group_link(&self, group: &GroupView) -> Option<String> {
        let invite = GroupInvite {
            group: group.id,
            link: group.link?,
            name: group.name.clone(),
            admins: group.admins.clone(),
            relay: self.shared_relay(),
        };
        Some(invite.link())
    }

    fn copy_invite(&self, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.invite_link()));
        window.push_notification(
            Notification::success("Invite link copied: send it to a friend."),
            cx,
        );
    }

    // ------------------------------------------------------------- dialogs

    fn text_input(
        placeholder: &str,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let placeholder = placeholder.to_string();
        cx.new(|cx| {
            let s = InputState::new(window, cx).placeholder(placeholder);
            match value {
                Some(v) => s.default_value(v),
                None => s,
            }
        })
    }

    fn open_modal(&mut self, kind: ModalKind, window: &mut Window, cx: &mut Context<Self>) {
        window.close_all_dialogs(cx);
        self.choosing_key = None;
        self.talk(Held::Here, false); // the dialog takes the keys
        let (modal, focus) = match kind {
            ModalKind::AddContact(invite) => {
                let (link, name) = match invite {
                    Some(Link::Contact(i)) => (Some(i.link()), Some(i.name)),
                    Some(Link::Group(i)) => (Some(i.link()), None),
                    None => (None, None),
                };
                let id = Self::text_input("hearth://add/… or 7Hq3…", link, window, cx);
                let name = Self::text_input("Display name", name, window, cx);
                (
                    Modal::AddContact {
                        id: id.clone(),
                        name,
                        error: None,
                    },
                    Some(id),
                )
            }
            ModalKind::CreateGroup => {
                let name = Self::text_input("Group name", None, window, cx);
                (
                    Modal::CreateGroup {
                        name: name.clone(),
                        selected: BTreeSet::new(),
                    },
                    Some(name),
                )
            }
            ModalKind::AddMembers(group) => (
                Modal::AddMembers {
                    group,
                    selected: BTreeSet::new(),
                },
                None,
            ),
            ModalKind::AddChannel(group) => {
                let name = Self::text_input("new-channel", None, window, cx);
                (
                    Modal::AddChannel {
                        group,
                        name: name.clone(),
                    },
                    Some(name),
                )
            }
            ModalKind::RenameGroup(group) => {
                let name = self.groups.get(&group).map(|g| g.name.clone());
                let name = Self::text_input("Group name", name, window, cx);
                let modal = Modal::RenameGroup {
                    group,
                    name: name.clone(),
                };
                (modal, Some(name))
            }
            ModalKind::RemoveChannel(g, name) => (Modal::RemoveChannel(g, name), None),
            ModalKind::Settings => {
                let name =
                    Self::text_input("Your name", Some(self.display_name.clone()), window, cx);
                let relay = Self::text_input(
                    "relay.example.org:7443, or an invite link",
                    self.relay.as_ref().map(|r| r.addr.clone()),
                    window,
                    cx,
                );
                // the saved choice until the device list arrives
                let select = |chosen: &Option<AudioDevice>, window: &mut Window, cx: &mut App| {
                    let chosen = chosen.clone();
                    cx.new(|cx| {
                        let mut s =
                            SelectState::new(device_items(&[], chosen.as_ref()), None, window, cx);
                        s.set_selected_value(&chosen, window, cx);
                        s
                    })
                };
                let mic = select(&self.devices.input, window, cx);
                let speakers = select(&self.devices.output, window, cx);
                let camera = select(&self.devices.camera, window, cx);
                self.device_lists = None;
                self.cameras = None;
                self.client.send(Command::ListAudioDevices);
                self.client.send(Command::ListCameras);
                self.settings_opened = self.settings_opened.wrapping_add(1);
                // The desktop has no plug notification common to all
                // backends: list again every 2 s while the dialog is open.
                // The browser reports changes itself (`devicechange`), and
                // listing there may ask for the microphone permission.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let opened = self.settings_opened;
                    cx.spawn_in(window, async move |this, cx| {
                        loop {
                            cx.background_executor()
                                .timer(std::time::Duration::from_secs(2))
                                .await;
                            let open = this.update(cx, |this, _| {
                                let open = this.settings_opened == opened
                                    && matches!(this.modal, Some(Modal::Settings { .. }));
                                if open {
                                    this.client.send(Command::ListAudioDevices);
                                    this.client.send(Command::ListCameras);
                                }
                                open
                            });
                            if !matches!(open, Ok(true)) {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                (
                    Modal::Settings {
                        name: name.clone(),
                        relay,
                        voice: self.voice,
                        talk: self.push_to_talk.clone(),
                        preview: self.alerts.preview,
                        updates: self.updates,
                        mic,
                        speakers,
                        camera,
                    },
                    Some(name),
                )
            }
            ModalKind::Restore(backup) => {
                let passphrase = cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        .placeholder("Passphrase")
                });
                let focus = Some(passphrase.clone());
                (Modal::Restore { backup, passphrase }, focus)
            }
            ModalKind::Passphrase | ModalKind::Backup => {
                let backup = matches!(kind, ModalKind::Backup);
                let new = ["New passphrase", "Repeat it"].map(|placeholder| {
                    cx.new(|cx| {
                        InputState::new(window, cx)
                            .masked(true)
                            .placeholder(placeholder)
                    })
                });
                let first = new[0].clone();
                let modal = Modal::Passphrase {
                    backup,
                    new,
                    error: None,
                };
                (modal, Some(first))
            }
            ModalKind::ContactInfo(id) => (Modal::ContactInfo(id), None),
            ModalKind::ShareScreen => {
                self.screens = None;
                self.client.send(Command::ListScreens);
                (Modal::ShareScreen, None)
            }
            ModalKind::Devices => (Modal::Devices, None),
            ModalKind::RemoveDevice(key, name) => (Modal::RemoveDevice(key, name), None),
            ModalKind::Join => {
                let code = Self::text_input("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-X", None, window, cx);
                let name = Some(devices::default_name().to_string());
                let name = Self::text_input("Laptop", name, window, cx);
                (Modal::Join([code.clone(), name]), Some(code))
            }
            ModalKind::Blocked => (Modal::Blocked, None),
            ModalKind::GroupInfo(g) => (Modal::GroupInfo(g), None),
            ModalKind::DeleteMessage(conv, id) => (Modal::DeleteMessage(conv, id), None),
            ModalKind::ClearHistory(conv) => (Modal::ClearHistory(conv), None),
            ModalKind::Paste(pasted) => (Modal::Paste(pasted), None),
        };
        // the browser end-to-end test waits for these `ui:` lines
        tracing::debug!("ui: dialog open");
        self.modal = Some(modal);
        let view = cx.entity().downgrade();
        let first_focus = Cell::new(focus);
        let ok_view = view.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            if let Some(input) = first_focus.take() {
                input.update(cx, |s, cx| s.focus(window, cx));
            }
            let (ok_view, cancel_view) = (ok_view.clone(), ok_view.clone());
            let dialog = dialog.on_ok(move |_, window, cx| {
                ok_view
                    .update(cx, |this, cx| this.submit_modal(window, cx))
                    .unwrap_or(true)
            });
            // Escape, which keeps `modal` as it is
            let dialog = dialog.on_cancel(move |_, _, cx| {
                let _ = cancel_view.update(cx, |this, _| {
                    if matches!(this.modal, Some(Modal::Devices | Modal::Join(_))) {
                        this.stop_linking();
                    }
                });
                true
            });
            match view.upgrade() {
                Some(v) => v.update(cx, |this, cx| this.build_dialog(dialog, window, cx)),
                None => dialog,
            }
        });
        cx.notify();
    }

    fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.modal, Some(Modal::Devices | Modal::Join(_))) {
            self.stop_linking();
        }
        self.modal = None;
        self.choosing_key = None;
        window.close_dialog(cx);
        cx.notify();
    }

    /// Validate and apply the open dialog. Returns whether it should close.
    fn submit_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(modal) = self.modal.as_mut() else {
            return true;
        };
        let close = match modal {
            Modal::AddContact { id, name, error } => match Link::parse(&id.read(cx).value()) {
                Some(Link::Group(invite)) => {
                    let conv = ConvId::Group(invite.group);
                    let known = self.groups.get(&invite.group);
                    let channel = known.and_then(|g| g.channels.first().cloned());
                    self.client.send(Command::JoinGroup(invite));
                    self.modal = None;
                    if channel.is_some() {
                        self.select(Some(conv), channel, window, cx);
                    }
                    true
                }
                Some(Link::Contact(inv)) if inv.id == self.me => {
                    *error = Some("That is your own ID.".into());
                    false
                }
                Some(Link::Contact(mut inv)) => {
                    let n = name.read(cx).value().trim().to_string();
                    if !n.is_empty() {
                        inv.name = n;
                    }
                    let conv = ConvId::Direct(inv.id);
                    self.client.send(Command::AcceptInvite(inv));
                    self.modal = None;
                    self.select(Some(conv), None, window, cx);
                    true
                }
                None => {
                    *error = Some("This is neither an invite link nor an ID.".into());
                    false
                }
            },
            Modal::CreateGroup { name, selected } => {
                let n = name.read(cx).value().trim().to_string();
                if n.is_empty() {
                    false
                } else {
                    self.client.send(Command::CreateGroup {
                        name: n,
                        members: selected.iter().copied().collect(),
                    });
                    true
                }
            }
            Modal::AddMembers { group, selected } => {
                if !selected.is_empty() {
                    self.client.send(Command::AddGroupMembers {
                        group: *group,
                        members: selected.iter().copied().collect(),
                    });
                }
                true
            }
            Modal::AddChannel { group, name } => {
                let n = name.read(cx).value().trim().to_string();
                if n.is_empty() {
                    false
                } else {
                    self.client.send(Command::AddChannel {
                        group: *group,
                        name: n,
                    });
                    true
                }
            }
            Modal::RenameGroup { group, name } => {
                let (group, name) = (*group, name.read(cx).value().trim().to_string());
                let named = !name.is_empty();
                if named {
                    self.client.send(Command::RenameGroup { group, name });
                }
                named
            }
            Modal::RemoveChannel(group, name) => {
                let (group, name) = (*group, name.clone());
                self.client.send(Command::RemoveChannel { group, name });
                true
            }
            Modal::Restore { backup, passphrase } => {
                let passphrase = Passphrase(passphrase.read(cx).value().to_string());
                let backup = backup.clone();
                self.client.send(Command::Restore { backup, passphrase });
                false // until it opened
            }
            Modal::Passphrase { backup, new, error } => {
                let [new, again] = new.clone().map(|p| p.read(cx).value().to_string());
                if new.is_empty() {
                    *error = Some("Type the new passphrase twice.".into());
                    false
                } else if new != again {
                    *error = Some("The two passphrases differ.".into());
                    false
                } else {
                    let new = Passphrase(new);
                    self.client.send(match backup {
                        true => Command::Backup(new),
                        false => Command::SetPassphrase(Some(new)),
                    });
                    true
                }
            }
            Modal::Settings {
                name,
                relay,
                voice,
                talk,
                preview,
                updates,
                mic,
                speakers,
                camera,
            } => {
                let n = name.read(cx).value().trim().to_string();
                let r = relay.read(cx).value().trim().to_string();
                if n.is_empty() || (r.is_empty() && self.relay.is_none()) {
                    false
                } else {
                    if n != self.display_name {
                        self.client.send(Command::SetDisplayName(n));
                    }
                    let addr = self.relay.as_ref().map(|r| r.addr.as_str());
                    let link = Link::parse(&r);
                    let theirs = match &link {
                        Some(Link::Contact(i)) => i.relay.clone(),
                        Some(Link::Group(i)) => i.relay.clone(),
                        None => None,
                    };
                    match (link, theirs) {
                        // a friend's invite: their relay, and them or their group
                        (Some(link), Some(theirs)) => {
                            if addr != Some(&theirs.addr) {
                                self.client.send(Command::SetRelay(theirs.to_string()));
                            }
                            self.client.send(link.open());
                        }
                        _ if !r.is_empty() && addr != Some(&r) => {
                            self.client.send(Command::SetRelay(r))
                        }
                        _ => {}
                    }
                    if *voice != self.voice {
                        self.client.send(Command::SetVoiceSettings(*voice));
                    }
                    if *talk != self.push_to_talk {
                        self.client.send(Command::SetPushToTalk(talk.clone()));
                    }
                    if *preview != self.alerts.preview {
                        self.client.send(Command::SetAlerts(AlertSettings {
                            preview: *preview,
                            ..self.alerts
                        }));
                    }
                    if *updates != self.updates {
                        self.updates = *updates;
                        self.client.send(Command::SetUpdates(*updates));
                    }
                    let picked = |s: &Entity<DeviceSelect>, current: &Option<AudioDevice>| {
                        s.read(cx)
                            .selected_value()
                            .cloned()
                            .unwrap_or_else(|| current.clone())
                    };
                    let devices = DeviceChoice {
                        input: picked(mic, &self.devices.input),
                        output: picked(speakers, &self.devices.output),
                        camera: picked(camera, &self.devices.camera),
                    };
                    if devices != self.devices {
                        self.client.send(Command::SetAudioDevices(devices));
                    }
                    true
                }
            }
            Modal::Join([code, name]) => {
                let [code, name] = [code, name].map(|i| i.read(cx).value().to_string());
                self.client.send(Command::JoinIdentity { code, name });
                false // until the profile is there
            }
            Modal::Devices => {
                self.stop_linking();
                true
            }
            Modal::RemoveDevice(key, _) => {
                self.client.send(Command::RemoveDevice(*key));
                true
            }
            Modal::ContactInfo(_) | Modal::GroupInfo(_) | Modal::Blocked | Modal::ShareScreen => {
                true
            }
            Modal::DeleteMessage(conv, id) => {
                let (conv, id) = (*conv, *id);
                self.client.send(Command::DeleteMessage { conv, id });
                true
            }
            Modal::ClearHistory(conv) => {
                self.client.send(Command::ClearHistory(*conv));
                true
            }
            Modal::Paste(pasted) => {
                match pasted.clone() {
                    Pasted::Image(i) => {
                        let kind = i.format.mime_type().trim_start_matches("image/");
                        let name = format!("image.{}", kind.trim_end_matches("+xml"));
                        self.send_files(vec![(name, i.bytes.clone())], window, cx);
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    Pasted::Files(paths) => self.send_paths(paths, window, cx),
                    #[cfg(target_arch = "wasm32")]
                    Pasted::Files(_) => {}
                }
                true
            }
        };
        if close {
            tracing::debug!("ui: dialog done");
            self.modal = None;
            self.choosing_key = None;
            // The dialog gives the focus back only once it has faded out:
            // until then, nothing would take the shortcuts.
            if !self.focus.contains_focused(window, cx) {
                window.focus(&self.focus, cx);
            }
        }
        cx.notify();
        close
    }

    fn footer(
        &self,
        primary: Option<(&'static str, bool)>,
        cx: &mut Context<Self>,
    ) -> DialogFooter {
        self.footer_after(None, primary, cx)
    }

    /// [`Self::footer`], after a button of the dialog's own.
    fn footer_after(
        &self,
        first: Option<Button>,
        primary: Option<(&'static str, bool)>,
        cx: &mut Context<Self>,
    ) -> DialogFooter {
        let mut f = DialogFooter::new().children(first).child(
            Button::new("dlg-cancel")
                .label(if primary.is_some() { "Cancel" } else { "Close" })
                .outline()
                // Enter does what was asked for, unless it destroys something
                .tab_index(primary.is_some_and(|(_, danger)| !danger).into())
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.close_modal(window, cx)),
                ),
        );
        if let Some((label, danger)) = primary {
            let b = Button::new("dlg-ok").label(label).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    if this.submit_modal(window, cx) {
                        window.close_dialog(cx);
                    }
                },
            ));
            f = f.child(if danger { b.danger() } else { b.primary() });
        }
        f
    }

    /// One microphone processing option: title, explanation and its switch,
    /// editing the dialog's copy of the settings.
    #[allow(clippy::too_many_arguments)]
    fn setting(
        &self,
        id: &'static str,
        title: &'static str,
        help: &'static str,
        on: bool,
        set: impl Fn(&mut Modal, bool) + 'static,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .gap_4()
            .items_start()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.fg)
                            .child(title),
                    )
                    .child(div().w_full().text_xs().text_color(p.muted_fg).child(help)),
            )
            .child(
                div().flex_none().pt_0p5().child(
                    Switch::new(id)
                        .checked(on)
                        .accessibility_label(title)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(modal) = this.modal.as_mut() {
                                set(modal, *checked);
                            }
                            cx.notify();
                        })),
                ),
            )
    }

    fn build_dialog(
        &mut self,
        dialog: Dialog,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let p = Pal::of(cx);
        let dialog = dialog.w(px(460.));
        let Some(modal) = self.modal.as_ref() else {
            return dialog;
        };
        match modal {
            Modal::AddContact { id, name, error } => {
                let (id, name, error) = (id.clone(), name.clone(), error.clone());
                dialog
                    .title("Add a contact or join a group")
                    .child(
                        v_flex()
                            .gap_4()
                            .child(
                                div().text_sm().text_color(p.muted_fg).child(
                                    "Paste the link or the ID your contact sent you. A link to a \
                                     group asks its administrators to let you in.",
                                ),
                            )
                            .child(field("Invite link or ID", Input::new(&id), p))
                            .child(field("Name (only you see it)", Input::new(&name), p))
                            .children(error.map(|e| div().text_sm().text_color(p.danger).child(e))),
                    )
                    .footer(self.footer(Some(("Add", false)), cx))
            }
            Modal::CreateGroup { name, selected } => {
                let (name, selected) = (name.clone(), selected.clone());
                dialog
                    .title("New group")
                    .child(
                        v_flex()
                            .gap_4()
                            .child(field("Name", Input::new(&name), p))
                            .child(field(
                                "Members",
                                self.contact_picker(&selected, &BTreeSet::new(), p, cx),
                                p,
                            )),
                    )
                    .footer(self.footer(Some(("Create", false)), cx))
            }
            Modal::AddMembers { group, selected } => {
                let selected = selected.clone();
                let existing: BTreeSet<IdentityKey> = self
                    .groups
                    .get(group)
                    .map(|g| g.members.iter().copied().collect())
                    .unwrap_or_default();
                dialog
                    .title("Add members")
                    .child(self.contact_picker(&selected, &existing, p, cx))
                    .footer(self.footer(Some(("Add", false)), cx))
            }
            Modal::AddChannel { name, .. } => {
                let name = name.clone();
                dialog
                    .title("New channel")
                    .child(field("Channel name", Input::new(&name), p))
                    .footer(self.footer(Some(("Create", false)), cx))
            }
            Modal::RenameGroup { name, .. } => dialog
                .title("Rename the group")
                .child(field("Group name", Input::new(name), p))
                .footer(self.footer(Some(("Rename", false)), cx)),
            Modal::RemoveChannel(_, name) => dialog
                .title(format!("Remove #{name}?"))
                .child(
                    div()
                        .text_sm()
                        .text_color(p.muted_fg)
                        .child("Its messages go with it, for every member of the group."),
                )
                .footer(self.footer(Some(("Remove", true)), cx)),
            Modal::Settings {
                name,
                relay,
                voice,
                talk,
                preview,
                updates,
                mic,
                speakers,
                camera,
            } => {
                let (name, relay, voice, talk, preview, updates, mic, speakers, camera) = (
                    name.clone(),
                    relay.clone(),
                    *voice,
                    talk.clone(),
                    *preview,
                    *updates,
                    mic.clone(),
                    speakers.clone(),
                    camera.clone(),
                );
                dialog
                    .title("Settings")
                    .child(
                        v_flex()
                            .gap_5()
                            .child(
                                v_flex()
                                    .gap_4()
                                    .child(section_title("Profile", p))
                                    .child(
                                        h_flex()
                                            .gap_3()
                                            .child(self.face(&self.me, 48.))
                                            .child(self.picture_buttons(None, cx)),
                                    )
                                    .child(field("Display name", Input::new(&name), p))
                                    // the browser uses the relay of the page it was served from
                                    .when(cfg!(not(target_arch = "wasm32")), |d| {
                                        d.child(field(
                                            "Relay",
                                            v_flex().gap_1().child(Input::new(&relay)).child(
                                                div().text_xs().text_color(p.muted_fg).child(
                                                    "The server that carries your encrypted messages and calls. \
                                                     Use the same one as your contacts: ask the friend who invited \
                                                     you, or run your own.",
                                                ),
                                            ),
                                            p,
                                        ))
                                    })
                                    .child(field(
                                        "Your ID",
                                        h_flex().gap_2().child(mono_box(self.me_str.clone(), p).flex_1().min_w_0()).child(
                                            Button::new("copy-me-dlg")
                                                .icon(I::Copy)
                                                .outline()
                                                .tooltip("Copy my invite link")
                                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.copy_invite(window, cx))),
                                        ),
                                        p,
                                    ))
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .text_xs()
                                            .text_color(p.muted_fg)
                                            .child(icon(I::KeyRound, 14., p.muted_fg))
                                            .child(div().flex_1().min_w_0().child(self.role()))
                                            .when(!self.blocked.is_empty(), |d| {
                                                d.child(
                                                    div()
                                                        .id("blocked-open")
                                                        .cursor_pointer()
                                                        .text_color(p.fg)
                                                        .underline()
                                                        .child("Blocked…")
                                                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                            this.open_modal(ModalKind::Blocked, window, cx)
                                                        })),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .id("devices-open")
                                                    .cursor_pointer()
                                                    .text_color(p.fg)
                                                    .underline()
                                                    .child("Devices…")
                                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                        this.open_modal(ModalKind::Devices, window, cx)
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .id("backup-open")
                                                    .cursor_pointer()
                                                    .text_color(p.fg)
                                                    .underline()
                                                    .child(if self.is_new() { "Restore a backup…" } else { "Back up…" })
                                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                        if this.is_new() {
                                                            this.pick_backup(window, cx)
                                                        } else {
                                                            this.open_modal(ModalKind::Backup, window, cx)
                                                        }
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .id("passphrase-open")
                                                    .cursor_pointer()
                                                    .text_color(p.fg)
                                                    .underline()
                                                    .child(if self.passphrase { "Passphrase…" } else { "Set a passphrase…" })
                                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                        this.open_modal(ModalKind::Passphrase, window, cx)
                                                    })),
                                            ),
                                    ),
                            )
                            .child(div().h_px().bg(p.border))
                            .child(
                                v_flex()
                                    .gap_3()
                                    .child(section_title("Voice and video", p))
                                    .child(
                                        h_flex()
                                            .gap_3()
                                            .child(
                                                field("Microphone", Select::new(&mic).small(), p)
                                                    .flex_1()
                                                    .min_w_0(),
                                            )
                                            .child(
                                                field("Speakers", Select::new(&speakers).small(), p)
                                                    .flex_1()
                                                    .min_w_0(),
                                            ),
                                    )
                                    .child(self.setting(
                                        "voice-echo",
                                        "Echo cancellation",
                                        "Removes your speakers' sound from the microphone. Not needed with a headset.",
                                        voice.echo_cancellation,
                                        voice_setting(|v, on| v.echo_cancellation = on),
                                        p,
                                        cx,
                                    ))
                                    .child(self.setting(
                                        "voice-noise",
                                        "Noise suppression",
                                        "Neural denoising: keyboard, fans, street. Turn off to share music.",
                                        voice.noise_suppression,
                                        voice_setting(|v, on| v.noise_suppression = on),
                                        p,
                                        cx,
                                    ))
                                    .child(self.setting(
                                        "voice-gain",
                                        "Automatic gain",
                                        "Keeps your voice at a steady level, near or far from the microphone.",
                                        voice.auto_gain,
                                        voice_setting(|v, on| v.auto_gain = on),
                                        p,
                                        cx,
                                    ))
                                    .child(self.talk_setting(&talk, p, cx))
                                    .child(field("Camera", Select::new(&camera).small(), p))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.muted_fg)
                                            .child("Also applies to the current call."),
                                    ),
                            )
                            .child(div().h_px().bg(p.border))
                            .child(
                                v_flex()
                                    .gap_3()
                                    .child(section_title("Notifications", p))
                                    .child(self.setting(
                                        "alert-preview",
                                        "Show messages",
                                        "Off, notifications only say who wrote.",
                                        preview,
                                        |m, on| {
                                            if let Modal::Settings { preview, .. } = m {
                                                *preview = on;
                                            }
                                        },
                                        p,
                                        cx,
                                    )),
                            )
                            .when(UPDATES, |d| {
                                d.child(div().h_px().bg(p.border)).child(self.setting(
                                    "updates",
                                    "Look for updates",
                                    "Asks GitHub once a day for the latest version, which shows it your IP address.",
                                    updates,
                                    |m, on| {
                                        if let Modal::Settings { updates, .. } = m {
                                            *updates = on;
                                        }
                                    },
                                    p,
                                    cx,
                                ))
                            }),
                    )
                    .footer(self.footer(Some(("Save", false)), cx))
            }
            Modal::Restore { passphrase, .. } => dialog
                .title("Restore a backup")
                .child(
                    v_flex()
                        .gap_4()
                        .child(div().text_sm().text_color(p.muted_fg).child(
                            "Your identity, contacts and messages come here, and the device you \
                             had goes offline: a backup is for one that replaces it.",
                        ))
                        .child(field(
                            "Passphrase of the backup",
                            Input::new(passphrase).mask_toggle(),
                            p,
                        )),
                )
                .footer(self.footer(Some(("Restore", false)), cx)),
            Modal::Passphrase { backup, new, error } => {
                let (backup, [new, again], error) = (*backup, new.clone(), error.clone());
                let remove = (self.passphrase && !backup).then(|| {
                    Button::new("passphrase-remove")
                        .label("Remove passphrase")
                        .danger()
                        .outline()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.client.send(Command::SetPassphrase(None));
                            this.close_modal(window, cx);
                        }))
                });
                let footer = self.footer_after(remove, Some(("Save", false)), cx);
                dialog
                    .title(if backup {
                        "Back up this profile"
                    } else if self.passphrase {
                        "Change passphrase"
                    } else {
                        "Set a passphrase"
                    })
                    .child(
                        v_flex()
                            .gap_4()
                            .child(div().text_sm().text_color(p.muted_fg).child(if backup {
                                "A file with your identity, contacts and messages, to restore if \
                                 you lose this device or to move to another. Choose a long \
                                 passphrase: whoever has the file and guesses it becomes you. \
                                 Nobody can recover a forgotten one."
                            } else {
                                "Without a passphrase, anyone who can read this device's files can \
                                 open your profile. With one, Hearth asks for it at each start. \
                                 Nobody can recover a forgotten passphrase: not even the relay."
                            }))
                            .child(field("New passphrase", Input::new(&new).mask_toggle(), p))
                            .child(field("Repeat it", Input::new(&again).mask_toggle(), p))
                            .children(error.map(|e| div().text_sm().text_color(p.danger).child(e))),
                    )
                    .footer(footer)
            }
            Modal::DeleteMessage(..) => dialog
                .title("Delete this message?")
                .child(div().text_sm().text_color(p.muted_fg).child(
                    "It goes from everyone's conversation. Those who have read it may have kept a copy.",
                ))
                .footer(self.footer(Some(("Delete", true)), cx)),
            Modal::ClearHistory(conv) => dialog
                .title("Clear this conversation?")
                .child(div().text_sm().text_color(p.muted_fg).child(format!(
                    "Every message with {} goes from this device, and only from it.",
                    self.conv_title(conv)
                )))
                .footer(self.footer(Some(("Clear", true)), cx)),
            Modal::Paste(pasted) => {
                let (title, what) = match pasted {
                    Pasted::Image(i) => (
                        "Send this picture?".to_string(),
                        gpui::img(i.clone())
                            .max_w_full()
                            .max_h(px(PREVIEW_H))
                            .object_fit(gpui::ObjectFit::Contain)
                            .into_any_element(),
                    ),
                    Pasted::Files(paths) => {
                        let names = paths.iter().filter_map(|p| p.file_name());
                        let names = names.map(|n| n.to_string_lossy().into_owned());
                        (
                            match paths.len() {
                                1 => "Send this file?".into(),
                                n => format!("Send these {n} files?"),
                            },
                            v_flex()
                                .id("pasted")
                                .max_h(px(PREVIEW_H))
                                .overflow_y_scroll()
                                .text_sm()
                                .children(names)
                                .into_any_element(),
                        )
                    }
                };
                dialog
                    .title(title)
                    .child(what)
                    .footer(self.footer(Some(("Send", false)), cx))
            }
            Modal::ShareScreen => dialog
                .title("Share a screen or a window")
                .child(self.render_screens(p, cx))
                .footer(self.footer(None, cx)),
            Modal::Devices => self.devices_dialog(dialog, p, cx),
            Modal::RemoveDevice(_, name) => dialog
                .title("Remove this device?")
                .child(div().text_sm().child(format!(
                    "“{name}” gets nothing more and stays offline. What it had received stays on \
                     it. To use it again, start it with a new profile and link it again."
                )))
                .footer(self.footer(Some(("Remove", true)), cx)),
            Modal::Join(inputs) => self.join_dialog(dialog, inputs, p, cx),
            Modal::Blocked => {
                let blocked = self.blocked.clone();
                dialog
                    .title("Blocked")
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().text_color(p.muted_fg).child(
                                "You receive nothing from them, in your groups either. \
                                 They are not told.",
                            ))
                            .when(blocked.is_empty(), |d| {
                                d.child(div().text_sm().text_color(p.fg).child("Nobody."))
                            })
                            .child(
                                v_flex()
                                    .id("blocked")
                                    .max_h(px(320.))
                                    .overflow_y_scroll()
                                    .gap_1()
                                    .children(blocked.into_iter().enumerate().map(
                                        |(i, (id, name))| {
                                            h_flex()
                                                .gap_3()
                                                .child(avatar(&name, 28.))
                                                .child(
                                                    v_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .text_sm()
                                                        .child(div().truncate().child(name))
                                                        .child(
                                                            div()
                                                                .truncate()
                                                                .text_xs()
                                                                .text_color(p.muted_fg)
                                                                .child(identity_to_string(&id)),
                                                        ),
                                                )
                                                .child(
                                                    Button::new(("unblock", i))
                                                        .label("Unblock")
                                                        .outline()
                                                        .small()
                                                        .on_click(cx.listener(
                                                            move |this, _: &ClickEvent, _, _| {
                                                                this.client
                                                                    .send(Command::Unblock(id))
                                                            },
                                                        )),
                                                )
                                        },
                                    )),
                            ),
                    )
                    .footer(self.footer(None, cx))
            }
            Modal::ContactInfo(id) => {
                let id = *id;
                let c = self.contacts.get(&id).cloned();
                let safety = safety_number(&self.me, &id);
                let blocks: Vec<String> = safety.split_whitespace().map(str::to_string).collect();
                let name = self.name_of(&id);
                dialog
                    .title(
                        h_flex()
                            .gap_3()
                            .child(self.face(&id, 32.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone())),
                    )
                    .child(
                        v_flex()
                            .gap_4()
                            .children(c.as_ref().and_then(|c| c.announced_name.clone()).map(|n| {
                                div().text_sm().text_color(p.muted_fg).child(format!("Introduces themselves as “{n}”"))
                            }))
                            .child(field("ID", mono_box(identity_to_string(&id), p), p))
                            .when(!self.is_request(ConvId::Direct(id)), |d| {
                                d.child(self.lifetime_field(ConvId::Direct(id), true, p, cx))
                            })
                            .child(field(
                                "Safety number",
                                div()
                                    .p_3()
                                    .rounded(p.radius)
                                    .border_1()
                                    .border_color(p.border)
                                    .bg(p.muted.opacity(0.5))
                                    .font_family("monospace")
                                    .text_color(p.fg)
                                    .grid()
                                    .grid_cols(4)
                                    .gap_x_4()
                                    .gap_y_1()
                                    .children(blocks.into_iter().map(|b| div().text_center().child(b))),
                                p,
                            ))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_start()
                                    .text_xs()
                                    .text_color(p.muted_fg)
                                    .child(icon(I::ShieldCheck, 14., p.muted_fg))
                                    .child(div().flex_1().min_w_0().child(
                                        "Compare this number with your contact, out loud or in person. \
                                         If it matches on both sides, nobody is in the middle.",
                                    )),
                            ),
                    )
                    .footer(
                        self.footer(None, cx)
                        .child(self.clear_button(ConvId::Direct(id), cx))
                        .child(
                            Button::new("block-contact")
                                .label("Block")
                                .icon(I::Ban)
                                .outline()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.client.send(Command::Block(id));
                                    this.close_modal(window, cx);
                                })),
                        )
                        .child(
                            Button::new("remove-contact")
                                .label("Remove contact")
                                .icon(I::Trash)
                                .danger()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.client.send(Command::RemoveContact(id));
                                    this.close_modal(window, cx);
                                })),
                        ),
                    )
            }
            Modal::GroupInfo(g) => {
                let g = *g;
                let Some(group) = self.groups.get(&g).cloned() else {
                    return dialog.title("Group");
                };
                let is_admin = group.admins.contains(&self.me);
                let link = self.group_link(&group);
                let clear = self.clear_button(ConvId::Group(g), cx);
                let mut footer = self.footer(None, cx).child(clear);
                if is_admin {
                    footer = footer
                        .child(
                            Button::new("add-channel")
                                .label("New channel")
                                .icon(I::Hash)
                                .outline()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.open_modal(ModalKind::AddChannel(g), window, cx)
                                })),
                        )
                        .child(
                            Button::new("add-members")
                                .label("Add")
                                .icon(I::UserPlus)
                                .primary()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.open_modal(ModalKind::AddMembers(g), window, cx)
                                })),
                        );
                }
                footer = footer.child(
                    Button::new("leave-group")
                        .label("Leave")
                        .icon(I::LogOut)
                        .danger()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.client.send(Command::LeaveGroup(g));
                            this.close_modal(window, cx);
                        })),
                );
                dialog
                    .title(
                        h_flex()
                            .gap_3()
                            .child(self.group_face(&g, 32., p))
                            .child(div().min_w_0().truncate().child(group.name.clone())),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .when(is_admin, |d| d.child(self.picture_buttons(Some(g), cx)))
                            .when(is_admin || link.is_some(), |d| {
                                d.child(self.link_field(g, link, is_admin, p, cx))
                            })
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(section_title("Channels", p))
                                    .child(div().flex_1())
                                    .when(is_admin, |d| {
                                        d.child(
                                            Button::new("rename-group")
                                                .label("Rename the group")
                                                .icon(I::Pencil)
                                                .ghost()
                                                .small()
                                                .on_click(cx.listener(
                                                    move |this, _: &ClickEvent, window, cx| {
                                                        this.open_modal(
                                                            ModalKind::RenameGroup(g),
                                                            window,
                                                            cx,
                                                        )
                                                    },
                                                )),
                                        )
                                    }),
                            )
                            .child(
                                v_flex()
                                    .id("channels")
                                    .max_h(px(140.))
                                    .overflow_y_scroll()
                                    .children(group.channels.iter().enumerate().map(|(i, c)| {
                                        let name = c.clone();
                                        h_flex()
                                            .gap_2()
                                            .h(px(28.))
                                            .text_sm()
                                            .child(icon(I::Hash, 14., p.muted_fg))
                                            .child(
                                                div().flex_1().min_w_0().truncate().child(c.clone()),
                                            )
                                            .when(is_admin && group.channels.len() > 1, |d| {
                                                d.child(
                                                    Button::new(("remove-channel", i))
                                                        .icon(I::Trash)
                                                        .ghost()
                                                        .small()
                                                        .tooltip("Remove this channel")
                                                        .on_click(cx.listener(
                                                            move |this, _: &ClickEvent, window, cx| {
                                                                this.open_modal(
                                                                    ModalKind::RemoveChannel(
                                                                        g,
                                                                        name.clone(),
                                                                    ),
                                                                    window,
                                                                    cx,
                                                                )
                                                            },
                                                        )),
                                                )
                                            })
                                    })),
                            )
                            .child(self.lifetime_field(ConvId::Group(g), is_admin, p, cx))
                            .child(section_title(
                                &format!("{} members", group.members.len()),
                                p,
                            ))
                            .child(
                                v_flex()
                                    .id("members")
                                    .max_h(px(320.))
                                    .overflow_y_scroll()
                                    .gap_0p5()
                                    .children(group.members.iter().enumerate().map(|(i, m)| {
                                        let m = *m;
                                        let name = self.name_of(&m);
                                        h_flex()
                                            .gap_3()
                                            .py_1()
                                            .child(self.face(&m, 28.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_sm()
                                                    .child(name),
                                            )
                                            .when(group.admins.contains(&m), |d| {
                                                d.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.muted_fg)
                                                        .child("Admin"),
                                                )
                                            })
                                            .when(m != self.me, |d| {
                                                let blocked = self.blocked.contains_key(&m);
                                                d.child(
                                                    Button::new(("block", i))
                                                        .icon(I::Ban)
                                                        .map(|b| {
                                                            if blocked {
                                                                b.danger()
                                                            } else {
                                                                b.ghost()
                                                            }
                                                        })
                                                        .small()
                                                        .tooltip(if blocked {
                                                            "Unblock"
                                                        } else {
                                                            "Block"
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _: &ClickEvent, _, _| {
                                                                this.client.send(if blocked {
                                                                    Command::Unblock(m)
                                                                } else {
                                                                    Command::Block(m)
                                                                })
                                                            },
                                                        )),
                                                )
                                            })
                                            .when(overrules(&group.admins, &self.me, &m), |d| {
                                                let admin = !group.admins.contains(&m);
                                                d.child(
                                                    Button::new(("promote", i))
                                                        .icon(I::Crown)
                                                        .map(|b| if admin { b.ghost() } else { b.primary() })
                                                        .small()
                                                        .tooltip(if admin {
                                                            "Make admin"
                                                        } else {
                                                            "No longer admin"
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _: &ClickEvent, _, _| {
                                                                this.client.send(
                                                                    Command::SetGroupAdmin {
                                                                        group: g,
                                                                        member: m,
                                                                        admin,
                                                                    },
                                                                )
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    Button::new(("kick", i))
                                                        .icon(I::UserMinus)
                                                        .ghost()
                                                        .small()
                                                        .tooltip("Remove from group")
                                                        .on_click(cx.listener(
                                                            move |this, _: &ClickEvent, _, _| {
                                                                this.client.send(
                                                                    Command::RemoveGroupMember {
                                                                        group: g,
                                                                        member: m,
                                                                    },
                                                                )
                                                            },
                                                        )),
                                                )
                                            })
                                    })),
                            ),
                    )
                    .footer(footer)
            }
        }
    }

    /// The invite link of a group: anyone in it may pass it on, its
    /// administrators make it, change it or take it back.
    fn link_field(
        &self,
        g: GroupId,
        link: Option<String>,
        is_admin: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let set = |b: Button, on: bool| {
            b.outline()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                    this.client.send(Command::SetGroupLink { group: g, on })
                }))
        };
        let Some(link) = link else {
            let make = Button::new("link-make")
                .label("Create a link")
                .icon(I::Link);
            return field("Invite link", h_flex().child(set(make.small(), true)), p);
        };
        let copied = link.clone();
        let row = h_flex()
            .gap_2()
            .child(mono_box(link, p).flex_1().min_w_0().truncate())
            .child(
                Button::new("link-copy")
                    .icon(I::Copy)
                    .outline()
                    .tooltip("Copy the link")
                    .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        window.push_notification(Notification::success("Link copied."), cx);
                    })),
            )
            .when(is_admin, |d| {
                let new = Button::new("link-new").icon(I::RefreshCw);
                let off = Button::new("link-off").icon(I::Trash);
                d.child(set(new.tooltip("New link: this one stops working"), true))
                    .child(set(off.tooltip("Remove the link"), false))
            });
        let help = "Whoever has this link can join, once an admin is online. Removing someone \
                    from the group changes it.";
        let help = div().text_xs().text_color(p.muted_fg).child(help);
        field("Invite link", v_flex().gap_1().child(row).child(help), p)
    }

    fn contact_picker(
        &self,
        selected: &BTreeSet<IdentityKey>,
        exclude: &BTreeSet<IdentityKey>,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let contacts: Vec<ContactView> = self
            .contacts
            .values()
            .filter(|c| c.accepted && !exclude.contains(&c.id))
            .cloned()
            .collect();
        v_flex()
            .id("picker")
            .max_h(px(260.))
            .overflow_y_scroll()
            .gap_1()
            .when(contacts.is_empty(), |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(p.muted_fg)
                        .child("No contacts available."),
                )
            })
            .children(contacts.into_iter().map(|c| {
                let id = c.id;
                h_flex()
                    .gap_3()
                    .py_1()
                    .child(
                        Checkbox::new(ElementId::Name(format!("pick-{}", hex(&id)).into()))
                            .checked(selected.contains(&id))
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(
                                    Modal::CreateGroup { selected, .. }
                                    | Modal::AddMembers { selected, .. },
                                ) = this.modal.as_mut()
                                {
                                    if *checked {
                                        selected.insert(id);
                                    } else {
                                        selected.remove(&id);
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(self.face(&id, 24.))
                    .child(div().text_sm().child(c.name.clone()))
            }))
    }

    // -------------------------------------------------------------- render

    fn render_sidebar(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(SIDEBAR_W))
            .h_full()
            .flex_none()
            .bg(p.side)
            .border_r_1()
            .border_color(p.side_border)
            .child(
                h_flex()
                    .h(px(52.))
                    .flex_none()
                    .px_4()
                    .gap_2()
                    .child(icon(I::ShieldCheck, 18., p.side_fg))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.side_fg)
                            .child("Hearth"),
                    ),
            )
            .child(self.render_search(cx))
            .child(
                v_flex()
                    .id("nav")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_2()
                    .map(|d| match self.render_found(p, cx) {
                        Some(found) => d.child(found),
                        None => d
                            .children(self.render_requests(p, cx))
                            .child(self.render_dm_section(p, cx))
                            .child(self.render_group_section(p, cx)),
                    }),
            )
            .children(self.call.is_some().then(|| self.render_call_panel(p, cx)))
            .child(self.render_user_panel(p, cx))
    }

    /// Strangers who wrote, and the groups they invite us to.
    fn render_requests(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let people = self.contacts.values().filter(|c| !c.accepted);
        let groups = self.groups.values().filter(|g| !g.accepted);
        let mut rows = people
            .map(|c| (ConvId::Direct(c.id), c.name.clone(), None, c.unread))
            .chain(groups.map(|g| {
                let channel = g.channels.first().cloned();
                (ConvId::Group(g.id), g.name.clone(), channel, g.unread)
            }))
            .peekable();
        rows.peek()?;
        Some(v_flex().child(section("Requests", p)).children(rows.map(
            |(conv, name, channel, unread)| {
                let id = match conv {
                    ConvId::Direct(id) => hex(&id),
                    ConvId::Group(id) => hex(&id),
                };
                nav_row(
                    ElementId::Name(format!("r-{id}").into()),
                    self.current == Some(conv),
                    p,
                )
                .child(match conv {
                    ConvId::Direct(id) => self.face(&id, 22.).into_any_element(),
                    ConvId::Group(g) => self.group_face(&g, 22., p),
                })
                .child(div().flex_1().min_w_0().truncate().child(name))
                .when(unread > 0, |d| d.child(count_pill(unread, p)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.select(Some(conv), channel.clone(), window, cx);
                }))
            },
        )))
    }

    /// What a stranger's conversation has in place of the composer.
    fn render_request(&self, conv: ConvId, p: Pal, cx: &mut Context<Self>) -> Div {
        let (from, text, refuse) = match conv {
            ConvId::Direct(id) => (
                id,
                format!(
                    "{} is not one of your contacts. Accept to answer, and to let them call you.",
                    self.name_of(&id)
                ),
                Command::RemoveContact(id),
            ),
            ConvId::Group(g) => {
                let by = self.groups.get(&g).map_or([0; 32], |g| g.by);
                (
                    by,
                    format!(
                        "{}, who is not one of your contacts, invites you to this group.",
                        self.name_of(&by)
                    ),
                    Command::LeaveGroup(g),
                )
            }
        };
        let answer = |b: Button, c: Command| {
            b.small().on_click(
                cx.listener(move |this, _: &ClickEvent, _, _| this.client.send(c.clone())),
            )
        };
        h_flex()
            .flex_1()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(p.fg)
                    .child(text),
            )
            .child(answer(
                Button::new("block").label("Block").ghost(),
                Command::Block(from),
            ))
            .child(answer(
                Button::new("refuse").label("Refuse").outline(),
                refuse,
            ))
            .child(answer(
                Button::new("accept").label("Accept").primary(),
                Command::Accept(conv),
            ))
    }

    fn render_dm_section(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let mut contacts: Vec<ContactView> = self
            .contacts
            .values()
            .filter(|c| c.accepted)
            .cloned()
            .collect();
        let last = |c: &ContactView| {
            self.history
                .get(&ConvId::Direct(c.id))
                .and_then(|h| h.last())
                .map(|m| m.ts)
                .unwrap_or(0)
        };
        contacts.sort_by(|a, b| {
            (b.pinned, last(b))
                .cmp(&(a.pinned, last(a)))
                .then_with(|| a.name.cmp(&b.name))
        });
        let current = self.current;
        v_flex()
            .child(
                section("Direct messages", p).child(
                    Button::new("add-contact")
                        .icon(I::Plus)
                        .ghost()
                        .xsmall()
                        .tooltip_with_action("Add contact", &AddContact, Some("HearthApp"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_modal(ModalKind::AddContact(None), window, cx)
                        })),
                ),
            )
            .when(contacts.is_empty(), |d| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_sm()
                        .text_color(p.muted_fg)
                        .child("No contacts yet."),
                )
            })
            .children(contacts.into_iter().map(|c| {
                let id = c.id;
                let selected = current == Some(ConvId::Direct(id));
                nav_row(
                    ElementId::Name(format!("c-{}", hex(&id)).into()),
                    selected,
                    p,
                )
                .child(self.face(&id, 22.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(c.unread > 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(c.name.clone()),
                )
                .when(c.pinned, |d| d.child(icon(I::Pin, 12., p.muted_fg)))
                .when(c.muted, |d| d.child(icon(I::BellOff, 12., p.muted_fg)))
                .when(c.unread > 0, |d| d.child(count_pill(c.unread, p)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.select(Some(ConvId::Direct(id)), None, window, cx);
                }))
            }))
    }

    fn render_group_section(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let mut groups: Vec<GroupView> = self
            .groups
            .values()
            .filter(|g| g.accepted)
            .cloned()
            .collect();
        groups.sort_by_key(|g| !g.pinned);
        let mut col = v_flex().child(
            section("Groups", p).child(
                Button::new("add-group")
                    .icon(I::Plus)
                    .ghost()
                    .xsmall()
                    .tooltip_with_action("New group", &NewGroup, Some("HearthApp"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_modal(ModalKind::CreateGroup, window, cx)
                    })),
            ),
        );
        if groups.is_empty() {
            col = col.child(
                div()
                    .px_2()
                    .py_1()
                    .text_sm()
                    .text_color(p.muted_fg)
                    .child("No groups."),
            );
        }
        for g in groups {
            col = col.child(self.render_group(g, p, cx));
        }
        col
    }

    fn render_group(
        &mut self,
        group: GroupView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let g = group.id;
        let open = !self.collapsed.contains(&g);
        let in_voice = self
            .call
            .as_ref()
            .is_some_and(|c| c.conv == ConvId::Group(g));
        let current_channel = (self.current == Some(ConvId::Group(g)))
            .then(|| self.channel.clone())
            .flatten();
        let hover = p.side_active.opacity(0.6);
        v_flex()
            .child(
                h_flex()
                    .id(ElementId::Name(format!("g-{}", hex(&g)).into()))
                    .gap_1p5()
                    .px_2()
                    .h(px(30.))
                    .rounded(p.radius)
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.side_fg)
                    .hover(move |s| s.bg(hover))
                    .child(icon(
                        if open {
                            I::ChevronDown
                        } else {
                            I::ChevronRight
                        },
                        14.,
                        p.muted_fg,
                    ))
                    .when(group.picture.is_some(), |d| {
                        d.child(self.group_face(&g, 20., p))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(group.name.clone()),
                    )
                    .when(group.pinned, |d| d.child(icon(I::Pin, 12., p.muted_fg)))
                    .when(group.muted, |d| d.child(icon(I::BellOff, 12., p.muted_fg)))
                    .when(!open && group.unread > 0, |d| {
                        d.child(count_pill(group.unread, p))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if !this.collapsed.remove(&g) {
                            this.collapsed.insert(g);
                        }
                        cx.notify();
                    })),
            )
            .when(open, |d| {
                d.child(
                    v_flex()
                        .pl_3()
                        .children(group.channels.iter().enumerate().map(|(i, ch)| {
                            let selected = current_channel.as_ref() == Some(ch);
                            let ch2 = ch.clone();
                            nav_row(
                                ElementId::Name(format!("ch-{}-{i}", hex(&g)).into()),
                                selected,
                                p,
                            )
                            .h(px(28.))
                            .child(icon(I::Hash, 14., p.muted_fg))
                            .child(div().flex_1().min_w_0().truncate().child(ch.clone()))
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| {
                                    this.select(
                                        Some(ConvId::Group(g)),
                                        Some(ch2.clone()),
                                        window,
                                        cx,
                                    );
                                },
                            ))
                        }))
                        .child(
                            nav_row(
                                ElementId::Name(format!("v-{}", hex(&g)).into()),
                                in_voice,
                                p,
                            )
                            .h(px(28.))
                            .child(icon(
                                I::AudioLines,
                                14.,
                                if group.voice.is_empty() {
                                    p.muted_fg
                                } else {
                                    p.success
                                },
                            ))
                            .child(div().flex_1().child("Voice"))
                            .when(!group.voice.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.muted_fg)
                                        .child(group.voice.len().to_string()),
                                )
                            })
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, _| {
                                    this.client.send(Command::JoinVoice(g))
                                },
                            )),
                        )
                        .children(group.voice.iter().map(|m| {
                            let speaking = self.level_of(m) > SPEAKING;
                            let name = self.name_of(m);
                            h_flex()
                                .gap_2()
                                .pl_6()
                                .h(px(26.))
                                .text_xs()
                                .text_color(if speaking { p.side_fg } else { p.muted_fg })
                                .child(self.voice_face(m, 18., speaking, p))
                                .child(div().truncate().child(name))
                        })),
                )
            })
    }

    fn render_call_panel(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let call = self.call.clone().unwrap();
        let title = match &call.conv {
            ConvId::Group(_) => format!("{} · Voice", self.conv_title(&call.conv)),
            ConvId::Direct(_) => self.conv_title(&call.conv),
        };
        let (status, color) = match call.phase {
            CallPhase::Outgoing => ("Calling…", p.warning),
            CallPhase::Active if call.participants.is_empty() => ("Waiting", p.warning),
            CallPhase::Active => ("Connected", p.success),
        };
        let (muted, deafened) = (call.muted, call.deafened);
        let active = call.phase == CallPhase::Active && !call.participants.is_empty();
        let quality = self.quality;
        v_flex()
            .flex_none()
            .mx_2()
            .mb_2()
            .p_3()
            .gap_2()
            .rounded(p.radius)
            .border_1()
            .border_color(p.side_border)
            .bg(p.bg)
            .child(
                h_flex()
                    .gap_2()
                    .child(dot(color, 8.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.fg)
                                    .child(status),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.muted_fg)
                                    .truncate()
                                    .child(title),
                            ),
                    )
                    .when_some(quality.filter(|_| active), |d, q| {
                        let (ic, color, label) = match q.grade() {
                            QualityGrade::Good => (I::SignalHigh, p.success, "Good"),
                            QualityGrade::Fair => (I::SignalMedium, p.warning, "Fair"),
                            QualityGrade::Poor => (I::SignalLow, p.danger, "Poor"),
                        };
                        d.child(
                            div()
                                .id("call-quality")
                                .child(icon(ic, 14., color))
                                .tooltip(move |window, cx| {
                                    let lines = quality_details(&q, label);
                                    Tooltip::element(move |_, _| {
                                        v_flex().gap_0p5().children(lines.clone())
                                    })
                                    .build(window, cx)
                                }),
                        )
                    })
                    .child(icon(I::Lock, 13., p.muted_fg)),
            )
            .when(!call.participants.is_empty(), |d| {
                d.child(
                    h_flex().flex_wrap().gap_1().children(
                        call.participants
                            .iter()
                            .map(|m| self.render_participant(*m, p, cx)),
                    ),
                )
            })
            .when(self.push_to_talk.on, |d| {
                let key = key_name(&self.push_to_talk.key);
                d.child(
                    div()
                        .text_xs()
                        .text_color(if self.talking.any() {
                            p.success
                        } else {
                            p.muted_fg
                        })
                        .child(match self.talking.any() {
                            true => "You are heard".to_string(),
                            false => format!("Hold {key} to talk"),
                        }),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("mute")
                            .icon(if muted { I::MicOff } else { I::Mic })
                            .small()
                            .flex_1()
                            .tooltip_with_action(
                                if muted { "Unmute" } else { "Mute" },
                                &ToggleMute,
                                Some("HearthApp"),
                            )
                            .with_variant(if muted {
                                gpui_component::button::ButtonVariant::Danger
                            } else {
                                gpui_component::button::ButtonVariant::Secondary
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.client.send(Command::SetMuted(!muted))
                            })),
                    )
                    .child(
                        Button::new("deafen")
                            .icon(if deafened {
                                I::HeadphoneOff
                            } else {
                                I::Headphones
                            })
                            .small()
                            .flex_1()
                            .tooltip_with_action(
                                if deafened { "Undeafen" } else { "Deafen" },
                                &ToggleDeafen,
                                Some("HearthApp"),
                            )
                            .with_variant(if deafened {
                                gpui_component::button::ButtonVariant::Danger
                            } else {
                                gpui_component::button::ButtonVariant::Secondary
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.client.send(Command::SetDeafened(!deafened))
                            })),
                    )
                    .child(
                        Button::new("camera")
                            .icon(if call.camera { I::Video } else { I::VideoOff })
                            .small()
                            .flex_1()
                            .selected(call.camera)
                            .tooltip_with_action(
                                if call.camera {
                                    "Turn the camera off"
                                } else {
                                    "Turn the camera on"
                                },
                                &ToggleCamera,
                                Some("HearthApp"),
                            )
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, _| this.toggle_camera()),
                            ),
                    )
                    .child(
                        Button::new("share-screen")
                            .icon(if call.screen {
                                I::ScreenShareOff
                            } else {
                                I::ScreenShare
                            })
                            .small()
                            .flex_1()
                            .selected(call.screen)
                            .tooltip(if call.screen {
                                "Stop sharing the screen"
                            } else {
                                "Share the screen"
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.toggle_screen(window, cx)
                            })),
                    )
                    .child(
                        Button::new("hangup")
                            .icon(I::PhoneOff)
                            .small()
                            .flex_1()
                            .danger()
                            .tooltip("Hang up")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                this.client.send(Command::LeaveCall)
                            })),
                    ),
            )
    }

    /// Someone in the call; a click shows their volume.
    fn render_participant(&self, id: IdentityKey, p: Pal, cx: &mut Context<Self>) -> Popover {
        let name = self.name_of(&id);
        let percent = self.volumes.get(&id).copied().unwrap_or(100);
        let slider = self.volume.as_ref().filter(|(of, _)| *of == id);
        let slider = slider.map(|(_, s)| s.clone());
        let avatar = self.voice_face(&id, 24., self.level_of(&id) > SPEAKING, p);
        Popover::new(format!("volume-{}", hex(&id)))
            .anchor(gpui::Anchor::BottomLeft)
            .open(slider.is_some())
            .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
                this.volume = open.then(|| (id, this.volume_slider(id, percent, cx)));
                cx.notify();
            }))
            .trigger(
                Button::new(format!("in-call-{}", hex(&id)))
                    .child(avatar.when(percent == 0, |d| d.opacity(0.4)))
                    .ghost()
                    .compact()
                    .tooltip(name.clone()),
            )
            .content(move |_, _, _| {
                v_flex()
                    .w(px(180.))
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .text_sm()
                            .child(div().truncate().child(name.clone()))
                            .child(format!("{percent} %")),
                    )
                    .children(slider.as_ref().map(Slider::new))
            })
    }

    fn volume_slider(
        &mut self,
        id: IdentityKey,
        percent: u8,
        cx: &mut Context<Self>,
    ) -> Entity<SliderState> {
        let slider = cx.new(|_| {
            SliderState::new()
                .max(MAX_VOLUME.into())
                .step(5.)
                .default_value(f32::from(percent))
        });
        cx.subscribe(&slider, move |this, _, e: &SliderEvent, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = e;
            let percent = v.end() as u8;
            if this.volumes.insert(id, percent) != Some(percent) {
                this.client.send(Command::SetVolume { id, percent });
            }
            cx.notify();
        })
        .detach();
        slider
    }

    fn render_user_panel(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let (color, status) = match &self.conn {
            _ if self.removed => (p.danger, "Offline · removed".to_string()),
            ConnState::Connected { rtt_ms, tcp: false } => {
                (p.success, format!("Online · {rtt_ms} ms"))
            }
            // UDP blocked: it works, but say why calls may lag
            ConnState::Connected { rtt_ms, tcp: true } => {
                (p.success, format!("Online · {rtt_ms} ms · TCP"))
            }
            ConnState::Connecting { .. } if self.relay.is_none() => {
                (p.warning, "No relay set".to_string())
            }
            ConnState::Connecting { .. } => (p.warning, "Connecting…".to_string()),
            ConnState::Offline { retry_in_ms, .. } => (
                p.danger,
                match retry_in_ms {
                    Some(ms) => format!("Offline · retrying in {} s", ms.div_ceil(1000)),
                    None => "In use on another device".to_string(),
                },
            ),
        };
        let name = self.name_of(&self.me);
        let speaking = self.level_of(&self.me) > SPEAKING;
        h_flex()
            .h(px(56.))
            .flex_none()
            .px_3()
            .gap_2()
            .border_t_1()
            .border_color(p.side_border)
            .child(
                div()
                    .relative()
                    .child(self.voice_face(&self.me, 30., speaking, p))
                    .child(
                        dot(color, 10.)
                            .absolute()
                            .bottom_0()
                            .right_0()
                            .border_2()
                            .border_color(p.side),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.side_fg)
                            .truncate()
                            .child(name),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted_fg)
                            .truncate()
                            .child(status),
                    ),
            )
            .children(
                (matches!(self.conn, ConnState::Offline { .. }) && !self.removed).then(|| {
                    Button::new("reconnect")
                        .icon(I::RefreshCw)
                        .ghost()
                        .small()
                        .tooltip("Reconnect")
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, _| this.client.reconnect_now()),
                        )
                }),
            )
            .child(
                Button::new("do-not-disturb")
                    .icon(if self.alerts.do_not_disturb {
                        I::BellOff
                    } else {
                        I::Bell
                    })
                    .ghost()
                    .small()
                    .tooltip(if self.alerts.do_not_disturb {
                        "Do not disturb is on: no notifications, calls do not ring"
                    } else {
                        "Do not disturb"
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        this.client.send(Command::SetAlerts(AlertSettings {
                            do_not_disturb: !this.alerts.do_not_disturb,
                            ..this.alerts
                        }))
                    })),
            )
            .child(
                Button::new("copy-id")
                    .icon(I::Copy)
                    .ghost()
                    .small()
                    .tooltip("Copy my invite link")
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.copy_invite(window, cx)
                        }),
                    ),
            )
            .child(
                Button::new("settings")
                    .icon(I::Settings)
                    .ghost()
                    .small()
                    .tooltip_with_action("Settings", &OpenSettings, Some("HearthApp"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_modal(ModalKind::Settings, window, cx)
                    })),
            )
    }

    fn render_attachment(
        &mut self,
        m: &MessageView,
        a: &AttachmentView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(total) = a.duration_ms.filter(|_| a.is_voice()) {
            return self.render_voice(m, total, p, cx);
        }
        let key = hex(&m.id);
        let inline = a.is_image() && a.size <= INLINE_IMAGE && image_format(&a.mime).is_some();
        // a stranger's picture is downloaded and decoded only once asked for
        let wanted = inline && m.status != MessageStatus::Failed && !self.is_request(m.conv);
        if wanted && !self.files.contains_key(&m.id) {
            self.fetch(m);
        }
        let slot = self.files.get(&m.id);
        if inline && let Some((w, h)) = a.dims.map(preview_size) {
            let frame = div()
                .w(px(w))
                .h(px(h))
                .rounded(px(8.))
                .overflow_hidden()
                .bg(p.muted.opacity(0.5));
            match slot {
                Some(FileSlot::Ready {
                    image: Some(image), ..
                }) => {
                    let msg = m.clone();
                    let muted = p.muted_fg;
                    return div()
                        .id(SharedString::from(format!("img-{key}")))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.save(&msg, window, cx)
                        }))
                        .tooltip({
                            let tip = format!("{} · {} · click to save", a.name, fmt_size(a.size));
                            move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .child(
                            frame.child(gpui::img(image.clone()).size_full().with_fallback(
                                move || {
                                    div()
                                        .size_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(I::ImageOff, 24., muted))
                                        .into_any_element()
                                },
                            )),
                        )
                        .into_any_element();
                }
                Some(FileSlot::Transfer { done, total }) => {
                    let pct = (done * 100).checked_div(*total).unwrap_or(0);
                    return frame
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(p.muted_fg)
                        .child(format!("{pct}%"))
                        .into_any_element();
                }
                // failed, or not displayable: the file card below
                _ => {}
            }
        }
        let (status, status_color) = match slot {
            Some(FileSlot::Transfer { done, total }) if done < total => {
                let pct = (done * 100).checked_div(*total).unwrap_or(0);
                // the sender's own file never downloads: it is kept locally
                let verb = if m.outgoing {
                    "Uploading"
                } else {
                    "Downloading"
                };
                (format!("{} · {verb} {pct}%", fmt_size(a.size)), p.muted_fg)
            }
            Some(FileSlot::Failed(r)) => (r.clone(), p.danger),
            _ => (fmt_size(a.size), p.muted_fg),
        };
        let msg = m.clone();
        h_flex()
            .w(px(340.))
            .max_w_full()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(px(10.))
            .border_1()
            .border_color(p.border)
            .bg(p.muted.opacity(0.3))
            .child(icon(
                if a.mime.starts_with("image/") {
                    I::FileImage
                } else {
                    I::FileText
                },
                26.,
                p.muted_fg,
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.fg)
                            .truncate()
                            .child(a.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(status_color)
                            .truncate()
                            .child(status),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!("save-{key}")))
                    .icon(I::Download)
                    .ghost()
                    .small()
                    .tooltip("Save")
                    .disabled(m.status == MessageStatus::Failed)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.save(&msg, window, cx)
                    })),
            )
            .into_any_element()
    }

    /// A voice message: play or stop, how far it is, and its length.
    fn render_voice(
        &mut self,
        m: &MessageView,
        total: u32,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let playing = self.playing.filter(|v| v.id == m.id);
        let (ms, total) = match playing {
            Some(v) if v.total_ms > 0 => (v.ms, v.total_ms),
            _ => (0, total),
        };
        let done = (ms as f32 / total.max(1) as f32).clamp(0., 1.);
        let failed = match self.files.get(&m.id) {
            Some(FileSlot::Failed(r)) => Some(r.clone()),
            _ => None,
        };
        let (conv, id) = (m.conv, m.id);
        let label = match (&failed, playing) {
            (Some(r), _) => r.clone(),
            (None, Some(_)) => format!("{} / {}", fmt_ms(ms), fmt_ms(total)),
            (None, None) => fmt_ms(total),
        };
        h_flex()
            .w(px(300.))
            .max_w_full()
            .gap_3()
            .pl_1()
            .pr_3()
            .py_1()
            .rounded(px(10.))
            .border_1()
            .border_color(p.border)
            .bg(p.muted.opacity(0.3))
            .child(
                Button::new(SharedString::from(format!("voice-{}", hex(&m.id))))
                    .icon(if playing.is_some() {
                        I::Square
                    } else {
                        I::Play
                    })
                    .ghost()
                    .small()
                    .tooltip(if playing.is_some() { "Stop" } else { "Play" })
                    .disabled(m.status == MessageStatus::Failed)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                        this.client
                            .send(if this.playing.is_some_and(|v| v.id == id) {
                                Command::StopVoice
                            } else {
                                Command::PlayVoice { conv, id }
                            });
                    })),
            )
            .child(
                div().flex_1().h(px(4.)).rounded_full().bg(p.muted).child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(p.primary)
                        .w(gpui::relative(done)),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(if failed.is_some() {
                        p.danger
                    } else {
                        p.muted_fg
                    })
                    .child(label),
            )
            .into_any_element()
    }

    /// Record a voice message, outside a call.
    fn record_button(&self, conv: ConvId, cx: &mut Context<Self>) -> Button {
        let busy = self.call.is_some() || self.recording.is_some();
        Button::new("record")
            .icon(I::Mic)
            .ghost()
            .small()
            .tooltip(if self.call.is_some() {
                "No voice messages during a call"
            } else {
                "Record a voice message"
            })
            .disabled(busy)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                this.client.send(Command::RecordVoice {
                    conv,
                    channel: this.channel.clone(),
                })
            }))
    }

    /// The composer while a voice message is recorded: its length, drop it,
    /// or send it.
    fn render_recorder(&self, ms: u32, p: Pal, cx: &mut Context<Self>) -> Div {
        h_flex()
            .flex_1()
            .gap_2()
            .child(icon(I::Mic, 16., p.danger))
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(p.fg)
                    .child(format!("Recording {}", fmt_ms(ms))),
            )
            .child(
                Button::new("voice-drop")
                    .icon(I::Trash)
                    .ghost()
                    .small()
                    .tooltip("Drop")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        this.client.send(Command::StopRecording { send: false })
                    })),
            )
            .child(
                Button::new("voice-send")
                    .icon(I::SendHorizontal)
                    .primary()
                    .small()
                    .tooltip("Send the voice message")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        this.client.send(Command::StopRecording { send: true })
                    })),
            )
    }

    /// Beside the sidebar: the videos of the call and the conversation.
    fn render_beside(&mut self, p: Pal, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let whole = self.stage_is_whole();
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(self.render_stage(p, cx))
            .when(!whole, |d| {
                let main = self.render_main(p, window, cx);
                d.child(div().flex().flex_1().min_h_0().w_full().child(main))
            })
    }

    fn render_main(&mut self, p: Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(conv) = self.current else {
            return self.render_welcome(p, cx).into_any_element();
        };
        let offline = !matches!(self.conn, ConnState::Connected { .. });
        let recording = self.recording.filter(|r| r.conv == conv).map(|r| r.ms);
        let record_button = self.record_button(conv, cx);
        let (view, emoji_button) = (cx.entity(), self.emoji_button(cx));
        let request = self.is_request(conv);
        let header = match conv {
            ConvId::Direct(peer) => {
                let name = self.name_of(&peer);
                h_flex()
                    .gap_3()
                    .child(self.face(&peer, 28.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(name),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(p.muted_fg)
                                    .child(icon(I::Lock, 11., p.muted_fg))
                                    .child(if request {
                                        "Contact request".to_string()
                                    } else {
                                        self.secrecy(&conv, "End-to-end encrypted".into())
                                    }),
                            ),
                    )
                    .child(
                        Button::new("call")
                            .icon(I::Phone)
                            .ghost()
                            .tooltip("Voice call")
                            .disabled(request || self.call.is_some())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.client.send(Command::StartCall(peer))
                            })),
                    )
                    .when(!request, |d| {
                        d.child(self.pin_button(conv, cx))
                            .child(self.mute_button(conv, cx))
                    })
                    .child(
                        Button::new("info")
                            .icon(I::Info)
                            .ghost()
                            .tooltip_with_action(
                                "Details and verification",
                                &ConversationInfo,
                                Some("HearthApp"),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_modal(ModalKind::ContactInfo(peer), window, cx)
                            })),
                    )
            }
            ConvId::Group(g) => {
                let group_name = self
                    .groups
                    .get(&g)
                    .map(|g| g.name.clone())
                    .unwrap_or_default();
                let in_voice = self.call.as_ref().is_some_and(|c| c.conv == conv);
                h_flex()
                    .gap_3()
                    .child(icon(I::Hash, 20., p.muted_fg))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(self.channel.clone().unwrap_or_default()),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(p.muted_fg)
                                    .child(icon(I::Lock, 11., p.muted_fg))
                                    .child(self.secrecy(
                                        &conv,
                                        format!("{group_name} · end-to-end encrypted"),
                                    )),
                            ),
                    )
                    .when(!in_voice && !request, |d| {
                        d.child(
                            Button::new("join-voice")
                                .icon(I::Headphones)
                                .label("Join voice")
                                .ghost()
                                .small()
                                .disabled(self.call.is_some())
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                    this.client.send(Command::JoinVoice(g))
                                })),
                        )
                    })
                    .when(!request, |d| {
                        d.child(self.pin_button(conv, cx))
                            .child(self.mute_button(conv, cx))
                    })
                    .child(
                        Button::new("group-info")
                            .icon(I::Users)
                            .ghost()
                            .tooltip_with_action(
                                "Members and settings",
                                &ConversationInfo,
                                Some("HearthApp"),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_modal(ModalKind::GroupInfo(g), window, cx)
                            })),
                    )
            }
        };
        let _ = window;
        let drop_bg = p.primary.opacity(0.06);
        v_flex()
            .id("conversation")
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(p.bg)
            .drag_over::<gpui::ExternalPaths>(move |s, _, _, _| s.bg(drop_bg))
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    #[cfg(not(target_arch = "wasm32"))]
                    this.send_paths(paths.paths().to_vec(), window, cx);
                    #[cfg(target_arch = "wasm32")]
                    let _ = (this, paths, window, cx);
                }),
            )
            .child(
                h_flex()
                    .h(px(56.))
                    .flex_none()
                    .px_5()
                    .border_b_1()
                    .border_color(p.border)
                    .child(header.flex_1()),
            )
            .when(offline, |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .px_5()
                        .py_1p5()
                        .bg(p.warning.opacity(0.12))
                        .border_b_1()
                        .border_color(p.border)
                        .text_xs()
                        .text_color(p.fg)
                        .child(icon(I::WifiOff, 13., p.warning))
                        .child("Offline: your messages will be sent when you reconnect."),
                )
            })
            .child(
                list(
                    self.list.clone(),
                    cx.processor(|this, ix: usize, _w, cx| this.render_message(ix, cx)),
                )
                .flex_1()
                .w_full()
                .pb_3(),
            )
            .map(|d| self.mention_keys(d, cx))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.composing.is_some() {
                    this.stop_composing(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                if this.edit_last(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .children(self.render_composing(p, cx))
            .children(self.render_mentions(p, cx))
            .child(
                div().flex_none().px_5().pb_5().child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .pl_3()
                        .pr_2()
                        .py_1()
                        .min_h(px(48.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(p.border)
                        .bg(p.bg)
                        .shadow_sm()
                        .map(|row| match recording {
                            _ if request => row.child(self.render_request(conv, p, cx)),
                            Some(ms) => row.child(self.render_recorder(ms, p, cx)),
                            None => row
                                .child(
                                    Button::new("attach")
                                        .icon(I::Paperclip)
                                        .ghost()
                                        .small()
                                        .tooltip("Send files")
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.attach(window, cx)
                                            },
                                        )),
                                )
                                .child(div().flex_1().min_w_0().py_0p5().child(
                                    Textarea::new(&self.composer).appearance(false).on_paste(
                                        move |item, window, cx| {
                                            view.update(cx, |this, cx| this.paste(item, window, cx))
                                        },
                                    ),
                                ))
                                .child(emoji_button)
                                .child(record_button)
                                .child(
                                    Button::new("send")
                                        .icon(I::SendHorizontal)
                                        .primary()
                                        .small()
                                        .tooltip("Send (Enter) · new line: Shift+Enter")
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.send_composer(window, cx)
                                            },
                                        )),
                                ),
                        }),
                ),
            )
            .into_any_element()
    }

    fn render_welcome(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_1()
            .h_full()
            .bg(p.bg)
            .items_center()
            .justify_center()
            .p_8()
            .child(
                v_flex()
                    .w(px(480.))
                    .gap_5()
                    .child(
                        div()
                            .size(px(44.))
                            .rounded(px(12.))
                            .bg(p.muted)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(I::ShieldCheck, 22., p.fg)),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(p.fg).child("Welcome to Hearth"))
                            .child(div().text_sm().text_color(p.muted_fg).child(
                                "No account, no email: your identity is a key generated on this device. \
                                 Messages, channels and calls are end-to-end encrypted.",
                            )),
                    )
                    .child(field(
                        "Invite a friend",
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(mono_box(self.invite_link(), p).flex_1().min_w_0().truncate())
                                    .child(
                                        Button::new("copy-me")
                                            .icon(I::Copy)
                                            .outline()
                                            .tooltip("Copy my invite link")
                                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.copy_invite(window, cx))),
                                    ),
                            )
                            .child(div().text_xs().text_color(p.muted_fg).child(
                                "Send this link to a friend. Pasted in Hearth, it adds you as a contact and, \
                                 on their first launch, joins your relay.",
                            )),
                        p,
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(Button::new("add-first").icon(I::UserPlus).label("Add contact").primary().on_click(
                                cx.listener(|this, _: &ClickEvent, window, cx| this.open_modal(ModalKind::AddContact(None), window, cx)),
                            ))
                            .child(Button::new("group-first").icon(I::Users).label("Create group").outline().on_click(
                                cx.listener(|this, _: &ClickEvent, window, cx| this.open_modal(ModalKind::CreateGroup, window, cx)),
                            ))
                            .when(self.is_new(), |d| {
                                d.child(Button::new("restore-first").icon(I::ArchiveRestore).label("Restore a backup").outline().on_click(
                                    cx.listener(|this, _: &ClickEvent, window, cx| this.pick_backup(window, cx)),
                                ))
                                .child(Button::new("join-first").icon(I::KeyRound).label("Link to my other device").outline().on_click(
                                    cx.listener(|this, _: &ClickEvent, window, cx| this.open_modal(ModalKind::Join, window, cx)),
                                ))
                            }),
                    ),
            )
    }

    fn render_incoming(&mut self, p: Pal, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (call, from) = *self.incoming.last()?;
        let name = self.name_of(&from);
        Some(
            h_flex()
                .absolute()
                .top_4()
                .left_0()
                .w_full()
                .justify_center()
                .child(
                    h_flex()
                        .w(px(380.))
                        .p_3()
                        .gap_3()
                        .rounded(px(12.))
                        .bg(p.popover)
                        .border_1()
                        .border_color(p.border)
                        .shadow_lg()
                        .child(self.voice_face(&from, 36., true, p))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.fg)
                                        .truncate()
                                        .child(name),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .text_xs()
                                        .text_color(p.muted_fg)
                                        .child(icon(I::PhoneIncoming, 12., p.muted_fg))
                                        .child("Incoming call"),
                                ),
                        )
                        .child(
                            Button::new("decline")
                                .icon(I::PhoneOff)
                                .danger()
                                .tooltip("Decline")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.answer(call, false, cx)
                                })),
                        )
                        .child(
                            Button::new("accept")
                                .icon(I::Phone)
                                .success()
                                .tooltip("Answer")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.answer(call, true, cx)
                                })),
                        ),
                ),
        )
    }
}

impl Render for HearthApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let incoming = self.render_incoming(p, cx).map(|e| e.into_any_element());
        messages::with_emojis(h_flex())
            .key_context("HearthApp")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, e, _, cx| this.talk_key_down(e, cx)))
            .capture_key_up(cx.listener(|this, e, _, cx| this.talk_key_up(e, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_modal(ModalKind::Settings, window, cx)
            }))
            .on_action(cx.listener(|this, _: &AddContact, window, cx| {
                this.open_modal(ModalKind::AddContact(None), window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewGroup, window, cx| {
                this.open_modal(ModalKind::CreateGroup, window, cx)
            }))
            .on_action(cx.listener(
                |this, _: &ConversationInfo, window, cx| match this.current {
                    Some(ConvId::Direct(p)) => {
                        this.open_modal(ModalKind::ContactInfo(p), window, cx)
                    }
                    Some(ConvId::Group(g)) => this.open_modal(ModalKind::GroupInfo(g), window, cx),
                    None => {}
                },
            ))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.search.update(cx, |s, cx| s.focus(window, cx))
            }))
            .on_action(cx.listener(|this, _: &ToggleMute, _, _| {
                if let Some(c) = &this.call {
                    this.client.send(Command::SetMuted(!c.muted));
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleDeafen, _, _| {
                if let Some(c) = &this.call {
                    this.client.send(Command::SetDeafened(!c.deafened));
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleCamera, _, _| this.toggle_camera()))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                this.shutdown();
                cx.quit();
            }))
            .size_full()
            .relative()
            .items_start()
            .bg(p.bg)
            .text_color(p.fg)
            .child(self.render_sidebar(p, cx))
            .child(self.render_beside(p, window, cx))
            .children(incoming)
    }
}

/// Whether `me` may change what `id` is in a group with these
/// administrators: not themselves, nor those named before them.
fn overrules(admins: &[IdentityKey], me: &IdentityKey, id: &IdentityKey) -> bool {
    let rank = |id| admins.iter().position(|a| a == id);
    me != id && rank(me).is_some_and(|mine| rank(id).is_none_or(|r| r > mine))
}

/// Tooltip of the call quality indicator.
fn quality_details(q: &CallQuality, label: &str) -> Vec<String> {
    let mut lines = vec![
        format!("{label} quality"),
        format!(
            "Sending: {} kb/s, {} ms packets",
            q.bitrate / 1000,
            q.packet_ms
        ),
    ];
    if let Some(rtt) = q.rtt_ms {
        lines.push(format!("Round trip: {rtt} ms"));
    }
    lines.push(format!(
        "Received loss: {} %, concealed audio: {} %",
        q.loss_pct, q.concealed_pct
    ));
    if q.downlink_queue_ms >= 50 {
        lines.push(format!(
            "Congested downlink: {} ms queued",
            q.downlink_queue_ms
        ));
    }
    if q.video_bps > 0 {
        lines.push(format!("Video: {} kb/s", q.video_bps / 1000));
    }
    if q.capped {
        lines.push("Bitrate lowered for a participant on a slow connection".into());
    }
    lines
}
