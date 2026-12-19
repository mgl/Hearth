//! Main window: one sidebar (direct messages, groups with their channels and
//! voice room, call controls, identity), the conversation view and its
//! composer. Pure view-model: every action is a non-blocking command to the
//! client core; every update arrives as an event.

use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, ElementId, Entity, FocusHandle,
    FollowMode, FontWeight, Hsla, KeyBinding, ListAlignment, ListState, SharedString, Stateful,
    Subscription, Window, actions, div, list, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable, WindowExt,
    avatar::Avatar,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    dialog::{Dialog, DialogFooter},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    notification::Notification,
    searchable_list::SearchableListItem,
    select::{Select, SelectState},
    switch::Switch,
    v_flex,
};
use gpui_kit_assets::IconName as I;
use hearth_client::*;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

actions!(
    hearth,
    [Quit, OpenSettings, AddContact, NewGroup, ConversationInfo]
);

/// Longest message the composer accepts (the protocol caps payloads anyway).
const MAX_MESSAGE_CHARS: usize = 8000;
const SIDEBAR_W: f32 = 272.;
const SPEAKING: f32 = 0.08;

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
    Settings {
        name: Entity<InputState>,
        /// Edited copy, applied on save.
        voice: VoiceSettings,
        mic: Entity<DeviceSelect>,
        speakers: Entity<DeviceSelect>,
    },
    ContactInfo(IdentityKey),
    GroupInfo(GroupId),
}

enum ModalKind {
    AddContact,
    CreateGroup,
    AddMembers(GroupId),
    AddChannel(GroupId),
    Settings,
    ContactInfo(IdentityKey),
    GroupInfo(GroupId),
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
        title: "Par défaut (système)".into(),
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

pub struct HearthApp {
    client: ClientHandle,
    me: IdentityKey,
    me_str: SharedString,
    display_name: String,
    voice: VoiceSettings,
    devices: DeviceChoice,
    /// Devices last shown in the open settings dialog, to redraw its lists
    /// only when something was plugged or unplugged.
    device_lists: Option<(Vec<AudioDevice>, Vec<AudioDevice>)>,
    /// Bumped each time the settings dialog opens: ends the previous
    /// dialog's device polling.
    settings_opened: u32,
    conn: ConnState,
    contacts: BTreeMap<IdentityKey, ContactView>,
    groups: BTreeMap<GroupId, GroupView>,
    collapsed: BTreeSet<GroupId>,
    history: HashMap<ConvId, Vec<MessageView>>,
    current: Option<ConvId>,
    channel: Option<String>,
    visible: Vec<MessageView>,
    list: ListState,
    composer: Entity<TextareaState>,
    modal: Option<Modal>,
    call: Option<CallView>,
    /// Link quality of the call in progress, once it has been measured.
    quality: Option<CallQuality>,
    incoming: Vec<(RoomId, IdentityKey)>,
    levels: HashMap<Option<IdentityKey>, f32>,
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
    let z = t.to_zoned(tz.clone());
    let today = jiff::Timestamp::now().to_zoned(tz).date();
    if z.date() == today {
        z.strftime("%H:%M").to_string()
    } else {
        z.strftime("%d/%m/%Y %H:%M").to_string()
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
fn voice_avatar(name: &str, size: f32, speaking: bool, p: Pal) -> Div {
    div()
        .flex_none()
        .rounded_full()
        .border_2()
        .border_color(if speaking {
            p.success
        } else {
            gpui::transparent_black()
        })
        .child(avatar(name, size))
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

impl HearthApp {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder("Sélectionnez une conversation")
        });
        let sub = cx.subscribe_in(&composer, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = ev {
                this.send_composer(window, cx);
            }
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
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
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
            voice: VoiceSettings::default(),
            devices: DeviceChoice::default(),
            device_lists: None,
            settings_opened: 0,
            conn: ConnState::Connecting { attempt: 0 },
            contacts: BTreeMap::new(),
            groups: BTreeMap::new(),
            collapsed: BTreeSet::new(),
            history: HashMap::new(),
            current: None,
            channel: None,
            visible: Vec::new(),
            list,
            composer,
            modal: None,
            call: None,
            quality: None,
            incoming: Vec::new(),
            levels: HashMap::new(),
            focus,
            _subs: vec![sub],
        }
    }

    pub fn shutdown(&self) {
        self.client.send(Command::Shutdown);
    }

    fn send_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conv) = self.current else { return };
        let text = self.composer.read(cx).value();
        let body = text.trim();
        if body.is_empty() {
            return;
        }
        if body.chars().count() > MAX_MESSAGE_CHARS {
            window.push_notification(
                Notification::warning(format!(
                    "Message trop long (maximum {MAX_MESSAGE_CHARS} caractères)."
                )),
                cx,
            );
            return;
        }
        self.client.send(Command::SendText {
            conv,
            channel: self.channel.clone(),
            body: body.to_string(),
        });
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
    }

    // ------------------------------------------------------------- events

    fn on_event(&mut self, e: Event, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            Event::Ready(s) => {
                self.display_name = s.display_name;
                self.contacts = s.contacts.into_iter().map(|c| (c.id, c)).collect();
                self.groups = s.groups.into_iter().map(|g| (g.id, g)).collect();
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
                self.devices = s.devices;
                if self.display_name.is_empty() {
                    self.open_modal(ModalKind::Settings, window, cx);
                }
            }
            Event::Connection(c) => self.conn = c,
            Event::Profile { display_name } => self.display_name = display_name,
            Event::Contact(c) => {
                let current = self.current == Some(ConvId::Direct(c.id));
                let renamed = self
                    .contacts
                    .get(&c.id)
                    .is_none_or(|old| old.name != c.name);
                self.contacts.insert(c.id, c);
                if current && renamed {
                    // refresh the composer placeholder with the contact's name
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
                    self.channel = g.channels.first().cloned();
                    self.rebuild_visible();
                }
                self.groups.insert(g.id, g);
            }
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
                if is_current {
                    let n = self.visible.len();
                    self.visible.push(m.clone());
                    self.list.splice(n..n, 1);
                    if !m.outgoing {
                        self.client.send(Command::MarkRead(m.conv));
                    } else {
                        self.list.scroll_to_end();
                    }
                }
                self.history.entry(m.conv).or_default().push(m);
            }
            Event::MessageStatus { conv, id, status } => {
                if let Some(m) = self
                    .history
                    .get_mut(&conv)
                    .and_then(|h| h.iter_mut().rev().find(|m| m.id == id))
                {
                    m.status = status;
                }
                if let Some((ix, m)) = self
                    .visible
                    .iter_mut()
                    .enumerate()
                    .rev()
                    .find(|(_, m)| m.id == id)
                {
                    m.status = status;
                    self.list.remeasure_items(ix..ix + 1);
                }
            }
            Event::IncomingCall { room, from } => {
                if !self.incoming.iter().any(|(r, _)| *r == room) {
                    self.incoming.push((room, from));
                }
            }
            Event::IncomingCallCancelled { room } => self.incoming.retain(|(r, _)| *r != room),
            Event::CallQuality(q) => self.quality = Some(q),
            Event::Call(c) => {
                if c.is_none() {
                    self.levels.clear();
                    self.quality = None;
                }
                if let Some(err) = c.as_ref().and_then(|cv| cv.audio_error.as_ref())
                    && self
                        .call
                        .as_ref()
                        .is_none_or(|old| old.audio_error.as_ref() != Some(err))
                {
                    window.push_notification(
                        Notification::error(format!("Audio indisponible : {err}")),
                        cx,
                    );
                }
                self.call = c;
            }
            Event::Levels(l) => self.levels.extend(l),
            Event::VoiceSettings(v) => self.voice = v,
            Event::DeviceChoice(d) => self.devices = d,
            Event::AudioDevices { inputs, outputs } => {
                let lists = Some((inputs.clone(), outputs.clone()));
                if let Some(Modal::Settings { mic, speakers, .. }) = &self.modal
                    && lists != self.device_lists
                {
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
            Event::Notice(s) => window.push_notification(Notification::info(s), cx),
            Event::Error(s) => window.push_notification(Notification::error(s), cx),
        }
    }

    // ---------------------------------------------------------- navigation

    fn name_of(&self, id: &IdentityKey) -> String {
        if *id == self.me {
            return if self.display_name.is_empty() {
                "Moi".into()
            } else {
                self.display_name.clone()
            };
        }
        self.contacts
            .get(id)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| short(id))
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

    fn rebuild_visible(&mut self) {
        self.visible = match self.current {
            Some(conv) => self
                .history
                .get(&conv)
                .map(|h| {
                    h.iter()
                        .filter(|m| m.channel.is_none() || m.channel == self.channel)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            None => Vec::new(),
        };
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
        self.current = conv;
        self.channel = channel;
        if let Some(ConvId::Group(g)) = conv {
            self.collapsed.remove(&g);
        }
        self.rebuild_visible();
        let placeholder = match (&conv, &self.channel) {
            (Some(ConvId::Direct(p)), _) => format!("Message à {}", self.name_of(p)),
            (Some(ConvId::Group(_)), Some(ch)) => format!("Message dans #{ch}"),
            _ => "Sélectionnez une conversation".into(),
        };
        self.composer.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
            if conv.is_some() {
                s.focus(window, cx);
            }
        });
        if conv.is_none() {
            window.focus(&self.focus, cx);
        }
        if let Some(c) = conv {
            self.client.send(Command::MarkRead(c));
        }
        cx.notify();
    }

    fn copy_id(&self, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.me_str.to_string()));
        window.push_notification(Notification::success("Identifiant copié."), cx);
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
        let (modal, focus) = match kind {
            ModalKind::AddContact => {
                let id = Self::text_input("Identifiant, ex. 7Hq3…", None, window, cx);
                let name = Self::text_input("Nom à afficher", None, window, cx);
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
                let name = Self::text_input("Nom du groupe", None, window, cx);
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
                let name = Self::text_input("nouveau-salon", None, window, cx);
                (
                    Modal::AddChannel {
                        group,
                        name: name.clone(),
                    },
                    Some(name),
                )
            }
            ModalKind::Settings => {
                let name =
                    Self::text_input("Votre nom", Some(self.display_name.clone()), window, cx);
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
                self.device_lists = None;
                self.client.send(Command::ListAudioDevices);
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
                        voice: self.voice,
                        mic,
                        speakers,
                    },
                    Some(name),
                )
            }
            ModalKind::ContactInfo(id) => (Modal::ContactInfo(id), None),
            ModalKind::GroupInfo(g) => (Modal::GroupInfo(g), None),
        };
        self.modal = Some(modal);
        let view = cx.entity().downgrade();
        let first_focus = Cell::new(focus);
        let ok_view = view.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            if let Some(input) = first_focus.take() {
                input.update(cx, |s, cx| s.focus(window, cx));
            }
            let ok_view = ok_view.clone();
            let dialog = dialog.on_ok(move |_, window, cx| {
                ok_view
                    .update(cx, |this, cx| this.submit_modal(window, cx))
                    .unwrap_or(true)
            });
            match view.upgrade() {
                Some(v) => v.update(cx, |this, cx| this.build_dialog(dialog, window, cx)),
                None => dialog,
            }
        });
        cx.notify();
    }

    fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal = None;
        window.close_dialog(cx);
        cx.notify();
    }

    /// Validate and apply the open dialog. Returns whether it should close.
    fn submit_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(modal) = self.modal.as_mut() else {
            return true;
        };
        let close = match modal {
            Modal::AddContact { id, name, error } => {
                let raw = id.read(cx).value();
                match parse_identity(raw.trim()) {
                    Some(pk) if pk == self.me => {
                        *error = Some("C'est votre propre identifiant.".into());
                        false
                    }
                    Some(pk) => {
                        let n = name.read(cx).value().trim().to_string();
                        self.client.send(Command::AddContact { id: pk, name: n });
                        self.modal = None;
                        self.select(Some(ConvId::Direct(pk)), None, window, cx);
                        true
                    }
                    None => {
                        *error = Some("Identifiant invalide.".into());
                        false
                    }
                }
            }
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
            Modal::Settings {
                name,
                voice,
                mic,
                speakers,
            } => {
                let n = name.read(cx).value().trim().to_string();
                if n.is_empty() {
                    false
                } else {
                    if n != self.display_name {
                        self.client.send(Command::SetDisplayName(n));
                    }
                    if *voice != self.voice {
                        self.client.send(Command::SetVoiceSettings(*voice));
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
                    };
                    if devices != self.devices {
                        self.client.send(Command::SetAudioDevices(devices));
                    }
                    true
                }
            }
            Modal::ContactInfo(_) | Modal::GroupInfo(_) => true,
        };
        if close {
            self.modal = None;
        }
        cx.notify();
        close
    }

    fn footer(
        &self,
        primary: Option<(&'static str, bool)>,
        cx: &mut Context<Self>,
    ) -> DialogFooter {
        let mut f = DialogFooter::new().child(
            Button::new("dlg-cancel")
                .label(if primary.is_some() {
                    "Annuler"
                } else {
                    "Fermer"
                })
                .outline()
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
    fn voice_switch(
        &self,
        id: &'static str,
        title: &'static str,
        help: &'static str,
        on: bool,
        set: fn(&mut VoiceSettings, bool),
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
                            if let Some(Modal::Settings { voice, .. }) = this.modal.as_mut() {
                                set(voice, *checked);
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
                    .title("Ajouter un contact")
                    .child(
                        v_flex()
                            .gap_4()
                            .child(div().text_sm().text_color(p.muted_fg).child(
                                "Demandez à votre contact son identifiant Hearth et collez-le ici.",
                            ))
                            .child(field("Identifiant", Input::new(&id), p))
                            .child(field("Nom (visible par vous seul)", Input::new(&name), p))
                            .children(error.map(|e| div().text_sm().text_color(p.danger).child(e))),
                    )
                    .footer(self.footer(Some(("Ajouter", false)), cx))
            }
            Modal::CreateGroup { name, selected } => {
                let (name, selected) = (name.clone(), selected.clone());
                dialog
                    .title("Nouveau groupe")
                    .child(
                        v_flex()
                            .gap_4()
                            .child(field("Nom", Input::new(&name), p))
                            .child(field(
                                "Membres",
                                self.contact_picker(&selected, &BTreeSet::new(), p, cx),
                                p,
                            )),
                    )
                    .footer(self.footer(Some(("Créer", false)), cx))
            }
            Modal::AddMembers { group, selected } => {
                let selected = selected.clone();
                let existing: BTreeSet<IdentityKey> = self
                    .groups
                    .get(group)
                    .map(|g| g.members.iter().copied().collect())
                    .unwrap_or_default();
                dialog
                    .title("Ajouter des membres")
                    .child(self.contact_picker(&selected, &existing, p, cx))
                    .footer(self.footer(Some(("Ajouter", false)), cx))
            }
            Modal::AddChannel { name, .. } => {
                let name = name.clone();
                dialog
                    .title("Nouveau salon")
                    .child(field("Nom du salon", Input::new(&name), p))
                    .footer(self.footer(Some(("Créer", false)), cx))
            }
            Modal::Settings {
                name,
                voice,
                mic,
                speakers,
            } => {
                let (name, voice, mic, speakers) =
                    (name.clone(), *voice, mic.clone(), speakers.clone());
                dialog
                    .title("Réglages")
                    .child(
                        v_flex()
                            .gap_5()
                            .child(
                                v_flex()
                                    .gap_4()
                                    .child(section_title("Profil", p))
                                    .child(field("Nom affiché", Input::new(&name), p))
                                    .child(field(
                                        "Votre identifiant",
                                        h_flex().gap_2().child(mono_box(self.me_str.clone(), p).flex_1().min_w_0()).child(
                                            Button::new("copy-me-dlg")
                                                .icon(I::Copy)
                                                .outline()
                                                .tooltip("Copier")
                                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.copy_id(window, cx))),
                                        ),
                                        p,
                                    ))
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .text_xs()
                                            .text_color(p.muted_fg)
                                            .child(icon(I::KeyRound, 14., p.muted_fg))
                                            .child("Aucun compte : votre clé privée ne quitte jamais cet appareil."),
                                    ),
                            )
                            .child(div().h_px().bg(p.border))
                            .child(
                                v_flex()
                                    .gap_3()
                                    .child(section_title("Voix", p))
                                    .child(
                                        h_flex()
                                            .gap_3()
                                            .child(
                                                field("Micro", Select::new(&mic).small(), p)
                                                    .flex_1()
                                                    .min_w_0(),
                                            )
                                            .child(
                                                field("Haut-parleurs", Select::new(&speakers).small(), p)
                                                    .flex_1()
                                                    .min_w_0(),
                                            ),
                                    )
                                    .child(self.voice_switch(
                                        "voice-echo",
                                        "Annulation d'écho",
                                        "Retire du micro le son de vos haut-parleurs. Inutile avec un casque.",
                                        voice.echo_cancellation,
                                        |v, on| v.echo_cancellation = on,
                                        p,
                                        cx,
                                    ))
                                    .child(self.voice_switch(
                                        "voice-noise",
                                        "Réduction de bruit",
                                        "Débruitage neuronal : clavier, ventilation, rue. À couper pour partager de la musique.",
                                        voice.noise_suppression,
                                        |v, on| v.noise_suppression = on,
                                        p,
                                        cx,
                                    ))
                                    .child(self.voice_switch(
                                        "voice-gain",
                                        "Gain automatique",
                                        "Garde votre voix à un niveau constant, que vous parliez près ou loin du micro.",
                                        voice.auto_gain,
                                        |v, on| v.auto_gain = on,
                                        p,
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.muted_fg)
                                            .child("S'applique aussi à l'appel en cours."),
                                    ),
                            ),
                    )
                    .footer(self.footer(Some(("Enregistrer", false)), cx))
            }
            Modal::ContactInfo(id) => {
                let id = *id;
                let c = self.contacts.get(&id).cloned();
                let safety = c
                    .as_ref()
                    .map(|c| c.safety_number.clone())
                    .unwrap_or_default();
                let blocks: Vec<String> = safety.split_whitespace().map(str::to_string).collect();
                let name = self.name_of(&id);
                dialog
                    .title(
                        h_flex()
                            .gap_3()
                            .child(avatar(&name, 32.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone())),
                    )
                    .child(
                        v_flex()
                            .gap_4()
                            .children(c.as_ref().and_then(|c| c.announced_name.clone()).map(|n| {
                                div().text_sm().text_color(p.muted_fg).child(format!("Se présente comme « {n} »"))
                            }))
                            .child(field("Identifiant", mono_box(identity_to_string(&id), p), p))
                            .child(field(
                                "Numéro de sécurité",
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
                                    .child(div().flex_1().child(
                                        "Comparez ce numéro avec votre contact, de vive voix ou en personne. \
                                         S'il est identique des deux côtés, personne ne s'interpose.",
                                    )),
                            ),
                    )
                    .footer(
                        self.footer(None, cx).child(
                            Button::new("remove-contact")
                                .label("Supprimer le contact")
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
                    return dialog.title("Groupe");
                };
                let is_admin = group.admin == self.me;
                let mut footer = self.footer(None, cx);
                if is_admin {
                    footer = footer
                        .child(
                            Button::new("add-channel")
                                .label("Nouveau salon")
                                .icon(I::Hash)
                                .outline()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.open_modal(ModalKind::AddChannel(g), window, cx)
                                })),
                        )
                        .child(
                            Button::new("add-members")
                                .label("Ajouter")
                                .icon(I::UserPlus)
                                .primary()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.open_modal(ModalKind::AddMembers(g), window, cx)
                                })),
                        );
                }
                footer = footer.child(
                    Button::new("leave-group")
                        .label("Quitter")
                        .icon(I::LogOut)
                        .danger()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.client.send(Command::LeaveGroup(g));
                            this.close_modal(window, cx);
                        })),
                );
                dialog
                    .title(group.name.clone())
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().text_color(p.muted_fg).child(format!(
                                "{} membres · {} salons",
                                group.members.len(),
                                group.channels.len()
                            )))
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
                                            .child(avatar(&name, 28.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_sm()
                                                    .child(name),
                                            )
                                            .when(m == group.admin, |d| {
                                                d.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.muted_fg)
                                                        .child("Administrateur"),
                                                )
                                            })
                                            .when(is_admin && m != self.me, |d| {
                                                d.child(
                                                    Button::new(("kick", i))
                                                        .icon(I::UserMinus)
                                                        .ghost()
                                                        .small()
                                                        .tooltip("Retirer du groupe")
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
                        .child("Aucun contact disponible."),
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
                    .child(avatar(&c.name, 24.))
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
            .child(
                v_flex()
                    .id("nav")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_2()
                    .child(self.render_dm_section(p, cx))
                    .child(self.render_group_section(p, cx)),
            )
            .children(self.call.is_some().then(|| self.render_call_panel(p, cx)))
            .child(self.render_user_panel(p, cx))
    }

    fn render_dm_section(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let mut contacts: Vec<ContactView> = self.contacts.values().cloned().collect();
        let last = |c: &ContactView| {
            self.history
                .get(&ConvId::Direct(c.id))
                .and_then(|h| h.last())
                .map(|m| m.ts)
                .unwrap_or(0)
        };
        contacts.sort_by(|a, b| last(b).cmp(&last(a)).then_with(|| a.name.cmp(&b.name)));
        let current = self.current;
        v_flex()
            .child(
                section("Messages directs", p).child(
                    Button::new("add-contact")
                        .icon(I::Plus)
                        .ghost()
                        .xsmall()
                        .tooltip_with_action("Ajouter un contact", &AddContact, Some("HearthApp"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_modal(ModalKind::AddContact, window, cx)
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
                        .child("Aucun contact pour l'instant."),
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
                .child(avatar(&c.name, 22.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(c.unread > 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(c.name.clone()),
                )
                .when(!c.accepted, |d| d.child(dot(p.warning, 7.)))
                .when(c.unread > 0, |d| d.child(count_pill(c.unread, p)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.select(Some(ConvId::Direct(id)), None, window, cx);
                }))
            }))
    }

    fn render_group_section(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let groups: Vec<GroupView> = self.groups.values().cloned().collect();
        let mut col = v_flex().child(
            section("Groupes", p).child(
                Button::new("add-group")
                    .icon(I::Plus)
                    .ghost()
                    .xsmall()
                    .tooltip_with_action("Nouveau groupe", &NewGroup, Some("HearthApp"))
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
                    .child("Aucun groupe."),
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(group.name.clone()),
                    )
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
                            .child(div().flex_1().child("Vocal"))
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
                                .child(voice_avatar(&name, 18., speaking, p))
                                .child(div().truncate().child(name))
                        })),
                )
            })
    }

    fn render_call_panel(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let call = self.call.clone().unwrap();
        let title = match &call.conv {
            ConvId::Group(_) => format!("{} · Vocal", self.conv_title(&call.conv)),
            ConvId::Direct(_) => self.conv_title(&call.conv),
        };
        let (status, color) = match call.phase {
            CallPhase::Outgoing => ("Appel…", p.warning),
            CallPhase::Active if call.participants.is_empty() => ("En attente", p.warning),
            CallPhase::Active => ("Connecté", p.success),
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
                            QualityGrade::Good => (I::SignalHigh, p.success, "bonne"),
                            QualityGrade::Fair => (I::SignalMedium, p.warning, "moyenne"),
                            QualityGrade::Poor => (I::SignalLow, p.danger, "mauvaise"),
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
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .children(call.participants.iter().map(|m| {
                            let name = self.name_of(m);
                            voice_avatar(&name, 24., self.level_of(m) > SPEAKING, p)
                        })),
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
                            .tooltip(if muted {
                                "Réactiver le micro"
                            } else {
                                "Couper le micro"
                            })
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
                            .tooltip(if deafened {
                                "Réactiver le son"
                            } else {
                                "Couper le son"
                            })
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
                        Button::new("hangup")
                            .icon(I::PhoneOff)
                            .small()
                            .flex_1()
                            .danger()
                            .tooltip("Raccrocher")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                this.client.send(Command::LeaveCall)
                            })),
                    ),
            )
    }

    fn render_user_panel(&mut self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let (color, status) = match &self.conn {
            ConnState::Connected { rtt_ms, tcp: false } => {
                (p.success, format!("En ligne · {rtt_ms} ms"))
            }
            // UDP blocked: it works, but say why calls may lag
            ConnState::Connected { rtt_ms, tcp: true } => {
                (p.success, format!("En ligne · {rtt_ms} ms · TCP"))
            }
            ConnState::Connecting { .. } => (p.warning, "Connexion…".to_string()),
            ConnState::Offline { retry_in_ms, .. } => (
                p.danger,
                format!(
                    "Hors ligne · nouvel essai dans {} s",
                    retry_in_ms.div_ceil(1000)
                ),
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
                    .child(voice_avatar(&name, 30., speaking, p))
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
            .children(matches!(self.conn, ConnState::Offline { .. }).then(|| {
                Button::new("reconnect")
                    .icon(I::RefreshCw)
                    .ghost()
                    .small()
                    .tooltip("Se reconnecter")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.client.reconnect_now()))
            }))
            .child(
                Button::new("copy-id")
                    .icon(I::Copy)
                    .ghost()
                    .small()
                    .tooltip("Copier mon identifiant")
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.copy_id(window, cx)),
                    ),
            )
            .child(
                Button::new("settings")
                    .icon(I::Settings)
                    .ghost()
                    .small()
                    .tooltip_with_action("Réglages", &OpenSettings, Some("HearthApp"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_modal(ModalKind::Settings, window, cx)
                    })),
            )
    }

    fn render_message(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = Pal::of(cx);
        let Some(m) = self.visible.get(ix) else {
            return div().into_any_element();
        };
        let prev = ix.checked_sub(1).and_then(|i| self.visible.get(i));
        let grouped =
            prev.is_some_and(|q| q.from == m.from && m.ts.saturating_sub(q.ts) < 5 * 60_000);
        let pending = m.status == MessageStatus::Pending;
        let hover = p.muted.opacity(0.45);
        let body = h_flex()
            .items_start()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(if pending { p.muted_fg } else { p.fg })
                    .child(m.body.clone()),
            )
            .when(pending, |d| {
                d.child(div().pt_1().child(icon(I::Clock, 12., p.muted_fg)))
            });
        let row = h_flex()
            .w_full()
            .items_start()
            .gap_3()
            .px_5()
            .hover(move |s| s.bg(hover));
        if grouped {
            row.py_0p5()
                .child(div().w(px(32.)).flex_none())
                .child(div().flex_1().min_w_0().child(body))
                .into_any_element()
        } else {
            let name = self.name_of(&m.from);
            row.pt_3()
                .pb_0p5()
                .child(div().pt_0p5().child(avatar(&name, 32.)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.fg)
                                        .child(name),
                                )
                                .child(
                                    div().text_xs().text_color(p.muted_fg).child(fmt_time(m.ts)),
                                ),
                        )
                        .child(body),
                )
                .into_any_element()
        }
    }

    fn render_main(&mut self, p: Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(conv) = self.current else {
            return self.render_welcome(p, cx).into_any_element();
        };
        let offline = !matches!(self.conn, ConnState::Connected { .. });
        let header = match conv {
            ConvId::Direct(peer) => {
                let name = self.name_of(&peer);
                let pending = self.contacts.get(&peer).is_some_and(|c| !c.accepted);
                h_flex()
                    .gap_3()
                    .child(avatar(&name, 28.))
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
                                    .child(if pending {
                                        "Demande de contact · répondez pour l'accepter"
                                    } else {
                                        "Chiffré de bout en bout"
                                    }),
                            ),
                    )
                    .child(
                        Button::new("call")
                            .icon(I::Phone)
                            .ghost()
                            .tooltip("Appel vocal")
                            .disabled(self.call.is_some())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.client.send(Command::StartCall(peer))
                            })),
                    )
                    .child(
                        Button::new("info")
                            .icon(I::Info)
                            .ghost()
                            .tooltip_with_action(
                                "Détails et vérification",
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
                                    .child(format!("{group_name} · chiffré de bout en bout")),
                            ),
                    )
                    .when(!in_voice, |d| {
                        d.child(
                            Button::new("join-voice")
                                .icon(I::Headphones)
                                .label("Rejoindre le vocal")
                                .ghost()
                                .small()
                                .disabled(self.call.is_some())
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                    this.client.send(Command::JoinVoice(g))
                                })),
                        )
                    })
                    .child(
                        Button::new("group-info")
                            .icon(I::Users)
                            .ghost()
                            .tooltip_with_action(
                                "Membres et réglages",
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
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(p.bg)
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
                        .child(
                            "Hors ligne : vos messages partiront automatiquement à la reconnexion.",
                        ),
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
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .py_0p5()
                                .child(Textarea::new(&self.composer).appearance(false)),
                        )
                        .child(
                            Button::new("send")
                                .icon(I::SendHorizontal)
                                .primary()
                                .small()
                                .tooltip("Envoyer (Entrée) · nouvelle ligne : Maj+Entrée")
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.send_composer(window, cx)
                                })),
                        ),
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
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(p.fg).child("Bienvenue sur Hearth"))
                            .child(div().text_sm().text_color(p.muted_fg).child(
                                "Pas de compte, pas d'e-mail : votre identité est une clé générée sur cet appareil. \
                                 Messages, salons et appels sont chiffrés de bout en bout.",
                            )),
                    )
                    .child(field(
                        "Votre identifiant",
                        h_flex().gap_2().child(mono_box(self.me_str.clone(), p).flex_1().min_w_0().truncate()).child(
                            Button::new("copy-me")
                                .icon(I::Copy)
                                .outline()
                                .tooltip("Copier")
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.copy_id(window, cx))),
                        ),
                        p,
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("add-first").icon(I::UserPlus).label("Ajouter un contact").primary().on_click(
                                cx.listener(|this, _: &ClickEvent, window, cx| this.open_modal(ModalKind::AddContact, window, cx)),
                            ))
                            .child(Button::new("group-first").icon(I::Users).label("Créer un groupe").outline().on_click(
                                cx.listener(|this, _: &ClickEvent, window, cx| this.open_modal(ModalKind::CreateGroup, window, cx)),
                            )),
                    ),
            )
    }

    fn render_incoming(&mut self, p: Pal, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (room, from) = *self.incoming.last()?;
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
                        .child(voice_avatar(&name, 36., true, p))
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
                                        .child("Appel entrant"),
                                ),
                        )
                        .child(
                            Button::new("decline")
                                .icon(I::PhoneOff)
                                .danger()
                                .tooltip("Refuser")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.client.send(Command::DeclineCall(room));
                                    this.incoming.retain(|(r, _)| *r != room);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("accept")
                                .icon(I::Phone)
                                .success()
                                .tooltip("Répondre")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.client.send(Command::AcceptCall(room));
                                    this.incoming.retain(|(r, _)| *r != room);
                                    cx.notify();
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
        h_flex()
            .key_context("HearthApp")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_modal(ModalKind::Settings, window, cx)
            }))
            .on_action(cx.listener(|this, _: &AddContact, window, cx| {
                this.open_modal(ModalKind::AddContact, window, cx)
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
            .child(self.render_main(p, window, cx))
            .children(incoming)
    }
}

/// Tooltip of the call quality indicator.
fn quality_details(q: &CallQuality, label: &str) -> Vec<String> {
    let mut lines = vec![
        format!("Qualité {label}"),
        format!(
            "Envoi : {} kb/s, paquets de {} ms",
            q.bitrate / 1000,
            q.packet_ms
        ),
    ];
    if let Some(rtt) = q.rtt_ms {
        lines.push(format!("Aller-retour : {rtt} ms"));
    }
    lines.push(format!(
        "Pertes reçues : {} %, audio masqué : {} %",
        q.loss_pct, q.concealed_pct
    ));
    if q.downlink_queue_ms >= 50 {
        lines.push(format!(
            "Réception encombrée : {} ms d'attente",
            q.downlink_queue_ms
        ));
    }
    if q.capped {
        lines.push("Débit réduit pour un participant à la connexion lente".into());
    }
    lines
}
