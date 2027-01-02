//! The settings: a page in the place of the conversations, in parts. What is
//! changed applies at once.

use super::proxy::ProxyForm;
use super::*;
use crate::i18n::LANGUAGES;
use gpui_component::{
    searchable_list::SearchableListItem,
    select::{Select, SelectEvent, SelectState},
    slider::{Slider, SliderEvent},
    switch::Switch,
};

/// The browser decides for itself what the graphics card does, and does not
/// share the sound of a screen.
const DESKTOP: bool = cfg!(not(target_arch = "wasm32"));
/// Where Clos uses the graphics card for video.
const VIDEO_CARD: bool = cfg!(any(windows, target_os = "macos"));

/// Lines longer than that are hard to read.
const PART_W: f32 = 640.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Part {
    Profile,
    Devices,
    Security,
    Privacy,
    Appearance,
    Messages,
    Calls,
    Notifications,
    Connection,
    /// Of the private relay that we run.
    Members,
    Shortcuts,
    About,
}

impl Part {
    const ALL: [Self; 12] = [
        Self::Profile,
        Self::Devices,
        Self::Security,
        Self::Privacy,
        Self::Appearance,
        Self::Messages,
        Self::Calls,
        Self::Notifications,
        Self::Connection,
        Self::Members,
        Self::Shortcuts,
        Self::About,
    ];

    fn title(self) -> Cow<'static, str> {
        match self {
            Self::Profile => t!("Profile"),
            Self::Devices => t!("Devices"),
            Self::Security => t!("Security"),
            Self::Privacy => t!("Privacy"),
            Self::Appearance => t!("Appearance"),
            Self::Messages => t!("Messages"),
            Self::Calls => t!("Voice and video"),
            Self::Notifications => t!("Notifications"),
            Self::Connection => t!("Connection"),
            Self::Members => t!("Who uses the relay"),
            Self::Shortcuts => t!("Keyboard shortcuts"),
            Self::About => t!("About"),
        }
    }

    fn icon(self) -> I {
        match self {
            Self::Profile => I::CircleUser,
            Self::Devices => I::MonitorSmartphone,
            Self::Security => I::KeyRound,
            Self::Privacy => I::ShieldCheck,
            Self::Appearance => I::SunMoon,
            Self::Messages => I::MessageSquare,
            Self::Calls => I::Mic,
            Self::Notifications => I::Bell,
            Self::Connection => I::Globe,
            Self::Members => I::Users,
            Self::Shortcuts => I::Keyboard,
            Self::About => I::Info,
        }
    }
}

/// The open settings.
pub(super) struct Settings {
    /// `None` shows the list of parts, where there is no room for both.
    part: Option<Part>,
    name: Entity<InputState>,
    relay: Entity<InputState>,
    mic: Entity<DeviceSelect>,
    speakers: Entity<DeviceSelect>,
    camera: Entity<DeviceSelect>,
    /// How loud: the microphone, and all that plays.
    loudness: [Entity<SliderState>; 2],
    proxy: Entity<ProxyForm>,
    language: Entity<SelectState<Vec<LanguageItem>>>,
    /// What the lists show, to redraw them only when something was plugged
    /// or unplugged.
    sound: Option<(Vec<AudioDevice>, Vec<AudioDevice>)>,
    cameras: Option<Vec<AudioDevice>>,
    focus: FocusHandle,
    /// How many people were turned away, at most, since the settings opened.
    pub(super) turned_away: u32,
    _subs: Vec<Subscription>,
}

/// An entry of the list of languages; `None` is that of the system.
#[derive(Clone)]
struct LanguageItem(Option<&'static str>);

impl SearchableListItem for LanguageItem {
    type Value = Option<&'static str>;
    fn title(&self) -> SharedString {
        match self.0 {
            Some(tag) => crate::i18n::name(tag).into(),
            None => t!("System").into(),
        }
    }
    fn value(&self) -> &Self::Value {
        &self.0
    }
}

/// An entry of a list of devices; `None` is the system default.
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
/// plugged in right now.
fn device_items(list: &[AudioDevice], chosen: Option<&AudioDevice>) -> Vec<DeviceItem> {
    let mut items = vec![DeviceItem {
        title: t!("System default").into(),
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
            title: t!("%{name} (absent)", name = c.name).into(),
            value: Some(c.clone()),
        });
    }
    items
}

/// Offer the devices present.
fn fill(select: &Entity<DeviceSelect>, list: &[AudioDevice], window: &mut Window, cx: &mut App) {
    select.update(cx, |s, cx| {
        let picked = s.selected_value().cloned().flatten();
        s.set_items(device_items(list, picked.as_ref()), window, cx);
        s.set_selected_value(&picked, window, cx);
    });
}

/// Settings that go together, one under the other.
pub(super) fn card(rows: impl IntoIterator<Item = impl IntoElement>, p: Pal) -> Div {
    v_flex()
        .rounded(px(12.))
        .border_1()
        .border_color(p.border)
        .bg(p.card)
        .children(rows.into_iter().enumerate().map(|(i, row)| {
            div()
                .when(i > 0, |d| d.border_t_1().border_color(p.border))
                .px_4()
                .py_3()
                .child(row)
        }))
}

/// A setting: what it is, and beside it, or below where there is no room,
/// what changes it.
pub(super) fn row(
    title: impl Into<SharedString>,
    help: impl Into<Among>,
    control: impl IntoElement,
    p: Pal,
) -> Div {
    let help = help.into();
    h_flex()
        .flex_wrap()
        .gap_x_4()
        .gap_y_2()
        .child(
            v_flex()
                .flex_1()
                .min_w(px(180.))
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg)
                        .child(said(title)),
                )
                .when(!help.is_empty(), |d| d.child(small(help, p))),
        )
        .child(div().flex_none().max_w_full().child(control))
}

/// An option: title, explanation and its switch.
pub(super) fn switched(
    (title, help): (Cow<'static, str>, impl Into<Among>),
    switch: Switch,
    p: Pal,
) -> Div {
    // the switch stays beside its text, however narrow
    h_flex()
        .gap_4()
        .child(row(title.clone(), help, div(), p).flex_1().min_w_0())
        .child(switch.accessibility_label(title))
}

/// A field across the whole card.
pub(super) fn wide(
    title: impl Into<SharedString>,
    help: impl Into<Among>,
    control: impl IntoElement,
    p: Pal,
) -> Div {
    let help = help.into();
    field(title, control, p).when(!help.is_empty(), |d| d.child(small(help, p)))
}

/// What a theme looks like: a sidebar and two messages. `left` and `right`
/// round its corners where it touches those of its frame: what hides the
/// overflow cuts square, and a corner would show through.
fn miniature(dark: bool, left: Option<Pixels>, right: Option<Pixels>) -> Div {
    // as in theme.json
    let (bg, side, line) = match dark {
        true => (0x111213, 0x0b0b0c, 0x3a3c41),
        false => (0xffffff, 0xf1f1f3, 0xc4c6cc),
    };
    let [bg, side, line] = [bg, side, line].map(gpui::rgb);
    let bar = |w: f32| div().h(px(4.)).w(px(w)).rounded_full().bg(line);
    let lines = |w: [f32; 3]| v_flex().p_1p5().gap_1().children(w.map(bar));
    h_flex()
        .items_start()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .bg(bg)
        .when_some(left, |d, r| d.rounded_l(r))
        .when_some(right, |d, r| d.rounded_r(r))
        .child(
            lines([14., 18., 12.])
                .flex_none()
                .h_full()
                .bg(side)
                .when_some(left, |d, r| d.rounded_l(r)),
        )
        .child(lines([26., 38., 20.]))
}

/// Start with the computer, or no longer.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn set_autostart(on: bool, window: &mut Window, cx: &mut App) {
    if let Err(e) = crate::autostart::set(on) {
        tracing::warn!("could not change what starts with the computer: {e:#}");
        let e = t!("Could not save: %{error}", error = format!("{e:#}"));
        window.push_notification(Notification::error(e), cx);
    }
}

impl ClosApp {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // where people wait for an answer
        let part = match self.door.waiting {
            0 => Part::Profile,
            _ => Part::Members,
        };
        let part = (!self.narrow).then_some(part);
        self.open_settings_at(part, window, cx);
    }

    /// Where one chooses who sees when we are online.
    pub(super) fn open_privacy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(Some(Part::Privacy), window, cx);
    }

    /// Where the backups are.
    pub(super) fn open_security(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(Some(Part::Security), window, cx);
    }

    pub(super) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.settings.is_some() {
            true => self.show_part(Some(Part::Shortcuts), window, cx),
            false => self.open_settings_at(Some(Part::Shortcuts), window, cx),
        }
    }

    pub(super) fn open_settings_at(
        &mut self,
        part: Option<Part>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.is_some() {
            return;
        }
        self.close_viewer(window, cx);
        let name = Self::text_input(t!("Your name"), Some(self.display_name.clone()), window, cx);
        let relay = self.relay.as_ref().map(|r| r.addr.clone());
        let relay = Self::text_input(relay_example(), relay, window, cx);
        let [mic, speakers, camera] = [
            &self.devices.input,
            &self.devices.output,
            &self.devices.camera,
        ]
        .map(|chosen| {
            cx.new(|cx| {
                // the saved choice until the devices are known
                let items = device_items(&[], chosen.as_ref());
                let mut s = SelectState::new(items, None, window, cx);
                s.set_selected_value(chosen, window, cx);
                s
            })
        });
        let language = cx.new(|cx| {
            let languages = LANGUAGES.map(|(tag, _)| LanguageItem(Some(tag)));
            let items = [LanguageItem(None)].into_iter().chain(languages).collect();
            let mut s = SelectState::new(items, None, window, cx);
            s.set_selected_value(&crate::i18n::chosen(), window, cx);
            s
        });
        let mut subs = vec![
            cx.subscribe_in(&language, window, |this, _, e, window, cx| {
                let SelectEvent::<Vec<LanguageItem>>::Confirm(Some(tag)) = e else {
                    return;
                };
                this.client
                    .send(Command::SetLanguage(tag.map(String::from)));
                crate::i18n::choose(*tag);
                // the settings are made again, in the language
                cx.defer_in(window, |this, window, cx| {
                    this.settings = None;
                    this.open_settings_at(Some(Part::Appearance), window, cx);
                    this.language_changed(window, cx);
                });
            }),
            cx.subscribe_in(&name, window, |this, _, e, window, cx| match e {
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.save_name(window, cx),
                _ => {}
            }),
            cx.subscribe(&relay, |this, _, e, cx| match e {
                InputEvent::PressEnter { .. } => this.save_relay(cx),
                InputEvent::Change => cx.notify(), // the button shows
                _ => {}
            }),
        ];
        for (list, set) in [
            (&mic, (|d, of| d.input = of) as fn(&mut DeviceChoice, _)),
            (&speakers, |d, of| d.output = of),
            (&camera, |d, of| d.camera = of),
        ] {
            subs.push(
                cx.subscribe(list, move |this, _, e: &SelectEvent<Vec<DeviceItem>>, _| {
                    let SelectEvent::Confirm(Some(picked)) = e else {
                        return;
                    };
                    set(&mut this.devices, picked.clone());
                    let devices = this.devices.clone();
                    this.client.send(Command::SetAudioDevices(devices));
                }),
            );
        }
        let now = self.loudness;
        let loudness = [now.microphone, now.speakers].map(|percent| volume_slider(percent, cx));
        for (slider, set) in loudness.iter().zip([
            (|l, percent| l.microphone = percent) as fn(&mut Loudness, u8),
            |l, percent| l.speakers = percent,
        ]) {
            subs.push(cx.subscribe(slider, move |this, _, e: &SliderEvent, cx| {
                let (SliderEvent::Change(v) | SliderEvent::Release(v)) = e;
                let before = this.loudness;
                set(&mut this.loudness, v.end() as u8);
                if this.loudness != before {
                    this.client.send(Command::SetLoudness(this.loudness));
                    if let Some(media) = &this.media {
                        media.read(cx).set_volume(this.loudness.speakers);
                    }
                }
                cx.notify();
            }));
        }
        let proxy = self.proxy_form(true, window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.settings = Some(Settings {
            part: None,
            name,
            relay,
            mic,
            speakers,
            camera,
            loudness,
            proxy,
            language,
            sound: None,
            cameras: None,
            focus,
            turned_away: self.turned_away,
            _subs: subs,
        });
        // the browser end-to-end test waits for these `ui:` lines
        tracing::debug!("ui: settings open");
        self.show_part(part, window, cx);
    }

    /// Back to the conversations.
    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_none() {
            return;
        }
        self.leave_part(window, cx);
        self.settings = None;
        tracing::debug!("ui: settings closed");
        match self.current {
            Some(conv) if !self.narrow && !self.is_request(conv) => {
                self.composer.update(cx, |s, cx| s.focus(window, cx))
            }
            _ => window.focus(&self.focus, cx),
        }
        self.look(window, cx);
        cx.notify();
    }

    /// What was being done in the part shown is over.
    fn leave_part(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.choosing_key, self.choosing_shortcut) = (None, None);
        match self.settings.as_ref().and_then(|s| s.part) {
            Some(Part::Profile) => self.save_name(window, cx),
            Some(Part::Devices) => self.stop_linking(),
            Some(Part::Calls) if self.trial.is_some() => {
                self.client.send(Command::TryMicrophone(false))
            }
            _ => {}
        }
    }

    fn show_part(&mut self, part: Option<Part>, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_part(window, cx);
        let Some(s) = &mut self.settings else { return };
        s.part = part;
        window.focus(&s.focus, cx);
        if let Some(part) = part {
            tracing::debug!("ui: settings {part:?}");
        }
        if part == Some(Part::Calls) {
            // told again even if nothing changed: the browser end-to-end
            // test waits for it
            s.sound = None;
            self.list_devices();
            #[cfg(not(target_arch = "wasm32"))]
            self.keep_listing_devices(window, cx);
        }
        cx.notify();
    }

    pub(super) fn part_shown(&self) -> Option<Part> {
        self.settings.as_ref()?.part
    }

    /// The window became too narrow for the list and a part, or is wide
    /// enough again.
    pub(super) fn settings_resized(&mut self) {
        if let Some(s) = &mut self.settings
            && !self.narrow
        {
            s.part.get_or_insert(Part::Profile);
        }
    }

    /// Escape, or the arrow: to the list of parts where it hides, or out.
    pub(super) fn settings_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.narrow && self.part_shown().is_some() {
            true => self.show_part(None, window, cx),
            false => self.close_settings(window, cx),
        }
    }

    fn save_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.settings else { return };
        let name = s.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            // there is always one
            let name = self.display_name.clone();
            s.name.update(cx, |s, cx| s.set_value(name, window, cx));
        } else if name != self.display_name && fits(&name, MAX_PERSON_NAME, window, cx) {
            self.client.send(Command::SetDisplayName(name));
        }
    }

    fn save_relay(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.settings {
            let relay = s.relay.read(cx).value().trim().to_string();
            self.use_relay(&relay, cx);
        }
        cx.notify();
    }

    /// Use the relay typed: its address, or the invite of a friend, for their
    /// relay and to add them or join their group.
    pub(super) fn use_relay(&self, relay: &str, cx: &mut Context<Self>) {
        let current = self.relay.as_ref().map(|r| &r.addr);
        let link = Link::parse(relay).filter(|l| l.relay().is_some());
        if let Some(link) = link {
            if self.is_elsewhere(&link) {
                cx.emit(Asked::Follow(link));
                return;
            }
            if let Some(theirs) = link.relay().filter(|_| current.is_none()) {
                self.client
                    .send(Command::SetRelay(theirs.clone().portable().to_string()));
            }
            self.client.send(link.open());
        } else if !relay.is_empty() && current.is_none_or(|c| c != relay) {
            self.client.send(Command::SetRelay(relay.to_string()));
        }
    }

    /// Whether a link leads to another relay than ours.
    pub(super) fn is_elsewhere(&self, link: &Link) -> bool {
        let other = |ours: &Relay| link.relay().is_some_and(|r| r.addr != ours.addr);
        self.relay.as_ref().is_some_and(other)
    }

    fn list_devices(&self) {
        self.client.send(Command::ListAudioDevices);
        self.client.send(Command::ListCameras);
    }

    /// The desktop has no plug notification common to all backends: list the
    /// devices again every 2 s while they show. The browser reports changes
    /// itself (`devicechange`), and listing there may ask for the microphone
    /// permission.
    #[cfg(not(target_arch = "wasm32"))]
    fn keep_listing_devices(&self, window: &Window, cx: &mut Context<Self>) {
        let opened = self.settings.as_ref().map(|s| s.mic.entity_id());
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let shown = this.update(cx, |this, _| {
                    let same = this.settings.as_ref().map(|s| s.mic.entity_id()) == opened;
                    let shown = same && this.part_shown() == Some(Part::Calls);
                    if shown {
                        this.list_devices();
                    }
                    shown
                });
                if !matches!(shown, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn on_sound_devices(
        &mut self,
        inputs: Vec<AudioDevice>,
        outputs: Vec<AudioDevice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = &mut self.settings else { return };
        let lists = Some((inputs, outputs));
        if lists == s.sound {
            return;
        }
        s.sound = lists;
        if let Some((inputs, outputs)) = &s.sound {
            tracing::debug!(
                "ui: device lists ({} inputs, {} outputs)",
                inputs.len(),
                outputs.len()
            );
            fill(&s.mic, inputs, window, cx);
            fill(&s.speakers, outputs, window, cx);
        }
    }

    pub(super) fn on_cameras(
        &mut self,
        list: Vec<AudioDevice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(s) = &mut self.settings
            && s.cameras.as_ref() != Some(&list)
        {
            fill(&s.camera, &list, window, cx);
            s.cameras = Some(list);
        }
    }

    /// An option: title, explanation and its switch.
    pub(super) fn option(
        &self,
        id: &'static str,
        text: (Cow<'static, str>, impl Into<Among>),
        on: bool,
        set: impl Fn(&mut Self, bool) + 'static,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        self.option_in(id, text, on, move |this, on, _, _| set(this, on), p, cx)
    }

    /// [`Self::option`], when it changes the window itself.
    pub(super) fn option_in(
        &self,
        id: &'static str,
        (title, help): (Cow<'static, str>, impl Into<Among>),
        on: bool,
        set: impl Fn(&mut Self, bool, &mut Window, &mut Context<Self>) + 'static,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let set = cx.listener(move |this, on: &bool, window, cx| {
            set(this, *on, window, cx);
            cx.notify();
        });
        switched((title, help), Switch::new(id).checked(on).on_click(set), p)
    }

    pub(super) fn render_settings(
        &self,
        s: &Settings,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let part = match s.part {
            // not any more
            Some(Part::Members) if !self.runs_relay() => Some(Part::Connection),
            part => part,
        };
        h_flex()
            .id("settings")
            .key_context("ClosSettings")
            .track_focus(&s.focus)
            .on_action(cx.listener(|this, _: &Back, window, cx| this.settings_back(window, cx)))
            .size_full()
            .items_start()
            .when(!self.narrow || part.is_none(), |d| {
                d.child(self.render_parts(part, p, cx))
            })
            .children(part.map(|part| self.render_part(s, part, p, cx)))
    }

    /// The bar above the parts, or above the one shown.
    fn settings_bar(&self, title: Cow<'static, str>, p: Pal, cx: &mut Context<Self>) -> Div {
        h_flex()
            .flex_none()
            .h(scaled(56.))
            .px_3()
            .gap_2()
            .child(
                Button::new("settings-back")
                    .icon(I::ArrowLeft)
                    .quiet(p)
                    .small()
                    .tooltip(t!("Back (Esc)"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.settings_back(window, cx)
                    })),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg)
                    .child(title),
            )
    }

    fn render_parts(&self, shown: Option<Part>, p: Pal, cx: &mut Context<Self>) -> Div {
        let all = Part::ALL.into_iter();
        let all = all.filter(|part| *part != Part::Members || self.runs_relay());
        let waiting = self.door.waiting;
        let rows = all.map(|part| {
            nav_row(
                ("part", part as usize),
                part.title(),
                shown == Some(part),
                p,
            )
            .role(Role::Tab)
            .h(scaled(36.))
            .gap_3()
            .child(icon(part.icon(), 16., p.muted_fg))
            .child(div().flex_1().min_w_0().truncate().child(part.title()))
            .when(part == Part::Members && waiting > 0, |d| {
                d.child(count_pill(waiting, p))
            })
            .when(self.narrow, |d| {
                d.h(scaled(44.))
                    .child(icon(I::ChevronRight, 14., p.muted_fg))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.show_part(Some(part), window, cx)
            }))
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .h_full()
            .flex_none()
            .bg(p.side)
            .map(|d| match self.narrow {
                true => d.w_full(),
                false => d
                    .w(px(sidebar::SIDEBAR_W))
                    .border_r_1()
                    .border_color(p.side_border),
            })
            .child(self.settings_bar(t!("Settings"), p, cx))
            .child(
                v_flex()
                    .id("parts")
                    .role(Role::TabList)
                    .aria_label(t!("Settings"))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .px_2()
                    .pb_2()
                    .gap_0p5()
                    .children(rows),
            )
    }

    fn render_part(&self, s: &Settings, part: Part, p: Pal, cx: &mut Context<Self>) -> Div {
        let body = match part {
            Part::Profile => self.profile_part(s, p, cx),
            Part::Devices => card([self.devices_part(p, cx)], p),
            Part::Security => self.security_part(p, cx),
            Part::Privacy => self.privacy_part(p, cx),
            Part::Appearance => self.appearance_part(s, p, cx),
            Part::Messages => self.messages_part(p, cx),
            Part::Calls => self.calls_part(s, p, cx),
            Part::Notifications => self.notifications_part(p, cx),
            Part::Connection => self.connection_part(s, p, cx),
            Part::Members => self.members_part(p, cx),
            Part::Shortcuts => self.shortcuts_part(p, cx),
            Part::About => self.about_part(p, cx),
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(p.bg)
            .when(self.narrow, |d| {
                d.child(
                    self.settings_bar(part.title(), p, cx)
                        .border_b_1()
                        .border_color(p.border),
                )
            })
            .child(
                v_flex()
                    // each part is scrolled by itself
                    .id(("part-shown", part as usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .items_center()
                    .px(px(if self.narrow { 16. } else { 32. }))
                    .py(px(if self.narrow { 16. } else { 28. }))
                    .child(
                        v_flex()
                            .flex_none()
                            .w_full()
                            .max_w(px(PART_W))
                            .gap_5()
                            .when(!self.narrow, |d| {
                                d.child(
                                    div()
                                        .text_xl()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.fg)
                                        .child(part.title()),
                                )
                            })
                            .child(body.w_full()),
                    ),
            )
    }

    fn profile_part(&self, s: &Settings, p: Pal, cx: &mut Context<Self>) -> Div {
        let picture = h_flex()
            .gap_4()
            .child(self.face(&self.me, 64.))
            .child(self.picture_buttons(None, cx));
        let id = h_flex()
            .gap_2()
            .child(mono_box(self.me_str.clone(), p).flex_1().min_w_0())
            .child(
                Button::new("copy-my-id")
                    .icon(I::Copy)
                    .outline()
                    .tooltip(t!("Copy my ID"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(this.me_str.to_string()));
                        window.push_notification(Notification::success(t!("ID copied.")), cx);
                    })),
            );
        let status = Button::new("status-open")
            .label(if self.saying.is_some() {
                t!("Change…")
            } else {
                t!("Set…")
            })
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_status(window, cx)));
        let invite = Button::new("show-my-invite")
            .icon(I::QrCode)
            .label(t!("Show…"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_invite(window, cx)));
        v_flex()
            .gap_4()
            .child(card(
                [
                    picture,
                    wide(
                        t!("Display name"),
                        t!("What your contacts and the members of your groups see."),
                        Input::new(&s.name).aria_label(t!("Display name")),
                        p,
                    ),
                    row(
                        t!("Status"),
                        t!("A few words beside your name, for as long as you choose."),
                        status,
                        p,
                    ),
                ],
                p,
            ))
            .child(card(
                [
                    row(
                        t!("Invite link"),
                        t!("Send it to a friend: it adds you, and brings them to your relay."),
                        invite,
                        p,
                    ),
                    wide(t!("Your ID"), "", id, p),
                ],
                p,
            ))
    }

    fn appearance_part(&self, s: &Settings, p: Pal, cx: &mut Context<Self>) -> Div {
        let now = crate::theme::chosen(cx);
        let choices = [
            (Appearance::System, t!("System"), &[false, true][..]),
            (Appearance::Light, t!("Light"), &[false]),
            (Appearance::Dark, t!("Dark"), &[true]),
        ];
        let tiles = choices.map(|(what, label, looks)| {
            let chosen = now == what;
            let border = if chosen { p.primary } else { p.border };
            v_flex()
                .id(("theme", what as usize))
                .pressable(Role::RadioButton, label.clone(), p)
                .aria_toggled(chosen.into())
                .flex_1()
                .min_w_0()
                .gap_2()
                .items_center()
                .cursor_pointer()
                .child(
                    h_flex()
                        .w_full()
                        .h(px(76.))
                        .rounded(p.radius)
                        .overflow_hidden()
                        .border_2()
                        .border_color(border)
                        .hover(move |s| s.border_color(p.primary))
                        .children(looks.iter().enumerate().map(|(i, &dark)| {
                            // inside the frame's border
                            let inner = Some(p.radius - px(2.));
                            let (first, last) = (i == 0, i + 1 == looks.len());
                            miniature(dark, inner.filter(|_| first), inner.filter(|_| last))
                        })),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .text_sm()
                        .text_color(if chosen { p.fg } else { p.muted_fg })
                        .when(chosen, |d| {
                            d.font_weight(FontWeight::MEDIUM)
                                .child(icon(I::Check, 14., p.fg))
                        })
                        .child(label),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.client.send(Command::SetAppearance(what));
                    crate::theme::choose(what, window, cx);
                    cx.notify();
                }))
        });
        let theme = h_flex().w_full().gap_3().children(tiles);
        let language = div().w(px(260.)).max_w_full().child(
            Select::new(&s.language)
                .accessibility_label(t!("Language"))
                .menu_max_h(px(360.)),
        );
        let look = card(
            [
                wide(t!("Theme"), "", theme, p),
                row(t!("Language"), "", language, p),
            ],
            p,
        );
        v_flex().gap_4().child(look).child(self.reading_card(p, cx))
    }

    fn calls_part(&self, s: &Settings, p: Pal, cx: &mut Context<Self>) -> Div {
        let list = |title: Cow<'static, str>, list: &Entity<DeviceSelect>| {
            let list = div().w(px(260.)).max_w_full().child({
                // what a device is called can be long
                let select = Select::new(list).accessibility_label(title.clone());
                match self.narrow {
                    true => select,
                    false => select.menu_width(px(380.)),
                }
            });
            row(title, "", list, p)
        };
        let loud = |title: Cow<'static, str>, help, percent: u8, slider: &Entity<SliderState>| {
            let slider = Slider::new(slider).accessibility_label(title.clone());
            let control = h_flex()
                .w(px(260.))
                .max_w_full()
                .gap_3()
                .child(slider.flex_1())
                .child(small(format!("{percent} %"), p).w(scaled(40.)).text_right());
            row(title, help, control, p)
        };
        let [microphone, speakers] = &s.loudness;
        type Set = fn(&mut VoiceSettings, bool);
        let mut voice = |id, text, on, set: Set| {
            let send = move |this: &mut Self, on| {
                set(&mut this.voice, on);
                this.client.send(Command::SetVoiceSettings(this.voice));
            };
            self.option(id, text, on, send, p, cx)
        };
        let sound = [
            voice(
                "voice-echo",
                (
                    t!("Echo cancellation"),
                    t!(
                        "Removes your speakers' sound from the microphone. Not needed with a headset."
                    ),
                ),
                self.voice.echo_cancellation,
                |v, on| v.echo_cancellation = on,
            ),
            voice(
                "voice-noise",
                (
                    t!("Noise suppression"),
                    t!("Neural denoising: keyboard, fans, street. Turn off to share music."),
                ),
                self.voice.noise_suppression,
                |v, on| v.noise_suppression = on,
            ),
            voice(
                "voice-gain",
                (
                    t!("Automatic gain"),
                    t!("Keeps your voice at a steady level, near or far from the microphone."),
                ),
                self.voice.auto_gain,
                |v, on| v.auto_gain = on,
            ),
        ];
        v_flex()
            .gap_4()
            .child(card(
                [
                    list(t!("Microphone"), &s.mic),
                    loud(
                        t!("Volume of the microphone"),
                        t!("How loud the others hear you."),
                        self.loudness.microphone,
                        microphone,
                    ),
                    self.trial_row(p),
                ],
                p,
            ))
            .child(card(
                [
                    list(t!("Speakers"), &s.speakers),
                    loud(
                        t!("Volume of Clos"),
                        t!("Of all that it plays. Click someone in a call for theirs alone."),
                        self.loudness.speakers,
                        speakers,
                    ),
                ],
                p,
            ))
            .child(card([list(t!("Camera"), &s.camera)], p))
            .child(card(sound, p))
            .child(card([self.talk_setting(p, cx)], p))
            .child(card(
                [self.video_quality(p, cx), self.absence_row(p, cx)].map(|r| r),
                p,
            ))
            .when(DESKTOP, |d| d.child(self.video_card(p, cx)))
            .child(small(t!("Also applies to the current call."), p))
    }

    /// To hear oneself as the others do.
    fn trial_row(&self, p: Pal) -> Div {
        let on = self.trial.is_some();
        let button = Button::new("try-microphone")
            .label_among(among(on.into(), [t!("Try"), t!("Stop")]))
            .outline()
            .disabled(self.call.is_some())
            .on_click(self.sends(Command::TryMicrophone(!on)));
        let helps = [
            t!("Not during a call."),
            t!("Speak for five seconds, then hear yourself as the others would."),
            t!("Speak now: you will hear it right after."),
            t!("This is how the others hear you."),
        ];
        let help = match self.trial {
            _ if self.call.is_some() => 0,
            None => 1,
            Some(Trial::Listening) => 2,
            Some(Trial::Playing) => 3,
        };
        let listening = self.trial == Some(Trial::Listening);
        // as it is heard: a voice at half the strength is not half as loud
        let level = self.level_of(&self.me).sqrt();
        v_flex()
            .gap_2()
            .child(row(t!("Try the microphone"), among(help, helps), button, p))
            .child(
                // its room stays
                div()
                    .h(px(6.))
                    .w_full()
                    .rounded_full()
                    .when(listening, |d| {
                        let bar = div().h_full().rounded_full().bg(p.success);
                        d.bg(p.border).child(bar.w(gpui::relative(level)))
                    }),
            )
    }

    /// What videos may use, and what goes with a screen.
    fn video_card(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let card_text = (
            t!("Hardware acceleration for video (recommended)"),
            t!(
                "The graphics card encodes and decodes videos when it can, which spares the \
                 processor. Turn off only if videos look broken."
            ),
        );
        let use_card = |this: &mut Self, on| {
            this.graphics_card = on;
            this.client.send(Command::SetGraphicsCard(on));
        };
        let sound_text = (
            t!("Share the sound of your screen"),
            t!("With a screen you share, the others also hear what your other programs play."),
        );
        let on = self.graphics_card;
        let mut rows = Vec::new();
        if VIDEO_CARD {
            rows.push(self.option("graphics-card", card_text, on, use_card, p, cx));
        }
        rows.push(self.option(
            "screen-sound",
            sound_text,
            self.screen_sound,
            Self::share_sound,
            p,
            cx,
        ));
        card(rows, p)
    }

    /// What closing the window does.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn background_option(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let text = (
            t!("Keep running when the window is closed"),
            t!(
                "You still get calls and messages, and a call goes on. To quit, use the icon \
                 near the clock, or %{keys} in the window.",
                keys = shortcuts::keys(Shortcut::Quit, cx).unwrap_or_default()
            ),
        );
        let set = |this: &mut Self, on| {
            this.background = Some(on);
            this.client.send(Command::SetBackground(Some(on)));
        };
        let on = self.background != Some(false);
        let option = self.option("background", text, on, set, p, cx);
        let hidden = on && !crate::background::has_icon(cx);
        v_flex().gap_2().child(option).when(hidden, |d| {
            d.child(small(
                t!(
                    "This desktop shows no such icon. On GNOME, the extension “AppIndicator and \
                     KStatusNotifierItem Support” adds it. Without it, open Clos again to see its \
                     window."
                ),
                p,
            ))
        })
    }

    /// Start with the computer. The system keeps this choice.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn login_option(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let text = (
            t!("Start Clos when I log in"),
            among(
                (self.background == Some(false)).into(),
                [
                    t!(
                        "Without its window, so that messages and calls reach you. With a \
                         passphrase, it asks for it first."
                    ),
                    t!("Its window opens."),
                ],
            ),
        );
        let set = |_: &mut Self, on, window: &mut Window, cx: &mut Context<Self>| {
            set_autostart(on, window, cx)
        };
        self.option_in("login", text, crate::autostart::is_on(), set, p, cx)
    }

    fn connection_part(&self, s: &Settings, p: Pal, cx: &mut Context<Self>) -> Div {
        let (color, status) = self.status(p);
        let status = h_flex()
            .gap_2()
            .text_sm()
            .text_color(p.fg)
            .child(dot(color, 8.))
            .child(div().flex_1().min_w_0().child(status))
            .children(self.reconnect_button(p, cx));
        let trouble = self.trouble.clone().map(|t| small(t, p));
        let health = self.conditions(now_millis()).into_iter();
        let health = health.map(|c| small(c.text, p));
        let status = v_flex().gap_1().child(status);
        let status = status.children(trouble).children(health);
        let mut rows = vec![status];
        if crate::asks_relay() {
            let typed = s.relay.read(cx).value().trim().to_string();
            let new = !typed.is_empty() && self.relay.as_ref().is_none_or(|r| r.addr != typed);
            let relay = h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&s.relay).aria_label(t!("Relay"))),
                )
                .child(
                    Button::new("relay-use")
                        .label(t!("Connect"))
                        .primary()
                        .disabled(!new)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_relay(cx))),
                );
            rows.push(wide(t!("Relay"), relay_help(), relay, p));
        }
        rows.extend(self.mailbox_row(p));
        let connection = v_flex()
            .gap_4()
            .child(card(rows, p))
            .child(section_title(t!("My relays"), p))
            .child(self.start.relays.clone())
            .child(card([self.relay_bar_row(p, cx)], p));
        // the browser has its own proxy
        if cfg!(target_arch = "wasm32") {
            return connection;
        }
        connection
            .child(section_title(t!("Proxy"), p))
            .child(card([s.proxy.clone()], p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_device_stays_in_the_list_while_unplugged() {
        let device = |name: &str| AudioDevice {
            id: name.into(),
            name: name.into(),
        };
        let (here, gone) = (device("Here"), device("Gone"));
        let titles = |chosen| -> Vec<_> {
            let items = device_items(std::slice::from_ref(&here), chosen);
            items.into_iter().map(|i| i.title.to_string()).collect()
        };
        assert_eq!(titles(None), ["System default", "Here"]);
        assert_eq!(titles(Some(&here)), ["System default", "Here"]);
        assert_eq!(
            titles(Some(&gone)),
            ["System default", "Here", "Gone (absent)"]
        );
    }
}
