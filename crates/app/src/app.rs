//! Main window: server rail, sidebar (DMs / channels / voice), message view,
//! composer, call controls and modals. Pure view-model: every action is a
//! non-blocking command to the client core; every update arrives as an event.

use crate::input::{InputEvent, TextInput};
use crate::theme;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, ElementId, Entity, FocusHandle, Focusable, FollowMode,
    FontWeight, KeyBinding, ListAlignment, ListState, Rgba, SharedString, Stateful, Subscription, Window, actions, div,
    list, prelude::*, px, rgb,
};
use hearth_client::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

actions!(hearth, [CloseModal, Quit]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", CloseModal, None),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Nav {
    Home,
    Group(GroupId),
}

enum Modal {
    AddContact { id: Entity<TextInput>, name: Entity<TextInput>, error: Option<String> },
    CreateGroup { name: Entity<TextInput>, selected: BTreeSet<IdentityKey> },
    AddMembers { group: GroupId, selected: BTreeSet<IdentityKey> },
    AddChannel { group: GroupId, name: Entity<TextInput> },
    Profile { name: Entity<TextInput> },
    ContactInfo(IdentityKey),
    GroupInfo(GroupId),
}

struct Toast {
    id: u64,
    text: String,
    error: bool,
}

pub struct HearthApp {
    client: ClientHandle,
    me: IdentityKey,
    me_str: SharedString,
    display_name: String,
    conn: ConnState,
    contacts: BTreeMap<IdentityKey, ContactView>,
    groups: BTreeMap<GroupId, GroupView>,
    history: HashMap<ConvId, Vec<MessageView>>,
    nav: Nav,
    current: Option<ConvId>,
    channel: Option<String>,
    visible: Vec<MessageView>,
    list: ListState,
    composer: Entity<TextInput>,
    modal: Option<Modal>,
    modal_subs: Vec<Subscription>,
    call: Option<CallView>,
    incoming: Vec<(RoomId, IdentityKey)>,
    levels: HashMap<Option<IdentityKey>, f32>,
    toasts: Vec<Toast>,
    next_toast: u64,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

fn short(id: &IdentityKey) -> String {
    identity_to_string(id).chars().take(8).collect()
}

fn initials(name: &str) -> String {
    let mut s: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    if s.is_empty() {
        s = name.chars().take(2).collect();
    }
    s.to_uppercase()
}

fn fmt_time(ts: u64) -> String {
    let Ok(t) = jiff::Timestamp::from_millisecond(ts as i64) else { return String::new() };
    let tz = jiff::tz::TimeZone::system();
    let z = t.to_zoned(tz.clone());
    let today = jiff::Timestamp::now().to_zoned(tz).date();
    if z.date() == today { z.strftime("%H:%M").to_string() } else { z.strftime("%d/%m/%Y %H:%M").to_string() }
}

fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, bg: Rgba) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(bg)
        .text_color(rgb(0xffffff))
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(label.into())
}

fn icon_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()).text_color(theme::text_strong()))
        .child(label.into())
}

fn avatar(id: &IdentityKey, name: &str, size: f32, speaking: bool) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(theme::avatar(id))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(0xffffff))
        .text_size(px(size * 0.38))
        .font_weight(FontWeight::SEMIBOLD)
        .when(speaking, |d| d.border_2().border_color(theme::green()))
        .child(initials(name))
}

fn section_title(t: &str) -> Div {
    div().px_2().pt_4().pb_1().text_xs().font_weight(FontWeight::BOLD).text_color(theme::muted()).child(t.to_uppercase())
}

fn input_box(input: &Entity<TextInput>) -> Div {
    div().w_full().px_3().py_2().rounded_md().bg(theme::rail()).text_color(theme::text()).child(input.clone())
}

impl HearthApp {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| TextInput::new(cx, "Sélectionnez une conversation"));
        let sub = cx.subscribe_in(&composer, window, |this, input, ev: &InputEvent, _window, cx| {
            if let InputEvent::Submit(text) = ev {
                if let Some(conv) = this.current {
                    if !text.trim().is_empty() {
                        this.client.send(Command::SendText { conv, channel: this.channel.clone(), body: text.clone() });
                        input.update(cx, |i, cx| i.clear(cx));
                    }
                }
            }
        });
        // event pump: batches everything that is pending into one update/render
        let events = client.events.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 512 {
                    match events.try_recv() {
                        Ok(e) => batch.push(e),
                        Err(_) => break,
                    }
                }
                let alive = this.update(cx, |this, cx| {
                    for e in batch {
                        this.on_event(e, cx);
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
        Self {
            me_str: identity_to_string(&me).into(),
            me,
            client,
            display_name: String::new(),
            conn: ConnState::Connecting { attempt: 0 },
            contacts: BTreeMap::new(),
            groups: BTreeMap::new(),
            history: HashMap::new(),
            nav: Nav::Home,
            current: None,
            channel: None,
            visible: Vec::new(),
            list,
            composer,
            modal: None,
            modal_subs: Vec::new(),
            call: None,
            incoming: Vec::new(),
            levels: HashMap::new(),
            toasts: Vec::new(),
            next_toast: 0,
            focus: cx.focus_handle(),
            _subs: vec![sub],
        }
    }

    pub fn shutdown(&self) {
        self.client.send(Command::Shutdown);
    }

    // ------------------------------------------------------------- events

    fn on_event(&mut self, e: Event, cx: &mut Context<Self>) {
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
                    if let ConvId::Group(g) = conv {
                        self.nav = Nav::Group(g);
                    }
                    self.select(Some(conv), channel, cx);
                }
                if self.display_name.is_empty() {
                    self.open_modal(ModalKind::Profile, cx);
                }
            }
            Event::Connection(c) => self.conn = c,
            Event::Profile { display_name } => self.display_name = display_name,
            Event::Contact(c) => {
                self.contacts.insert(c.id, c);
            }
            Event::ContactRemoved(id) => {
                self.contacts.remove(&id);
                self.history.remove(&ConvId::Direct(id));
                if self.current == Some(ConvId::Direct(id)) {
                    self.select(None, None, cx);
                }
            }
            Event::Group(g) => {
                if let Some(ch) = &self.channel {
                    if self.current == Some(ConvId::Group(g.id)) && !g.channels.contains(ch) {
                        self.channel = g.channels.first().cloned();
                        self.rebuild_visible();
                    }
                }
                self.groups.insert(g.id, g);
            }
            Event::GroupRemoved(g) => {
                self.groups.remove(&g);
                self.history.remove(&ConvId::Group(g));
                if self.nav == Nav::Group(g) {
                    self.nav = Nav::Home;
                    self.select(None, None, cx);
                }
            }
            Event::Message(m) => {
                let is_current = self.current == Some(m.conv) && (m.channel.is_none() || m.channel == self.channel);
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
                if let Some(m) = self.history.get_mut(&conv).and_then(|h| h.iter_mut().rev().find(|m| m.id == id)) {
                    m.status = status;
                }
                if let Some((ix, m)) = self.visible.iter_mut().enumerate().rev().find(|(_, m)| m.id == id) {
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
            Event::Call(c) => {
                if c.is_none() {
                    self.levels.clear();
                }
                if let Some(cv) = &c {
                    if let Some(err) = &cv.audio_error {
                        if self.call.as_ref().is_none_or(|old| old.audio_error.as_ref() != Some(err)) {
                            self.toast(format!("Audio indisponible : {err}"), true, cx);
                        }
                    }
                }
                self.call = c;
            }
            Event::Levels(l) => {
                for (k, v) in l {
                    self.levels.insert(k, v);
                }
            }
            Event::Notice(s) => self.toast(s, false, cx),
            Event::Error(s) => self.toast(s, true, cx),
        }
    }

    fn toast(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast { id, text, error });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |this, cx| {
                this.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
    }

    // ---------------------------------------------------------- navigation

    fn name_of(&self, id: &IdentityKey) -> String {
        if *id == self.me {
            return if self.display_name.is_empty() { "Moi".into() } else { self.display_name.clone() };
        }
        self.contacts.get(id).map(|c| c.name.clone()).unwrap_or_else(|| short(id))
    }

    fn conv_title(&self, conv: &ConvId) -> String {
        match conv {
            ConvId::Direct(p) => self.name_of(p),
            ConvId::Group(g) => self.groups.get(g).map(|g| g.name.clone()).unwrap_or_default(),
        }
    }

    fn rebuild_visible(&mut self) {
        self.visible = match self.current {
            Some(conv) => self
                .history
                .get(&conv)
                .map(|h| h.iter().filter(|m| m.channel.is_none() || m.channel == self.channel).cloned().collect())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        self.list.reset(self.visible.len());
        self.list.scroll_to_end();
    }

    fn select(&mut self, conv: Option<ConvId>, channel: Option<String>, cx: &mut Context<Self>) {
        self.current = conv;
        self.channel = channel;
        self.rebuild_visible();
        let placeholder = match (&conv, &self.channel) {
            (Some(ConvId::Direct(p)), _) => format!("Envoyer un message à @{}", self.name_of(p)),
            (Some(ConvId::Group(_)), Some(ch)) => format!("Envoyer un message dans #{ch}"),
            _ => "Sélectionnez une conversation".into(),
        };
        self.composer.update(cx, |i, cx| i.set_placeholder(placeholder, cx));
        if let Some(c) = conv {
            self.client.send(Command::MarkRead(c));
        }
        cx.notify();
    }

    fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.composer.focus_handle(cx), cx);
    }

    // -------------------------------------------------------------- modals

    fn open_modal(&mut self, kind: ModalKind, cx: &mut Context<Self>) {
        self.modal_subs.clear();
        let modal = match kind {
            ModalKind::AddContact => {
                let id = cx.new(|cx| TextInput::new(cx, "Identifiant (ex. 7Hq3…)"));
                let name = cx.new(|cx| TextInput::new(cx, "Nom à afficher"));
                self.modal_subs.push(cx.subscribe(&id, |this, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Submit(_)) {
                        this.submit_modal(cx)
                    }
                }));
                self.modal_subs.push(cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Submit(_)) {
                        this.submit_modal(cx)
                    }
                }));
                Modal::AddContact { id, name, error: None }
            }
            ModalKind::CreateGroup => {
                let name = cx.new(|cx| TextInput::new(cx, "Nom du groupe"));
                self.modal_subs.push(cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Submit(_)) {
                        this.submit_modal(cx)
                    }
                }));
                Modal::CreateGroup { name, selected: BTreeSet::new() }
            }
            ModalKind::AddMembers(group) => Modal::AddMembers { group, selected: BTreeSet::new() },
            ModalKind::AddChannel(group) => {
                let name = cx.new(|cx| TextInput::new(cx, "nouveau-salon"));
                self.modal_subs.push(cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Submit(_)) {
                        this.submit_modal(cx)
                    }
                }));
                Modal::AddChannel { group, name }
            }
            ModalKind::Profile => {
                let current = self.display_name.clone();
                let name = cx.new(|cx| {
                    let mut i = TextInput::new(cx, "Votre nom (visible par vos contacts)");
                    i.set_text(current, cx);
                    i
                });
                self.modal_subs.push(cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Submit(_)) {
                        this.submit_modal(cx)
                    }
                }));
                Modal::Profile { name }
            }
            ModalKind::ContactInfo(id) => Modal::ContactInfo(id),
            ModalKind::GroupInfo(g) => Modal::GroupInfo(g),
        };
        self.modal = Some(modal);
        cx.notify();
    }

    fn close_modal(&mut self, _: &CloseModal, window: &mut Window, cx: &mut Context<Self>) {
        self.modal = None;
        self.modal_subs.clear();
        self.focus_composer(window, cx);
        cx.notify();
    }

    fn submit_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else { return };
        let close = match modal {
            Modal::AddContact { id, name, error } => {
                let raw = id.read(cx).text();
                match parse_identity(&raw) {
                    Some(pk) if pk == self.me => {
                        *error = Some("C'est votre propre identifiant.".into());
                        false
                    }
                    Some(pk) => {
                        let n = name.read(cx).text();
                        self.client.send(Command::AddContact { id: pk, name: n });
                        self.nav = Nav::Home;
                        self.select(Some(ConvId::Direct(pk)), None, cx);
                        true
                    }
                    None => {
                        *error = Some("Identifiant invalide.".into());
                        false
                    }
                }
            }
            Modal::CreateGroup { name, selected } => {
                let n = name.read(cx).text();
                self.client.send(Command::CreateGroup { name: n, members: selected.iter().copied().collect() });
                true
            }
            Modal::AddMembers { group, selected } => {
                if !selected.is_empty() {
                    self.client.send(Command::AddGroupMembers { group: *group, members: selected.iter().copied().collect() });
                }
                true
            }
            Modal::AddChannel { group, name } => {
                self.client.send(Command::AddChannel { group: *group, name: name.read(cx).text() });
                true
            }
            Modal::Profile { name } => {
                let n = name.read(cx).text();
                if n.trim().is_empty() {
                    false
                } else {
                    self.client.send(Command::SetDisplayName(n));
                    true
                }
            }
            Modal::ContactInfo(_) | Modal::GroupInfo(_) => true,
        };
        if close {
            self.modal = None;
            self.modal_subs.clear();
        }
        cx.notify();
    }

    // -------------------------------------------------------------- render

    fn render_rail(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let home_selected = self.nav == Nav::Home;
        let dm_unread: u32 = self.contacts.values().map(|c| c.unread).sum();
        let groups: Vec<GroupView> = self.groups.values().cloned().collect();
        div()
            .id("rail")
            .w(px(72.))
            .h_full()
            .flex_none()
            .bg(theme::rail())
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .py_3()
            .overflow_y_scroll()
            .child(
                rail_item("home", "DM".into(), theme::accent(), home_selected, dm_unread).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.nav = Nav::Home;
                        this.select(None, None, cx);
                        this.focus_composer(window, cx);
                    },
                )),
            )
            .child(div().w(px(32.)).h(px(2.)).rounded_full().bg(theme::input_bg()))
            .children(groups.into_iter().map(|g| {
                let id = g.id;
                let first_channel = g.channels.first().cloned();
                rail_item(
                    ElementId::Name(format!("g-{}", hex(&id)).into()),
                    initials(&g.name),
                    theme::sidebar(),
                    self.nav == Nav::Group(id),
                    g.unread,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.nav = Nav::Group(id);
                    this.select(Some(ConvId::Group(id)), first_channel.clone(), cx);
                    this.focus_composer(window, cx);
                }))
            }))
            .child(
                rail_item("add-group", "+".into(), theme::sidebar(), false, 0)
                    .text_color(theme::green())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_modal(ModalKind::CreateGroup, cx))),
            )
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let body: AnyElement = match self.nav {
            Nav::Home => self.render_dm_list(cx).into_any_element(),
            Nav::Group(g) => self.render_channels(g, cx).into_any_element(),
        };
        div()
            .w(px(248.))
            .h_full()
            .flex_none()
            .bg(theme::sidebar())
            .flex()
            .flex_col()
            .child(body)
            .children(self.call.is_some().then(|| self.render_call_panel(cx)))
            .child(self.render_user_panel(cx))
    }

    fn render_dm_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut contacts: Vec<ContactView> = self.contacts.values().cloned().collect();
        let last = |c: &ContactView| self.history.get(&ConvId::Direct(c.id)).and_then(|h| h.last()).map(|m| m.ts).unwrap_or(0);
        contacts.sort_by(|a, b| last(b).cmp(&last(a)).then_with(|| a.name.cmp(&b.name)));
        let current = self.current;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .child(
                div()
                    .h(px(48.))
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme::border())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_strong())
                    .child("Messages privés")
                    .child(
                        icon_button("add-contact", "+")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_modal(ModalKind::AddContact, cx))),
                    ),
            )
            .child(
                div()
                    .id("dm-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_2()
                    .py_2()
                    .when(contacts.is_empty(), |d| {
                        d.child(div().p_3().text_sm().text_color(theme::muted()).child(
                            "Aucun contact. Ajoutez-en un avec « + » en collant son identifiant.",
                        ))
                    })
                    .children(contacts.into_iter().map(|c| {
                        let id = c.id;
                        let selected = current == Some(ConvId::Direct(id));
                        div()
                            .id(ElementId::Name(format!("c-{}", hex(&id)).into()))
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_2()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .when(selected, |d| d.bg(theme::active()).text_color(theme::text_strong()))
                            .when(!selected, |d| d.text_color(theme::muted()))
                            .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                            .child(avatar(&id, &c.name, 32., false))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().when(c.unread > 0, |d| d.font_weight(FontWeight::BOLD).text_color(theme::text_strong())).child(c.name.clone()))
                                    .when(!c.accepted, |d| d.child(div().text_xs().text_color(theme::yellow()).child("Demande de contact"))),
                            )
                            .when(c.unread > 0, |d| d.child(badge(c.unread)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.select(Some(ConvId::Direct(id)), None, cx);
                                this.focus_composer(window, cx);
                            }))
                    })),
            )
    }

    fn render_channels(&mut self, g: GroupId, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(group) = self.groups.get(&g).cloned() else { return div().flex_1() };
        let is_admin = group.admin == self.me;
        let in_voice = self.call.as_ref().is_some_and(|c| c.conv == ConvId::Group(g));
        let channel = self.channel.clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .child(
                div()
                    .id("group-header")
                    .h(px(48.))
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme::border())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::hover()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_strong())
                    .child(div().truncate().child(group.name.clone()))
                    .child(div().text_color(theme::muted()).child("⚙"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_modal(ModalKind::GroupInfo(g), cx))),
            )
            .child(
                div()
                    .id("channels")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(section_title("Salons textuels"))
                            .when(is_admin, |d| {
                                d.child(icon_button("add-channel", "+").on_click(
                                    cx.listener(move |this, _: &ClickEvent, _, cx| this.open_modal(ModalKind::AddChannel(g), cx)),
                                ))
                            }),
                    )
                    .children(group.channels.iter().enumerate().map(|(i, ch)| {
                        let selected = channel.as_ref() == Some(ch);
                        let ch2 = ch.clone();
                        div()
                            .id(("ch", i))
                            .flex()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .when(selected, |d| d.bg(theme::active()).text_color(theme::text_strong()))
                            .when(!selected, |d| d.text_color(theme::muted()))
                            .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                            .child(div().text_color(theme::muted()).child("#"))
                            .child(div().truncate().child(ch.clone()))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.select(Some(ConvId::Group(g)), Some(ch2.clone()), cx);
                                this.focus_composer(window, cx);
                            }))
                    }))
                    .child(section_title("Salon vocal"))
                    .child(
                        div()
                            .id("voice")
                            .flex()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .when(in_voice, |d| d.bg(theme::active()).text_color(theme::text_strong()))
                            .when(!in_voice, |d| d.text_color(theme::muted()))
                            .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                            .child("♫")
                            .child("Vocal")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.client.send(Command::JoinVoice(g)))),
                    )
                    .children(group.voice.iter().map(|m| {
                        let speaking = self.level_of(m) > 0.08;
                        let name = self.name_of(m);
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pl_6()
                            .py_0p5()
                            .text_sm()
                            .text_color(if speaking { theme::text_strong() } else { theme::muted() })
                            .child(avatar(m, &name, 22., speaking))
                            .child(name)
                    })),
            )
    }

    fn level_of(&self, id: &IdentityKey) -> f32 {
        if *id == self.me { self.levels.get(&None) } else { self.levels.get(&Some(*id)) }.copied().unwrap_or(0.0)
    }

    fn render_call_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let call = self.call.clone().unwrap();
        let title = self.conv_title(&call.conv);
        let status = match call.phase {
            CallPhase::Outgoing => ("Appel en cours…", theme::yellow()),
            CallPhase::Active if call.participants.is_empty() => ("En attente des participants", theme::yellow()),
            CallPhase::Active => ("Vocal connecté · chiffré E2E", theme::green()),
        };
        div()
            .flex_none()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(status.1).child(status.0))
                            .child(div().text_xs().text_color(theme::muted()).truncate().child(title)),
                    )
                    .child(
                        icon_button("hangup", "✕")
                            .text_color(theme::red())
                            .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.client.send(Command::LeaveCall))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(call.participants.iter().map(|p| {
                        let name = self.name_of(p);
                        avatar(p, &name, 28., self.level_of(p) > 0.08)
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("mute", if call.muted { "Réactiver micro" } else { "Couper micro" }, if call.muted { theme::red() } else { theme::input_bg() })
                            .flex_1()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.client.send(Command::SetMuted(!call.muted)))),
                    )
                    .child(
                        button("deafen", if call.deafened { "Son coupé" } else { "Son" }, if call.deafened { theme::red() } else { theme::input_bg() })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.client.send(Command::SetDeafened(!call.deafened))
                            })),
                    ),
            )
    }

    fn render_user_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (dot, status) = match &self.conn {
            ConnState::Connected { rtt_ms } => (theme::green(), format!("En ligne · {rtt_ms} ms")),
            ConnState::Connecting { .. } => (theme::yellow(), "Connexion…".to_string()),
            ConnState::Offline { retry_in_ms, .. } => (theme::red(), format!("Hors ligne · nouvel essai {}s", retry_in_ms.div_ceil(1000))),
        };
        let name = self.name_of(&self.me);
        let me = self.me;
        div()
            .h(px(56.))
            .flex_none()
            .px_2()
            .bg(theme::panel())
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .relative()
                    .child(avatar(&me, &name, 32., self.level_of(&me) > 0.08))
                    .child(div().absolute().bottom_0().right_0().size(px(10.)).rounded_full().bg(dot).border_2().border_color(theme::panel())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_strong()).truncate().child(name))
                    .child(div().text_xs().text_color(theme::muted()).truncate().child(status)),
            )
            .child(icon_button("copy-id", "ID").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.me_str.to_string()));
                this.toast("Identifiant copié.".into(), false, cx);
            })))
            .child(icon_button("settings", "⚙").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_modal(ModalKind::Profile, cx))))
            .children(matches!(self.conn, ConnState::Offline { .. }).then(|| {
                icon_button("reconnect", "↻").on_click(cx.listener(|this, _: &ClickEvent, _, _| this.client.reconnect_now()))
            }))
    }

    fn render_message(&mut self, ix: usize, _cx: &mut Context<Self>) -> AnyElement {
        let Some(m) = self.visible.get(ix) else { return div().into_any_element() };
        let prev = ix.checked_sub(1).and_then(|i| self.visible.get(i));
        let grouped = prev.is_some_and(|p| p.from == m.from && m.ts.saturating_sub(p.ts) < 5 * 60_000);
        let body_color = match m.status {
            MessageStatus::Pending => theme::muted(),
            _ => theme::text(),
        };
        let body = div().text_color(body_color).child(m.body.clone());
        if grouped {
            div()
                .w_full()
                .pl(px(72.))
                .pr_4()
                .py_0p5()
                .hover(|s| s.bg(theme::panel()))
                .child(body)
                .into_any_element()
        } else {
            let name = self.name_of(&m.from);
            div()
                .w_full()
                .flex()
                .gap_4()
                .px_4()
                .pt_4()
                .pb_0p5()
                .hover(|s| s.bg(theme::panel()))
                .child(avatar(&m.from, &name, 40., false))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::avatar(&m.from)).child(name))
                                .child(div().text_xs().text_color(theme::muted()).child(fmt_time(m.ts)))
                                .when(m.status == MessageStatus::Pending, |d| {
                                    d.child(div().text_xs().text_color(theme::yellow()).child("en attente"))
                                }),
                        )
                        .child(body),
                )
                .into_any_element()
        }
    }

    fn render_main(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(conv) = self.current else { return self.render_welcome(cx).into_any_element() };
        let (title, prefix) = match (&conv, &self.channel) {
            (ConvId::Direct(p), _) => (self.name_of(p), "@"),
            (ConvId::Group(_), Some(ch)) => (ch.clone(), "#"),
            (ConvId::Group(g), None) => (self.groups.get(g).map(|g| g.name.clone()).unwrap_or_default(), "#"),
        };
        let offline = !matches!(self.conn, ConnState::Connected { .. });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::main_bg())
            .child(
                div()
                    .h(px(48.))
                    .flex_none()
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(div().text_color(theme::muted()).text_lg().child(prefix))
                    .child(div().flex_1().truncate().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_strong()).child(title))
                    .child(div().text_xs().text_color(theme::green()).child("🔒 chiffré de bout en bout"))
                    .when_some(match conv { ConvId::Direct(p) => Some(p), _ => None }, |d, p| {
                        d.child(icon_button("call", "☎").on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                            this.client.send(Command::StartCall(p))
                        })))
                        .child(icon_button("info", "ⓘ").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.open_modal(ModalKind::ContactInfo(p), cx)
                        })))
                    }),
            )
            .when(offline, |d| {
                d.child(
                    div()
                        .px_4()
                        .py_1()
                        .bg(theme::yellow())
                        .text_color(rgb(0x1e1f22))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Hors ligne — les messages seront envoyés automatiquement à la reconnexion."),
                )
            })
            .child(
                list(self.list.clone(), cx.processor(|this, ix: usize, _w, cx| this.render_message(ix, cx)))
                    .flex_1()
                    .w_full()
                    .pb_2(),
            )
            .child(
                div().flex_none().px_4().pb_6().child(
                    div().px_4().py_3().rounded_lg().bg(theme::input_bg()).text_color(theme::text()).child(self.composer.clone()),
                ),
            )
            .into_any_element()
    }

    fn render_welcome(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .h_full()
            .bg(theme::main_bg())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .p_8()
            .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(theme::text_strong()).child("Bienvenue sur Hearth"))
            .child(
                div()
                    .max_w(px(560.))
                    .text_center()
                    .text_color(theme::muted())
                    .child("Aucun compte : votre identité est une clé générée sur cet appareil. Partagez cet identifiant avec vos contacts pour qu'ils puissent vous écrire.")
            )
            .child(
                div()
                    .px_4()
                    .py_3()
                    .rounded_lg()
                    .bg(theme::rail())
                    .text_color(theme::text_strong())
                    .font_family("monospace")
                    .child(self.me_str.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("copy-me", "Copier mon identifiant", theme::accent()).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(this.me_str.to_string()));
                            this.toast("Identifiant copié.".into(), false, cx);
                        },
                    )))
                    .child(button("add-first", "Ajouter un contact", theme::green()).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| this.open_modal(ModalKind::AddContact, cx),
                    ))),
            )
    }

    fn render_modal(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.modal.as_ref()?;
        let (title, content, primary): (String, AnyElement, Option<&'static str>) = match modal {
            Modal::AddContact { id, name, error } => (
                "Ajouter un contact".into(),
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(field_label("Identifiant du contact"))
                    .child(input_box(id))
                    .child(field_label("Nom (local, visible par vous seul)"))
                    .child(input_box(name))
                    .children(error.clone().map(|e| div().text_sm().text_color(theme::red()).child(e)))
                    .into_any_element(),
                Some("Ajouter"),
            ),
            Modal::CreateGroup { name, selected } => {
                let selected = selected.clone();
                (
                    "Créer un groupe".into(),
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(field_label("Nom"))
                        .child(input_box(name))
                        .child(field_label("Membres"))
                        .child(self.render_contact_picker(&selected, &BTreeSet::new(), cx))
                        .into_any_element(),
                    Some("Créer"),
                )
            }
            Modal::AddMembers { group, selected } => {
                let selected = selected.clone();
                let existing: BTreeSet<IdentityKey> =
                    self.groups.get(group).map(|g| g.members.iter().copied().collect()).unwrap_or_default();
                (
                    "Ajouter des membres".into(),
                    self.render_contact_picker(&selected, &existing, cx).into_any_element(),
                    Some("Ajouter"),
                )
            }
            Modal::AddChannel { name, .. } => (
                "Nouveau salon textuel".into(),
                div().flex().flex_col().gap_3().child(field_label("Nom du salon")).child(input_box(name)).into_any_element(),
                Some("Créer"),
            ),
            Modal::Profile { name } => (
                "Profil".into(),
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(field_label("Nom affiché"))
                    .child(input_box(name))
                    .child(field_label("Votre identifiant (à partager)"))
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(theme::rail())
                            .text_sm()
                            .font_family("monospace")
                            .text_color(theme::text_strong())
                            .child(self.me_str.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child("Aucun compte, aucun e-mail : votre clé privée ne quitte jamais cet appareil."),
                    )
                    .into_any_element(),
                Some("Enregistrer"),
            ),
            Modal::ContactInfo(id) => {
                let id = *id;
                let c = self.contacts.get(&id).cloned();
                let safety = c.as_ref().map(|c| c.safety_number.clone()).unwrap_or_default();
                let groups: Vec<String> = safety.split(' ').collect::<Vec<_>>().chunks(4).map(|c| c.join("  ")).collect();
                (
                    self.name_of(&id),
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .children(c.as_ref().and_then(|c| c.announced_name.clone()).map(|n| {
                            div().text_sm().text_color(theme::muted()).child(format!("Se présente comme « {n} »"))
                        }))
                        .child(field_label("Identifiant"))
                        .child(div().text_xs().font_family("monospace").text_color(theme::text()).child(identity_to_string(&id)))
                        .child(field_label("Numéro de sécurité"))
                        .child(
                            div()
                                .p_3()
                                .rounded_md()
                                .bg(theme::rail())
                                .font_family("monospace")
                                .text_color(theme::text_strong())
                                .flex()
                                .flex_col()
                                .items_center()
                                .children(groups.into_iter().map(|g| div().child(g))),
                        )
                        .child(div().text_xs().text_color(theme::muted()).child(
                            "Comparez ce numéro de vive voix avec votre contact : s'il est identique des deux côtés, personne ne s'interpose.",
                        ))
                        .child(
                            div().flex().gap_2().child(
                                button("remove-contact", "Supprimer le contact", theme::red()).on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.client.send(Command::RemoveContact(id));
                                        this.modal = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                        )
                        .into_any_element(),
                    None,
                )
            }
            Modal::GroupInfo(g) => {
                let g = *g;
                let Some(group) = self.groups.get(&g).cloned() else { return None };
                let is_admin = group.admin == self.me;
                (
                    group.name.clone(),
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(field_label(&format!("Membres — {}", group.members.len())))
                        .child(
                            div().id("members").max_h(px(280.)).overflow_y_scroll().flex().flex_col().gap_1().children(
                                group.members.iter().enumerate().map(|(i, m)| {
                                    let m = *m;
                                    let name = self.name_of(&m);
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(avatar(&m, &name, 28., false))
                                        .child(div().flex_1().truncate().text_color(theme::text()).child(name))
                                        .when(m == group.admin, |d| d.child(div().text_xs().text_color(theme::yellow()).child("admin")))
                                        .when(is_admin && m != self.me, |d| {
                                            d.child(icon_button(("kick", i), "✕").on_click(cx.listener(
                                                move |this, _: &ClickEvent, _, _| {
                                                    this.client.send(Command::RemoveGroupMember { group: g, member: m })
                                                },
                                            )))
                                        })
                                }),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .pt_2()
                                .when(is_admin, |d| {
                                    d.child(button("add-members", "Ajouter des membres", theme::accent()).on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| this.open_modal(ModalKind::AddMembers(g), cx),
                                    )))
                                })
                                .child(button("leave-group", "Quitter le groupe", theme::red()).on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.client.send(Command::LeaveGroup(g));
                                        this.modal = None;
                                        cx.notify();
                                    },
                                ))),
                        )
                        .into_any_element(),
                    None,
                )
            }
        };
        Some(
            div()
                .id("overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(theme::overlay())
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|_, _: &ClickEvent, _, _| {}))
                .child(
                    div()
                        .id("modal")
                        .w(px(460.))
                        .max_h(px(640.))
                        .rounded_lg()
                        .bg(theme::main_bg())
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .px_5()
                                .pt_5()
                                .pb_3()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(div().text_xl().font_weight(FontWeight::BOLD).text_color(theme::text_strong()).child(title))
                                .child(icon_button("close-modal", "✕").on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.close_modal(&CloseModal, window, cx)
                                }))),
                        )
                        .child(div().px_5().pb_4().child(content))
                        .children(primary.map(|label| {
                            div()
                                .px_5()
                                .py_3()
                                .rounded_b_lg()
                                .bg(theme::sidebar())
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(button("cancel", "Annuler", theme::input_bg()).on_click(cx.listener(
                                    |this, _: &ClickEvent, window, cx| this.close_modal(&CloseModal, window, cx),
                                )))
                                .child(button("primary", label, theme::accent()).on_click(cx.listener(
                                    |this, _: &ClickEvent, _, cx| this.submit_modal(cx),
                                )))
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_contact_picker(
        &self,
        selected: &BTreeSet<IdentityKey>,
        exclude: &BTreeSet<IdentityKey>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let contacts: Vec<ContactView> =
            self.contacts.values().filter(|c| c.accepted && !exclude.contains(&c.id)).cloned().collect();
        div()
            .id("picker")
            .max_h(px(260.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .when(contacts.is_empty(), |d| d.child(div().text_sm().text_color(theme::muted()).child("Aucun contact disponible.")))
            .children(contacts.into_iter().map(|c| {
                let id = c.id;
                let on = selected.contains(&id);
                div()
                    .id(ElementId::Name(format!("pick-{}", hex(&id)).into()))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::hover()))
                    .child(
                        div()
                            .size(px(18.))
                            .rounded_sm()
                            .border_2()
                            .border_color(if on { theme::accent() } else { theme::muted() })
                            .when(on, |d| d.bg(theme::accent()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(rgb(0xffffff))
                            .child(if on { "✓" } else { "" }),
                    )
                    .child(avatar(&id, &c.name, 26., false))
                    .child(div().text_color(theme::text()).child(c.name.clone()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(Modal::CreateGroup { selected, .. } | Modal::AddMembers { selected, .. }) = this.modal.as_mut() {
                            if !selected.remove(&id) {
                                selected.insert(id);
                            }
                        }
                        cx.notify();
                    }))
            }))
    }

    fn render_incoming(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (room, from) = *self.incoming.last()?;
        let name = self.name_of(&from);
        Some(
            div().absolute().top_4().left_0().w_full().flex().justify_center().child(
                div()
                    .w(px(360.))
                    .p_4()
                    .rounded_lg()
                    .bg(theme::rail())
                    .shadow_lg()
                    .border_1()
                    .border_color(theme::accent())
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(avatar(&from, &name, 44., true))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(div().font_weight(FontWeight::BOLD).text_color(theme::text_strong()).child(name))
                            .child(div().text_sm().text_color(theme::muted()).child("Appel entrant…")),
                    )
                    .child(button("accept", "Répondre", theme::green()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.client.send(Command::AcceptCall(room));
                        this.incoming.retain(|(r, _)| *r != room);
                        cx.notify();
                    })))
                    .child(button("decline", "Refuser", theme::red()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.client.send(Command::DeclineCall(room));
                        this.incoming.retain(|(r, _)| *r != room);
                        cx.notify();
                    }))),
            ),
        )
    }

    fn render_toasts(&self) -> impl IntoElement {
        div()
            .absolute()
            .bottom_4()
            .right_4()
            .flex()
            .flex_col()
            .gap_2()
            .children(self.toasts.iter().map(|t| {
                div()
                    .max_w(px(420.))
                    .px_4()
                    .py_2()
                    .rounded_md()
                    .shadow_lg()
                    .bg(if t.error { theme::red() } else { theme::rail() })
                    .text_sm()
                    .text_color(rgb(0xffffff))
                    .child(t.text.clone())
            }))
    }
}

enum ModalKind {
    AddContact,
    CreateGroup,
    AddMembers(GroupId),
    AddChannel(GroupId),
    Profile,
    ContactInfo(IdentityKey),
    GroupInfo(GroupId),
}

fn hex(b: &[u8]) -> String {
    b.iter().take(12).map(|x| format!("{x:02x}")).collect()
}

fn field_label(t: &str) -> Div {
    div().text_xs().font_weight(FontWeight::BOLD).text_color(theme::muted()).child(t.to_uppercase())
}

fn badge(n: u32) -> Div {
    div()
        .min_w(px(18.))
        .h(px(18.))
        .px_1()
        .rounded_full()
        .bg(theme::red())
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(0xffffff))
        .child(if n > 99 { "99+".to_string() } else { n.to_string() })
}

fn rail_item(id: impl Into<ElementId>, label: String, bg: Rgba, selected: bool, unread: u32) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .size(px(48.))
        .flex_none()
        .child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if selected { theme::accent() } else { bg })
                .when(selected, |d| d.rounded_xl())
                .when(!selected, |d| d.rounded_full())
                .text_color(theme::text_strong())
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(|s| s.bg(theme::accent_hover()).rounded_xl())
                .child(label),
        )
        .when(unread > 0, |d| d.child(div().absolute().bottom(px(-2.)).right(px(-2.)).child(badge(unread))))
}

impl Focusable for HearthApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HearthApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let modal = self.render_modal(cx);
        let incoming = self.render_incoming(cx).map(|e| e.into_any_element());
        div()
            .key_context("HearthApp")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close_modal))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                this.shutdown();
                cx.quit();
            }))
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .bg(theme::main_bg())
            .text_color(theme::text())
            .text_size(px(15.))
            .child(self.render_rail(cx))
            .child(self.render_sidebar(cx))
            .child(self.render_main(cx))
            .children(incoming)
            .children(modal)
            .child(self.render_toasts())
    }
}
