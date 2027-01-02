//! The relays of the user, each with a profile of its own ([`Profiles`]): the
//! rail at the left of the window, to go from one to another, and the dialogs
//! to add, rename and remove them.
//!
//! All of them work at once, and one is on screen. The others are heard from
//! here: their unread messages, and their calls.

use super::dialogs::{DialogExt, note, refusal, typed};
use super::settings::card;
use super::*;
use crate::boot::{Boot, Opened, Opener};
use gpui::Focusable;
use gpui_component::dialog::{Dialog, DialogFooter};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use std::cell::Cell;
use std::rc::Rc;

mod backups;
#[cfg(not(target_arch = "wasm32"))]
mod desks;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod left;
mod lock;
#[cfg(not(target_arch = "wasm32"))]
mod uninstall;

/// Width of the rail.
pub(super) const RAIL_W: f32 = 64.;
/// Side of a relay in it.
const RELAY: f32 = 44.;

/// Go to the relay at that place.
#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = clos, no_json)]
struct SwitchRelay(usize);

pub(super) fn bind_keys(cx: &mut App) {
    let keys = match cfg!(target_os = "macos") {
        true => [
            "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
        ],
        false => [
            "ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8",
            "ctrl-9",
        ],
    };
    let keys = keys.into_iter().enumerate();
    cx.bind_keys(keys.map(|(i, key)| KeyBinding::new(key, SwitchRelay(i), Some("ClosRelays"))));
}

/// How a relay is doing, as its place in the rail shows it.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
enum State {
    #[default]
    Opening,
    Locked,
    Failed,
    Offline,
    /// Or connecting, which passes.
    Online,
}

/// What the rail shows of a relay.
#[derive(Clone, Debug, PartialEq, Default)]
struct Seen {
    /// Its name, or its address.
    title: Option<SharedString>,
    state: State,
    unread: u32,
    call: bool,
    ringing: bool,
}

impl Seen {
    fn title(&self) -> SharedString {
        self.title.clone().unwrap_or_else(|| match self.state {
            State::Locked => t!("Locked relay").into(),
            State::Offline | State::Online => t!("No relay set").into(),
            _ => t!("Opening profile…").into(),
        })
    }

    fn is_open(&self) -> bool {
        matches!(self.state, State::Offline | State::Online)
    }

    /// A call first, then what is wrong.
    fn mark(&self, p: Pal) -> Option<(I, Hsla)> {
        match self.state {
            _ if self.call || self.ringing => Some((I::Phone, p.success)),
            State::Locked => Some((I::Lock, p.muted_fg)),
            State::Failed | State::Offline => Some((I::WifiOff, p.danger)),
            State::Opening | State::Online => None,
        }
    }

    /// The initials of its name, or an icon while it has none.
    fn emblem(&self, size: f32, p: Pal) -> Div {
        match &self.title {
            // the first letters of an address say nothing
            Some(title) if title.parse::<std::net::IpAddr>().is_err() => emblem(title, size),
            _ => h_flex()
                .flex_none()
                .size(px(size))
                .justify_center()
                .rounded(px((size * 0.3).round()))
                .bg(p.muted_fg.opacity(0.18))
                .child(icon(I::Server, (size * 0.5).round(), p.muted_fg)),
        }
    }
}

struct Space {
    /// See [`Profiles`].
    profile: String,
    boot: Entity<Boot>,
    seen: Seen,
}

impl Space {
    fn app<'a>(&self, cx: &'a App) -> Option<&'a Entity<ClosApp>> {
        self.boot.read(cx).app()
    }

    fn look(&self, cx: &App) -> Seen {
        let boot = self.boot.read(cx);
        let Some(app) = boot.app() else {
            let state = match () {
                () if boot.is_opening() => State::Opening,
                () if boot.is_locked() => State::Locked,
                () => State::Failed,
            };
            return Seen {
                state,
                ..Seen::default()
            };
        };
        let app = app.read(cx);
        let offline = app.removed || matches!(app.conn, ConnState::Offline { .. });
        Seen {
            title: app.relay.is_some().then(|| app.relay_title()),
            state: if offline {
                State::Offline
            } else {
                State::Online
            },
            unread: app.unread(),
            call: app.call.is_some(),
            ringing: !app.incoming.is_empty(),
        }
    }
}

struct AddDialog {
    address: Entity<InputState>,
    /// What the user calls it.
    title: Entity<InputState>,
    name: Entity<InputState>,
    /// The link that leads there, to follow once it is added.
    link: Option<Link>,
    error: Option<SharedString>,
}

/// The open dialog; the relay it is about by its profile.
enum Modal {
    Add(AddDialog),
    Rename(String, Entity<InputState>),
    Remove(String),
    #[cfg(not(target_arch = "wasm32"))]
    Uninstall(uninstall::Uninstall),
    #[cfg(not(target_arch = "wasm32"))]
    Desks(desks::DesksDialog),
}

/// The list of the relays in the settings, which are drawn by one of them.
struct List(gpui::WeakEntity<Relays>);

/// What is above the conversations while the rail is hidden.
struct Head(gpui::WeakEntity<Relays>);

impl Render for Head {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let drawn = self.0.update(cx, |all, cx| all.render_head(p, cx));
        div().w_full().children(drawn.ok().flatten())
    }
}

impl Render for List {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let drawn = self.0.update(cx, |all, cx| all.render_list(p, cx));
        drawn.unwrap_or_else(|_| div())
    }
}

pub(crate) struct Relays {
    profiles: Profiles,
    opener: Opener,
    spaces: Vec<Space>,
    current: usize,
    /// The rail shows.
    rail: bool,
    /// Why there is none.
    failed: Option<SharedString>,
    /// Links to follow once all the profiles are open.
    /// Links to follow, and whether the user chose each one in the app: one
    /// that came from outside is shown first, and does nothing by itself.
    links: Vec<(Link, bool)>,
    modal: Option<Modal>,
    /// The dialog to uninstall is to open, once the profiles are there.
    #[cfg(not(target_arch = "wasm32"))]
    uninstalls: bool,
    /// When that dialog sent the user to make a backup, which leads back to
    /// it.
    #[cfg(not(target_arch = "wasm32"))]
    backs_up_first: Option<std::time::Instant>,
    backing_up: Option<backups::BackingUp>,
    restoring: Option<backups::Restoring>,
    /// The last menu shown.
    menu: Option<gpui::WeakEntity<PopupMenu>>,
    /// The place of the window.
    #[cfg(not(target_arch = "wasm32"))]
    bounds: Option<gpui::WindowBounds>,
    /// The user closed the window, which waits: see [`Self::may_close`].
    #[cfg(not(target_arch = "wasm32"))]
    closing: bool,
    unread: u32,
    idle: lock::Idle,
    /// Links and clicks on notifications, heard while the window is there.
    _heard: Vec<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Relays {
    pub(crate) fn new(launch: crate::Launch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let profiles = launch.profiles.clone();
        cx.spawn_in(window, async move |this, cx| {
            let there = profiles.list().await;
            this.update_in(cx, |this, window, cx| this.found(there, window, cx))
        })
        .detach();
        Self::empty(launch, Together::default(), window, cx)
    }

    /// Before any profile.
    fn empty(
        launch: crate::Launch,
        together: Together,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let entity = cx.entity();
        let list = cx.new(|cx| {
            cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            List(this)
        });
        let this = cx.weak_entity();
        let head = cx.new(|cx| {
            cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            Head(this)
        });
        let links = launch.links;
        let links = cx.spawn_in(window, async move |this, cx| {
            while let Ok(link) = links.recv().await {
                let followed = this.update_in(cx, |this, window, cx| {
                    #[cfg(not(target_arch = "wasm32"))]
                    match link.as_str() {
                        crate::uninstall::QUIT => return cx.quit(),
                        crate::uninstall::ARGUMENT => {
                            this.ask_uninstall(window, cx);
                            return come_forward(window);
                        }
                        _ => {}
                    }
                    match Link::parse(&link) {
                        Some(link) => this.follow(link, false, window, cx),
                        None if link.is_empty() => {}
                        None => tracing::warn!("not a valid invite link"),
                    }
                    come_forward(window);
                });
                if followed.is_err() {
                    break;
                }
            }
        });
        let clicks = crate::notify::responses(cx);
        let clicks = cx.spawn_in(window, async move |this, cx| {
            while let Ok(r) = clicks.recv().await {
                let shown = this.update_in(cx, |this, window, cx| {
                    this.on_notification(r, window, cx);
                });
                if shown.is_err() {
                    break;
                }
            }
        });
        let resized = cx.observe_window_bounds(window, |this, window, cx| {
            #[cfg(not(target_arch = "wasm32"))]
            {
                this.bounds = Some(window.window_bounds());
            }
            #[cfg(target_arch = "wasm32")]
            let _ = (this, window);
            cx.notify()
        });
        let keys = cx.observe_keystrokes(|this, _, window, cx| this.seen(window, cx));
        Self {
            profiles: launch.profiles.clone(),
            opener: Opener {
                profiles: launch.profiles,
                start: launch.start,
                on_start: launch.on_start,
                together,
                relays: list.into(),
                relay_menu: head.into(),
                passphrase: launch.passphrase,
            },
            spaces: Vec::new(),
            current: 0,
            rail: false,
            failed: None,
            links: Vec::new(),
            modal: None,
            #[cfg(not(target_arch = "wasm32"))]
            uninstalls: false,
            #[cfg(not(target_arch = "wasm32"))]
            backs_up_first: None,
            backing_up: None,
            restoring: None,
            menu: None,
            #[cfg(not(target_arch = "wasm32"))]
            bounds: Some(window.window_bounds()),
            #[cfg(not(target_arch = "wasm32"))]
            closing: false,
            unread: 0,
            idle: lock::Idle::default(),
            _heard: vec![
                links,
                clicks,
                #[cfg(target_arch = "wasm32")]
                Self::follow_page(window, cx),
            ],
            _subs: vec![resized, keys],
        }
    }

    /// The profiles that are there: open them all.
    fn found(
        &mut self,
        there: anyhow::Result<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match there {
            Ok(names) => {
                for name in names {
                    self.open(name, Vec::new(), window, cx);
                }
                self.show(0, true, window, cx);
            }
            Err(e) => {
                tracing::error!("clos: could not start: {e:#}");
                let e = format!("{e:#}");
                self.failed = Some(t!("Clos could not start: %{error}", error = e).into());
            }
        }
        cx.notify();
    }

    fn open(
        &mut self,
        profile: String,
        first: Vec<Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opener = self.opener.clone();
        let name = profile.clone();
        let boot = cx.new(|cx| Boot::new(name, opener, first, window, cx));
        self.add_space(profile, boot, window, cx);
    }

    fn add_space(
        &mut self,
        profile: String,
        boot: Entity<Boot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.observe_in(&boot, window, |this, _, window, cx| {
            this.look(window, cx);
            // one more is open, or never will be
            this.follow_links(window, cx);
        })
        .detach();
        cx.subscribe_in(&boot, window, |_, _, Opened(app), window, cx| {
            Self::hear(app, window, cx)
        })
        .detach();
        if let Some(app) = boot.read(cx).app().cloned() {
            Self::hear(&app, window, cx);
        }
        self.spaces.push(Space {
            profile,
            boot,
            seen: Seen::default(),
        });
    }

    fn hear(app: &Entity<ClosApp>, window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_in(app, window, |this, _, window, cx| this.look(window, cx))
            .detach();
        cx.subscribe_in(app, window, Self::asked).detach();
    }

    fn asked(
        &mut self,
        app: &Entity<ClosApp>,
        asked: &Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match asked {
            Asked::Ready => {
                // its passphrase may be that of others
                for s in &self.spaces {
                    s.boot.update(cx, |b, cx| b.retry(window, cx));
                }
                self.follow_links(window, cx);
                self.after_restored(app, window, cx);
                if self.locked(cx) {
                    app.update(cx, |app, cx| app.lock(window, cx));
                } else {
                    self.count_idle(window, cx);
                }
            }
            Asked::Lock => self.lock_now(window, cx),
            Asked::LockChanged => self.count_idle(window, cx),
            Asked::Unlocked => self.unlocked(window, cx),
            Asked::BackUp(passphrase) => self.back_up(passphrase, window, cx),
            Asked::BackedUp(data) => self.backed_up(app, data, window, cx),
            Asked::Restore(file, passphrase) => {
                self.restore(app, file.clone(), passphrase.clone(), window, cx)
            }
            Asked::Restored => self.restored(app, window, cx),
            Asked::NotRestored { here } => self.not_restored(*here, window, cx),
            Asked::Follow(link) => self.follow(link.clone(), true, window, cx),
            #[cfg(not(target_arch = "wasm32"))]
            Asked::Uninstall => self.ask_uninstall(window, cx),
            #[cfg(not(target_arch = "wasm32"))]
            Asked::BackupSaved => self.backup_saved(window, cx),
            #[cfg(target_arch = "wasm32")]
            Asked::BackupSaved => {}
            Asked::Show => {
                let of = |s: &Space| s.app(cx).is_some_and(|a| a == app);
                if let Some(i) = self.spaces.iter().position(of) {
                    self.show(i, false, window, cx);
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.close_when_done(window, cx);
    }

    /// See what the relays have to show here.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        let calls = |this: &Self| this.spaces.iter().any(|s| s.seen.call);
        let called = calls(self);
        for i in 0..self.spaces.len() {
            let seen = self.spaces[i].look(cx);
            if self.spaces[i].seen != seen {
                self.spaces[i].seen = seen;
                changed = true;
            }
        }
        if called && !calls(self) {
            self.idle.used();
        }
        let unread = self.spaces.iter().map(|s| s.seen.unread).sum();
        if std::mem::replace(&mut self.unread, unread) != unread {
            self.set_title(window);
        }
        if changed {
            cx.notify();
        }
        self.fit_rail(cx);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.show_tray(cx);
            self.close_when_done(window, cx);
        }
    }

    /// The title of the window: what is unread, then the app and its profile.
    fn set_title(&self, window: &mut Window) {
        let title = crate::title();
        window.set_window_title(&match self.unread {
            0 => title,
            n => format!("({n}) {title}"),
        });
    }

    /// Put a relay on screen, with its conversations first where there is
    /// room for one thing (`listing`).
    fn show(&mut self, i: usize, listing: bool, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.spaces.len() {
            return;
        }
        let before = std::mem::replace(&mut self.current, i);
        let same = before == i && self.spaces[i].boot.read(cx).is_shown();
        if same && !listing {
            return;
        }
        if !same {
            window.close_all_dialogs(cx);
            self.modal = None;
            for s in &self.spaces {
                if s.boot.read(cx).is_shown() {
                    s.boot.update(cx, |b, cx| b.go(window, cx));
                }
            }
            tracing::debug!("ui: relay {}", i + 1);
        }
        self.spaces[i]
            .boot
            .update(cx, |b, cx| b.come(listing, window, cx));
        self.fit_rail(cx);
        cx.notify();
    }

    /// Show the rail or not, and have the relay on screen know.
    fn fit_rail(&mut self, cx: &mut Context<Self>) {
        let Some(space) = self.spaces.get(self.current) else {
            return;
        };
        // the same for all
        let mut apps = self.spaces.iter().filter_map(|s| s.app(cx));
        let bar = apps.next().map(|a| a.read(cx).preferences.relay_bar);
        // what is there then has no name to click
        let closed = matches!(space.look(cx).state, State::Locked | State::Failed);
        let several = self.spaces.len() > 1;
        let rail = shows_rail(bar.unwrap_or_default(), several, closed);
        let app = space.app(cx).cloned();
        if std::mem::replace(&mut self.rail, rail) != rail {
            cx.notify();
        }
        if let Some(app) = app {
            let knows = {
                let app = app.read(cx);
                (app.relay_bar, app.several_relays) == (rail, several)
            };
            if !knows {
                app.update(cx, |app, cx| {
                    (app.relay_bar, app.several_relays) = (rail, several);
                    cx.notify();
                });
            }
        }
    }

    /// The relay chosen in the rail: out of the settings too.
    fn choose(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked(cx) {
            return;
        }
        if let Some(app) = self.spaces.get(i).and_then(|s| s.app(cx)).cloned() {
            app.update(cx, |app, cx| app.close_settings(window, cx));
        }
        self.show(i, true, window, cx);
    }

    fn place(&self, profile: &str) -> Option<usize> {
        self.spaces.iter().position(|s| s.profile == profile)
    }

    fn on_notification(
        &mut self,
        r: gpui::SystemNotificationResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let of = whose(&r.tag).and_then(|(profile, i)| Some((self.place(profile)?, i)));
        let Some((space, i)) = of else { return };
        if let Some(app) = self.spaces[space].app(cx).cloned() {
            app.update(cx, |app, cx| app.on_notification(i, r, window, cx));
        }
    }

    /// The "back" of the phone, and the page that shows again.
    #[cfg(target_arch = "wasm32")]
    fn follow_page(window: &Window, cx: &Context<Self>) -> Task<()> {
        use crate::page::{self, Said};
        crate::wake::seen_soon();
        let said = page::listen();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(said) = said.recv().await {
                let heard = this.update_in(cx, |this, window, cx| match said {
                    Said::Back => {
                        let app = this.spaces.get(this.current).and_then(|s| s.app(cx));
                        if let Some(app) = app.cloned() {
                            app.update(cx, |app, cx| app.go_back(window, cx));
                        }
                        cx.notify();
                    }
                    Said::Shown => {
                        crate::wake::seen_soon();
                        for app in this.spaces.iter().filter_map(|s| s.app(cx)) {
                            app.read(cx).client.reconnect_now();
                        }
                    }
                });
                if heard.is_err() {
                    break;
                }
            }
        })
    }

    // ---- Links ----

    /// Go to whom a link is about: on their relay, which it may be the first
    /// to name.
    fn follow(&mut self, link: Link, chosen: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.links.push((link, chosen));
        self.follow_links(window, cx);
    }

    fn follow_links(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(not(target_arch = "wasm32"))]
        self.follow_uninstall(window, cx);
        // which relay a profile is on is known once it is open
        let waits = |s: &Space| {
            let boot = s.boot.read(cx);
            boot.is_opening()
                || boot.is_locked()
                || boot.app().is_some_and(|a| !a.read(cx).start.ready)
        };
        if self.links.is_empty()
            || self.spaces.is_empty()
            || self.locked(cx)
            || self.spaces.iter().any(waits)
        {
            return;
        }
        for (link, chosen) in std::mem::take(&mut self.links) {
            match self.leads_to(&link, cx) {
                Some(i) if chosen => {
                    self.show(i, false, window, cx);
                    self.send_to(i, link.open(), cx);
                }
                // anyone can make the system open a link: the user reads whom
                // it is about, and decides
                Some(i) => {
                    self.show(i, false, window, cx);
                    if let Some(app) = self.spaces[i].app(cx).cloned() {
                        app.update(cx, |app, cx| match app.is_set_up() {
                            true => app.open_add_contact(Some(link), window, cx),
                            // their name is asked first
                            false => app.open_setup(Some(link), window, cx),
                        });
                    }
                }
                None => self.open_add(Some(link), window, cx),
            }
        }
    }

    /// The relay where to follow a link, if it is one of ours.
    fn leads_to(&self, link: &Link, cx: &App) -> Option<usize> {
        let Some(theirs) = link.relay() else {
            return Some(self.current);
        };
        self.with_address(&theirs.addr, cx).or_else(|| {
            // someone new here takes the relay of who invites them
            let new = |s: &Space| s.app(cx).is_some_and(|a| a.read(cx).relay.is_none());
            self.spaces.iter().position(new)
        })
    }

    fn with_address(&self, addr: &str, cx: &App) -> Option<usize> {
        let there = |s: &Space| {
            let relay = s.app(cx).and_then(|a| a.read(cx).relay.as_ref());
            relay.is_some_and(|r| r.addr == addr)
        };
        self.spaces.iter().position(there)
    }

    fn send_to(&self, i: usize, c: Command, cx: &App) {
        if let Some(app) = self.spaces.get(i).and_then(|s| s.app(cx)) {
            app.read(cx).client.send(c);
        }
    }

    // ---- Changes ----

    fn save_order(&self, cx: &mut Context<Self>) -> Task<()> {
        let names: Vec<_> = self.spaces.iter().map(|s| s.profile.clone()).collect();
        let profiles = self.profiles.clone();
        cx.spawn(async move |_, _| {
            if let Err(e) = profiles.set_order(&names).await {
                tracing::warn!("could not save the order of the relays: {e:#}");
            }
        })
    }

    fn move_by(&mut self, profile: &str, by: isize, cx: &mut Context<Self>) {
        let Some(from) = self.place(profile) else {
            return;
        };
        let to = from.checked_add_signed(by);
        let Some(to) = to.filter(|to| *to < self.spaces.len()) else {
            return;
        };
        self.spaces.swap(from, to);
        self.current = moved(self.current, from, to);
        self.save_order(cx).detach();
        cx.notify();
    }

    fn full(window: &mut Window, cx: &mut Context<Self>) {
        let full = t!(
            "Clos stays on %{max} relays at most. Remove one first.",
            max = MAX_RELAYS
        );
        window.push_notification(Notification::warning(full), cx);
    }

    fn open_add(&mut self, link: Option<Link>, window: &mut Window, cx: &mut Context<Self>) {
        if self.spaces.len() >= MAX_RELAYS {
            return Self::full(window, cx);
        }
        let app = self.spaces.get(self.current).and_then(|s| s.app(cx));
        let mine = app.map(|a| a.read(cx).display_name.clone());
        let address = link.as_ref().and_then(|l| l.relay());
        let address = address.map(|r| r.clone().portable().to_string());
        let dialog = AddDialog {
            address: field_of(relay_example(), address, window, cx),
            title: field_of(t!("The name it gives itself"), None, window, cx),
            name: field_of(t!("Your name"), mine, window, cx),
            link,
            error: None,
        };
        self.open_dialog(Modal::Add(dialog), window, cx);
    }

    /// Returns whether the dialog is over.
    fn add(&mut self, d: &mut AddDialog, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (address, name) = (typed(&d.address, cx), typed(&d.name, cx));
        let typed_link = Link::parse(&address);
        let relay = match &typed_link {
            Some(link) => link.relay().cloned().map(Relay::portable),
            None => Relay::parse(&address),
        };
        let Some(relay) = relay else {
            d.error = Some(match (address.is_empty(), typed_link) {
                (true, _) => {
                    t!("Type the address of a relay, or paste the link a friend sent you.").into()
                }
                (_, Some(_)) => t!("This link does not say on which relay they are.").into(),
                (_, None) => t!("This is not the address of a relay.").into(),
            });
            return false;
        };
        let link = typed_link.or_else(|| d.link.clone());
        // we are there already
        if let Some(i) = self.with_address(&relay.addr, cx) {
            self.modal = None;
            self.show(i, false, window, cx);
            if let Some(link) = link {
                self.send_to(i, link.open(), cx);
            }
            return true;
        }
        if name.is_empty() {
            d.error = Some(t!("Type the name your friends will see.").into());
            return false;
        }
        let app = self.spaces.get(self.current).and_then(|s| s.app(cx));
        let picture = app.and_then(|a| a.read(cx).faces.mine());
        let mut first = vec![Command::SetDisplayName(name)];
        first.extend(picture.map(|p| Command::SetPicture(Some(p.to_vec()))));
        first.push(Command::SetRelay(relay.to_string()));
        let title = typed(&d.title, cx);
        first.extend((!title.is_empty()).then_some(Command::RenameRelay(title)));
        first.extend(link.map(Link::open));
        self.open(Profiles::fresh(), first, window, cx);
        // the last backup does not have it
        let app = self.spaces.get(self.current).and_then(|s| s.app(cx));
        if let Some(app) = app {
            app.read(cx).change_backups(Backups::sooner);
        }
        self.save_order(cx).detach();
        self.show(self.spaces.len() - 1, false, window, cx);
        true
    }

    fn open_rename(&mut self, profile: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.place(profile).and_then(|i| self.spaces[i].app(cx)) else {
            return;
        };
        let app = app.read(cx);
        let (now, chosen) = (app.relay_title(), app.relay_names.chosen.clone());
        let name = field_of(now, Some(chosen), window, cx);
        self.open_dialog(Modal::Rename(profile.to_string(), name), window, cx);
    }

    fn remove(&mut self, profile: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.place(profile).filter(|_| self.spaces.len() > 1) else {
            return;
        };
        if i == self.current {
            // the one that takes its place, without the dialog that asked
            let next = if i == 0 { 1 } else { i - 1 };
            self.show(next, true, window, cx);
        }
        let gone = self.spaces.remove(i);
        if self.current > i {
            self.current -= 1;
        }
        self.save_order(cx).detach();
        let client = gone.app(cx).map(|a| a.read(cx).client.clone());
        let title = gone.seen.title();
        drop(gone);
        self.look(window, cx);
        let (profiles, profile) = (self.profiles.clone(), profile.to_string());
        cx.spawn_in(window, async move |_, cx| {
            let stopped = stop(client, cx).await;
            #[cfg(target_arch = "wasm32")]
            let _ = crate::wake::stop(&profile).await;
            let erased = match stopped {
                true => profiles.erase(&profile).await.map_err(|e| format!("{e:#}")),
                false => Err("busy".to_string()),
            };
            let _ = cx.update(|window, cx| match erased {
                Ok(()) => tracing::debug!("ui: relay removed"),
                Err(e) => {
                    tracing::error!("could not erase a profile: {e}");
                    let e = t!(
                        "Could not remove “%{name}”: %{error}",
                        name = title,
                        error = e
                    );
                    window.push_notification(Notification::error(e), cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    // ---- Dialogs ----

    fn open_dialog(&mut self, modal: Modal, window: &mut Window, cx: &mut Context<Self>) {
        window.close_all_dialogs(cx);
        tracing::debug!("ui: dialog open");
        let first = match &modal {
            Modal::Add(d) if d.link.is_some() => Some(&d.name),
            Modal::Add(d) => Some(&d.address),
            Modal::Rename(_, name) => Some(name),
            Modal::Remove(_) => None,
            #[cfg(not(target_arch = "wasm32"))]
            Modal::Uninstall(_) => None,
            #[cfg(not(target_arch = "wasm32"))]
            Modal::Desks(d) => Some(d.field()),
        };
        let first = Cell::new(first.cloned());
        self.modal = Some(modal);
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            if let Some(input) = first.take() {
                input.update(cx, |s, cx| s.focus(window, cx));
            }
            let ok = view.clone();
            let dialog = dialog.on_ok(move |_, window, cx| {
                let done = ok.update(cx, |this, cx| this.submit(window, cx));
                done.unwrap_or(true)
            });
            match view.upgrade() {
                Some(v) => v.update(cx, |this, cx| this.render_dialog(dialog, cx)),
                None => dialog,
            }
        });
        cx.notify();
    }

    /// Do what the dialog asks. Returns whether it should close.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(mut modal) = self.modal.take() else {
            return true;
        };
        let done = match &mut modal {
            Modal::Add(d) => self.add(d, window, cx),
            Modal::Rename(profile, name) => {
                let name = Command::RenameRelay(typed(name, cx));
                if let Some(i) = self.place(profile) {
                    self.send_to(i, name, cx);
                }
                true
            }
            Modal::Remove(profile) => {
                self.remove(profile, window, cx);
                true
            }
            // not with the Enter key: only its button does it
            #[cfg(not(target_arch = "wasm32"))]
            Modal::Uninstall(_) => false,
            #[cfg(not(target_arch = "wasm32"))]
            Modal::Desks(d) => self.submit_desks(d, window, cx),
        };
        if done {
            tracing::debug!("ui: dialog done");
        } else {
            self.modal = Some(modal);
        }
        cx.notify();
        done
    }

    fn render_dialog(&mut self, dialog: Dialog, cx: &mut Context<Self>) -> Dialog {
        let p = Pal::of(cx);
        let dialog = dialog.w(px(480.)).pt(px(10.));
        let button = |id, label: Cow<'static, str>| Button::new(id).label(label);
        let cancel = button("dlg-cancel", t!("Cancel"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.modal = None;
                window.close_dialog(cx);
                cx.notify();
            }));
        let accept = |label| {
            button("dlg-ok", label).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                if this.submit(window, cx) {
                    window.close_dialog(cx);
                }
            }))
        };
        match &self.modal {
            None => dialog,
            Some(Modal::Add(d)) => {
                let title = match &d.link {
                    Some(_) => t!("They are on another relay"),
                    None => t!("Add a relay"),
                };
                let why = t!(
                    "You have another identity on each relay: those who run them cannot tell that \
                     you are the same person. Someone you know on two relays is two contacts."
                );
                let here = d.link.clone().map(|link| {
                    button("dlg-here", t!("Stay on this relay"))
                        .outline()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.modal = None;
                            this.send_to(this.current, link.clone().open(), cx);
                            window.close_dialog(cx);
                            cx.notify();
                        }))
                });
                let address = v_flex()
                    .gap_1()
                    .child(
                        Input::new(&d.address)
                            .aria_label(t!("Invite link, or address of the relay")),
                    )
                    .child(small(relay_help(), p));
                dialog
                    .titled(title)
                    .body(
                        v_flex()
                            .gap_4()
                            .child(note(why, p))
                            .child(field(
                                t!("Invite link, or address of the relay"),
                                address,
                                p,
                            ))
                            .child(entry(
                                t!("Name of the relay (only you see it)"),
                                Input::new(&d.title),
                                p,
                            ))
                            .child(entry(t!("Your name"), Input::new(&d.name), p))
                            .children(refusal(d.error.clone(), p)),
                    )
                    .footer(
                        DialogFooter::new()
                            .children(here)
                            .child(cancel.tab_index(1))
                            .child(accept(t!("Add")).primary()),
                    )
            }
            Some(Modal::Rename(_, name)) => dialog
                .titled(t!("Rename the relay"))
                .body(
                    v_flex()
                        .gap_1()
                        .child(entry(t!("Name (only you see it)"), Input::new(name), p))
                        .child(small(
                            t!("Leave it empty for the name the relay gives itself."),
                            p,
                        )),
                )
                .footer(
                    DialogFooter::new()
                        .child(cancel.tab_index(1))
                        .child(accept(t!("Rename")).primary()),
                ),
            Some(Modal::Remove(profile)) => {
                let name = self.place(profile).map(|i| self.spaces[i].seen.title());
                dialog
                    .titled(t!(
                        "Remove “%{name}”?",
                        name = name.unwrap_or_default()
                    ))
                    .body(note(
                        t!(
                            "Your identity on this relay, your contacts, groups and messages there \
                             go from this device. Only a backup, or another device of yours, brings \
                             them back."
                        ),
                        p,
                    ))
                    .footer(
                        DialogFooter::new()
                            .child(cancel)
                            .child(accept(t!("Remove")).danger()),
                    )
            }
            #[cfg(not(target_arch = "wasm32"))]
            Some(Modal::Uninstall(d)) => self.render_uninstall(d, dialog, cancel, p, cx),
            #[cfg(not(target_arch = "wasm32"))]
            Some(Modal::Desks(d)) => self.render_desks(d, dialog, p, cx),
        }
    }

    // ---- On screen ----

    /// What can be done with a relay.
    fn menu(
        &self,
        i: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let view = cx.entity();
        let (profile, seen) = (self.spaces[i].profile.clone(), &self.spaces[i].seen);
        let open = seen.is_open();
        let removable = self.spaces.len() > 1 && (open || seen.state == State::Locked);
        let last = i + 1 == self.spaces.len();
        type Do = fn(&mut Relays, &str, &mut Window, &mut Context<Relays>);
        move |menu, _, cx| {
            let shown = cx.weak_entity();
            view.update(cx, |this, _| this.menu = Some(shown));
            let item = |icon, label: Cow<'static, str>, on: bool, act: Do| {
                let (view, profile) = (view.clone(), profile.clone());
                menus::item(icon, label)
                    .disabled(!on)
                    .on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| act(this, &profile, window, cx))
                    })
            };
            menu.item(item(I::Pencil, t!("Rename…"), open, Self::open_rename))
                .item(item(I::ArrowUp, t!("Move up"), i > 0, |this, of, _, cx| {
                    this.move_by(of, -1, cx)
                }))
                .item(item(
                    I::ArrowDown,
                    t!("Move down"),
                    !last,
                    |this, of, _, cx| this.move_by(of, 1, cx),
                ))
                .separator()
                .item(item(
                    I::Trash,
                    t!("Remove…"),
                    removable,
                    |this, of, window, cx| {
                        this.open_dialog(Modal::Remove(of.to_string()), window, cx)
                    },
                ))
        }
    }

    /// The address of a relay, and how it is.
    fn about(&self, i: usize, cx: &App) -> Vec<SharedString> {
        let space = &self.spaces[i];
        let Some(app) = space.app(cx) else {
            return vec![match space.seen.state {
                State::Failed => t!("This profile does not open.").into(),
                State::Locked => t!("Clos is locked").into(),
                _ => t!("Opening profile…").into(),
            }];
        };
        let app = app.read(cx);
        let address = app.relay.as_ref().map(|r| r.addr.clone().into());
        let status = app.status(Pal::of(cx)).1.into();
        address.into_iter().chain([status]).collect()
    }

    fn render_rail(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let relays: Vec<_> = (0..self.spaces.len())
            .map(|i| self.render_relay(i, p, cx))
            .collect();
        let add = Button::new("add-relay")
            .icon(I::Plus)
            .quiet(p)
            .size(px(RELAY))
            .tooltip(t!("Add a relay"))
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.open_add(None, window, cx)),
            );
        v_flex()
            .flex_none()
            .w(px(RAIL_W))
            .h_full()
            .bg(p.side)
            .border_r_1()
            .border_color(p.side_border)
            .child(
                v_flex()
                    .id("relays")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .items_center()
                    .py_3()
                    .gap_2()
                    .children(relays)
                    .child(add.flex_none()),
            )
            .children(self.desks_button(p, cx))
    }

    /// A browser has one profile: its storage for the site.
    #[cfg(target_arch = "wasm32")]
    fn desks_button(&self, _: Pal, _: &mut Context<Self>) -> Option<Div> {
        None
    }

    /// The name of the relay on screen, which opens the list of them.
    fn render_head(&self, p: Pal, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let title = self.spaces.get(self.current)?.seen.title();
        let others = self.spaces.iter().enumerate();
        let others = others.filter(|(i, _)| *i != self.current);
        let unread = others.map(|(_, s)| s.seen.unread).sum();
        let button = Button::new("relay-head")
            .ghost()
            .w_full()
            .h(scaled(40.))
            .px_2()
            .accessibility_label(with_unread(&title, unread))
            .child(
                h_flex()
                    .w_full()
                    .gap_1p5()
                    .text_color(p.side_fg)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().min_w_0().truncate().child(title))
                    .child(icon(I::ChevronDown, 14., p.muted_fg).flex_none())
                    .child(div().flex_1())
                    .when(unread > 0, |d| d.child(count_pill(unread, p))),
            );
        Some(button.dropdown_menu_with_anchor(gpui::Anchor::TopLeft, self.list_menu(cx)))
    }

    /// What the rail has, in a menu.
    fn list_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        type Do = Rc<dyn Fn(&mut Relays, &mut Window, &mut Context<Relays>)>;
        let view = cx.weak_entity();
        move |menu, _, cx| {
            let Some(all) = view.upgrade() else {
                return menu;
            };
            let p = Pal::of(cx);
            let does = |item: PopupMenuItem, act: Do| {
                let view = view.clone();
                item.on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| act(this, window, cx));
                })
            };
            let this = all.read(cx);
            let relays = (0..this.spaces.len()).map(|i| {
                let profile = this.spaces[i].profile.clone();
                let go = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    if let Some(i) = this.place(&profile) {
                        this.choose(i, window, cx);
                    }
                };
                does(this.menu_row(i, p), Rc::new(go))
            });
            let menu = relays.fold(menu.min_w(px(240.)).max_w(px(300.)), PopupMenu::item);
            let add = menus::item(I::Plus, t!("Add a relay"));
            let add = does(add, Rc::new(|this, w, cx| this.open_add(None, w, cx)));
            let rename = menus::item(I::Pencil, t!("Rename…"));
            let rename = rename.disabled(!this.spaces[this.current].seen.is_open());
            let rename = does(
                rename,
                Rc::new(|this, window, cx| {
                    let profile = this.spaces[this.current].profile.clone();
                    this.open_rename(&profile, window, cx)
                }),
            );
            let menu = menu.separator().item(rename).item(add);
            #[cfg(not(target_arch = "wasm32"))]
            let menu = {
                let desks = menus::item(I::CircleUser, t!("Profiles…"));
                let desks = does(desks, Rc::new(|this, w, cx| this.open_desks(w, cx)));
                menu.separator().item(desks)
            };
            menu
        }
    }

    /// A relay in that menu, as the rail would show it.
    fn menu_row(&self, i: usize, p: Pal) -> PopupMenuItem {
        let seen = self.spaces[i].seen.clone();
        let (title, unread, selected) = (seen.title(), seen.unread, i == self.current);
        let label = with_unread(&title, unread);
        let row = PopupMenuItem::element(move |_, _| {
            h_flex()
                .flex_1()
                .min_w_0()
                .h(scaled(38.))
                .gap_2()
                .child(seen.emblem(24., p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(title.clone()),
                )
                .children(seen.mark(p).map(|(what, color)| icon(what, 14., color)))
                .when(unread > 0, |d| d.child(count_pill(unread, p)))
        });
        row.accessibility_label(label).checked(selected)
    }

    fn emblem(&self, i: usize, size: f32, p: Pal) -> Div {
        self.spaces[i].seen.emblem(size, p)
    }

    fn render_relay(&self, i: usize, p: Pal, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let seen = &self.spaces[i].seen;
        let selected = i == self.current;
        // at the edge of the window: long for the one on screen, a dot for
        // one with something new
        let height = match (selected, seen.unread > 0) {
            (true, _) => 28.,
            (false, true) => 8.,
            (false, false) => 0.,
        };
        let edge = div()
            .absolute()
            .left_0()
            .top(px((RELAY - height) / 2.))
            .w(px(4.))
            .h(px(height))
            .rounded_r_full()
            .bg(p.side_fg);
        let face = self.emblem(i, RELAY, p);
        let ring = |d: Div| {
            let ring = div().absolute().p(px(2.)).rounded_full().bg(p.side);
            ring.child(d)
        };
        let mark = seen.mark(p).map(|(what, color)| {
            let mark = h_flex()
                .size(px(16.))
                .justify_center()
                .rounded_full()
                .bg(p.card)
                .child(icon(what, 11., color));
            ring(mark).top(px(-6.)).right(px(4.))
        });
        let count = (seen.unread > 0).then(|| {
            ring(count_pill(seen.unread, p))
                .bottom(px(-6.))
                .right(px(2.))
        });
        let view = cx.weak_entity();
        let profile = self.spaces[i].profile.clone();
        div()
            .id(ElementId::Name(format!("relay-{profile}").into()))
            .pressable(Role::Tab, with_unread(&seen.title(), seen.unread), p)
            .aria_selected(i == self.current)
            .relative()
            .flex()
            .flex_none()
            .w_full()
            .h(px(RELAY))
            .justify_center()
            .cursor_pointer()
            .child(edge)
            .child(face)
            .children(mark)
            .children(count)
            .tooltip(move |window, cx| {
                let menu = view.read_with(cx, |this, _| this.menu.clone());
                let menu = menu.ok().flatten().and_then(|m| m.upgrade());
                if menu.is_some_and(|m| m.focus_handle(cx).contains_focused(window, cx)) {
                    return cx.new(|_| gpui::EmptyView).into(); // it would hide the menu
                }
                let now = view.read_with(cx, |this, cx| {
                    let i = this.place(&profile)?;
                    Some((this.spaces[i].seen.title(), this.about(i, cx)))
                });
                let (title, lines) = now.ok().flatten().unwrap_or_default();
                Tooltip::element(move |_, _| {
                    let name = div().font_weight(FontWeight::SEMIBOLD).child(title.clone());
                    v_flex().gap_0p5().child(name).children(lines.clone())
                })
                .build(window, cx)
            })
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| this.choose(i, window, cx)),
            )
            .context_menu(self.menu(i, cx))
    }

    /// The relays in the settings.
    fn render_list(&mut self, p: Pal, cx: &mut Context<Self>) -> Div {
        let row = |i: usize, cx: &mut Context<Self>| {
            let title = self.spaces[i].seen.title();
            let about = self.about(i, cx).join(" · ");
            let menu = Button::new(("relay-menu", i))
                .icon(I::EllipsisVertical)
                .quiet(p)
                .accessibility_label(t!("Manage “%{name}”", name = title))
                .dropdown_menu_with_anchor(gpui::Anchor::TopRight, self.menu(i, cx));
            h_flex()
                .gap_3()
                .child(self.emblem(i, 32., p))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().text_color(p.fg).truncate().child(title))
                        .child(small(about, p).truncate()),
                )
                .child(menu)
                .into_any_element()
        };
        let mut rows: Vec<_> = (0..self.spaces.len()).map(|i| row(i, cx)).collect();
        let add = Button::new("relay-add")
            .icon(I::Plus)
            .label(t!("Add a relay"))
            .outline()
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.open_add(None, window, cx)),
            );
        rows.push(h_flex().child(add).into_any_element());
        card(rows, p)
    }

    /// The relay where we are in a call.
    fn in_call(&self, cx: &App) -> Option<(usize, Entity<ClosApp>)> {
        let calls = |(i, s): (usize, &Space)| {
            let app = s.app(cx)?;
            app.read(cx).call.is_some().then(|| (i, app.clone()))
        };
        self.spaces.iter().enumerate().find_map(calls)
    }

    /// Do something with the call in progress, wherever it is.
    fn call(&self, cx: &mut Context<Self>, act: impl FnOnce(&mut ClosApp, &mut Context<ClosApp>)) {
        if let Some((_, app)) = self.in_call(cx) {
            app.update(cx, act);
        }
    }
}

fn field_of(
    placeholder: impl Into<SharedString>,
    value: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    let placeholder = placeholder.into();
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(value.unwrap_or_default())
    })
}

/// Whether the rail shows; `closed`: the relay on screen is not open.
fn shows_rail(bar: RelayBar, several: bool, closed: bool) -> bool {
    match bar {
        RelayBar::WhenSeveral => several,
        RelayBar::Always => true,
        RelayBar::Never => several && closed,
    }
}

/// Where the one at `i` is, after `a` and `b` changed places.
fn moved(i: usize, a: usize, b: usize) -> usize {
    match i {
        _ if i == a => b,
        _ if i == b => a,
        _ => i,
    }
}

/// Stop the client of a profile to erase. Returns whether it has.
#[cfg(not(target_arch = "wasm32"))]
async fn stop(client: Option<ClientHandle>, cx: &mut gpui::AsyncWindowContext) -> bool {
    let Some(client) = client else { return true };
    let limit = std::time::Duration::from_secs(10);
    cx.background_executor()
        .spawn(async move { client.stop(limit) })
        .await
}

#[cfg(target_arch = "wasm32")]
async fn stop(client: Option<ClientHandle>, _: &mut gpui::AsyncWindowContext) -> bool {
    client.inspect(ClientHandle::terminate);
    true
}

impl Render for Relays {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let space = self.spaces.get(self.current);
        let app = space.and_then(|s| s.app(cx)).cloned();
        #[cfg(target_arch = "wasm32")]
        {
            let depth = app
                .as_ref()
                .map(|a| a.update(cx, |a, cx| a.depth(window, cx)));
            crate::page::set_depth(depth.unwrap_or_default());
        }
        let covered = covered(window);
        // where there is room for one thing, the rail goes with the
        // conversations
        let lists = app.as_ref().is_none_or(|a| a.read(cx).shows_list());
        let locked = self.locked(cx);
        let rail = (self.rail && !locked && (lists || !is_narrow(window)))
            .then(|| self.render_rail(p, cx));
        let content = match space {
            Some(s) => s.boot.clone().into_any_element(),
            None => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_color(p.muted_fg)
                .child(self.failed.clone().unwrap_or_default())
                .into_any_element(),
        };
        // the calls of the relays that are not on screen
        let here = |a: &Entity<ClosApp>| app.as_ref() == Some(a);
        let call = self.in_call(cx).filter(|(_, a)| !here(a));
        let call = call.map(|(_, a)| {
            a.update(cx, |a, cx| {
                let c = a.call.clone();
                c.map(|c| a.render_call_bar(&c, p, cx).into_any_element())
            })
        });
        let rings = app
            .as_ref()
            .is_some_and(|a| !a.read(cx).incoming.is_empty());
        let rings = |s: &&Space| !rings && s.seen.ringing;
        let rings = self
            .spaces
            .iter()
            .find(rings)
            .and_then(|s| s.app(cx))
            .cloned();
        if let Some(app) = &app {
            app.update(cx, |a, _| a.lock.called = rings.is_some());
        }
        let incoming = rings.filter(|_| !locked).and_then(|a| {
            a.update(cx, |a, cx| {
                a.render_incoming(p, cx).map(|b| b.into_any_element())
            })
        });
        v_flex()
            .size_full()
            .relative()
            .pt(covered.top)
            .pr(covered.right)
            .pb(covered.bottom)
            .pl(covered.left)
            .bg(p.bg)
            .text_color(p.fg)
            .key_context("ClosRelays")
            .on_action(
                cx.listener(|this, SwitchRelay(i): &SwitchRelay, window, cx| {
                    this.choose(*i, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleMute, _, cx| {
                this.call(cx, |app, _| {
                    let muted = app.call.as_ref().is_some_and(|c| c.muted);
                    app.client.send(Command::SetMuted(!muted));
                })
            }))
            .on_action(cx.listener(|this, _: &ToggleDeafen, _, cx| {
                this.call(cx, |app, _| {
                    let deafened = app.call.as_ref().is_some_and(|c| c.deafened);
                    app.client.send(Command::SetDeafened(!deafened));
                })
            }))
            .on_action(cx.listener(|this, _: &ToggleCamera, _, cx| {
                this.call(cx, |app, _| app.toggle_camera())
            }))
            .capture_key_down(
                cx.listener(|this, e, _, cx| this.call(cx, |app, cx| _ = app.talk_key_down(e, cx))),
            )
            .capture_key_up(
                cx.listener(|this, e, _, cx| this.call(cx, |app, cx| app.talk_key_up(e, cx))),
            )
            .child(self.watch(cx))
            .children(call.flatten())
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .children(rail)
                    .child(div().flex_1().min_w_0().h_full().child(content)),
            )
            .children(incoming)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_relay_on_screen_stays_there_when_places_change() {
        assert_eq!([0, 1, 2, 3].map(|i| moved(i, 1, 2)), [0, 2, 1, 3]);
    }

    #[test]
    fn the_rail_shows_with_several_relays_or_as_asked() {
        use RelayBar::*;
        let shown =
            |bar| [(false, false), (true, false), (true, true)].map(|(s, c)| shows_rail(bar, s, c));
        assert_eq!(shown(WhenSeveral), [false, true, true]);
        assert_eq!(shown(Always), [true; 3]);
        // there is no other way out of a relay that does not open
        assert_eq!(shown(Never), [false, false, true]);
    }

    #[test]
    fn a_relay_that_is_not_open_has_a_title() {
        let locked = Seen {
            state: State::Locked,
            ..Seen::default()
        };
        assert_eq!(locked.title(), "Locked relay");
        let named = Seen {
            title: Some("Chez Zoé".into()),
            ..locked
        };
        assert_eq!(named.title(), "Chez Zoé");
    }
}
