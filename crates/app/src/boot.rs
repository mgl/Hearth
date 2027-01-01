//! A relay's first content: it opens the profile, asks for the passphrase
//! of a profile that has one, then gives way to the app.

#[cfg(not(target_arch = "wasm32"))]
use crate::app::{Asked, Was};
use crate::app::{HearthApp, Start};
use gpui::{
    AnyView, App, ClickEvent, Context, Div, Entity, FontWeight, SharedString, Subscription, Task,
    Window, div, prelude::*, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Icon,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit_assets::IconName as I;
use hearth_client::{ClientHandle, Command, Locked, OtherVersion, Profiles, Together};
use rust_i18n::t;
use std::cell::RefCell;
use std::rc::Rc;

/// Starts the client of a profile ([`hearth_client::Profiles`]), with its
/// passphrase if it is known; errors as text.
pub type Starter = Rc<dyn Fn(&str, Option<String>, &mut App) -> Task<Result<ClientHandle, String>>>;
/// Runs when the client of a profile has started, before the app shows:
/// again if a backup takes the place of the profile.
pub type OnStart = Rc<RefCell<dyn FnMut(&str, &ClientHandle, &mut App)>>;

enum Stage {
    Opening,
    Unlock {
        input: Entity<InputState>,
        wrong: bool,
        busy: bool,
        _enter: Subscription,
    },
    /// Another version made it: it can only be erased, once `sure`.
    OtherVersion {
        sure: bool,
        busy: bool,
    },
    Failed(SharedString),
    Ready(Entity<HearthApp>),
}

/// What all the profiles are opened with.
#[derive(Clone)]
pub struct Opener {
    pub profiles: Profiles,
    pub start: Starter,
    pub on_start: OnStart,
    pub together: Together,
    /// See [`Start::relays`].
    pub relays: AnyView,
    pub relay_menu: AnyView,
    /// To try first (`HEARTH_PASSPHRASE`).
    pub passphrase: Option<String>,
}

pub struct Boot {
    profile: String,
    opener: Opener,
    /// What a new profile starts with.
    first: Vec<Command>,
    /// That of the backup it is about to take.
    restored: Option<String>,
    shown: bool,
    stage: Stage,
}

/// The profile is open.
pub struct Opened(pub Entity<HearthApp>);

impl gpui::EventEmitter<Opened> for Boot {}

impl Boot {
    pub fn new(
        profile: String,
        opener: Opener,
        first: Vec<Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut boot = Self {
            profile,
            opener,
            first,
            restored: None,
            shown: false,
            stage: Stage::Opening,
        };
        boot.open(None, window, cx);
        boot
    }

    /// It goes on as the window before this one left it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn again(
        profile: String,
        opener: Opener,
        was: Was,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut boot = Self {
            profile,
            opener,
            first: Vec::new(),
            restored: None,
            shown: false,
            stage: Stage::Opening,
        };
        match was {
            Was::Open(client, kept) => {
                let passphrase = boot.opener.together.passphrase();
                let app = boot.ready(client, passphrase, window, cx);
                app.update(cx, |app, cx| app.resume(*kept, cx));
                boot.stage = Stage::Ready(app);
            }
            Was::Closed { first, restored } => {
                (boot.first, boot.restored) = (first, restored);
                boot.open(None, window, cx);
            }
        }
        boot
    }

    /// The window is closed before the profile was opened.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn leave(&mut self) -> Was {
        Was::Closed {
            first: std::mem::take(&mut self.first),
            restored: self.restored.take(),
        }
    }

    pub fn app(&self) -> Option<&Entity<HearthApp>> {
        match &self.stage {
            Stage::Ready(app) => Some(app),
            _ => None,
        }
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn is_opening(&self) -> bool {
        matches!(self.stage, Stage::Opening)
    }

    pub fn is_locked(&self) -> bool {
        matches!(self.stage, Stage::Unlock { .. })
    }

    /// Whether the profile may open in a moment.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn is_busy(&self) -> bool {
        self.is_opening() || matches!(self.stage, Stage::Unlock { busy: true, .. })
    }

    /// It takes the place of another relay on screen (see
    /// [`HearthApp::come`]).
    pub fn come(&mut self, listing: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = true;
        match &self.stage {
            Stage::Ready(app) => app.update(cx, |app, cx| app.come(listing, window, cx)),
            Stage::Unlock { input, .. } => input.update(cx, |s, cx| s.focus(window, cx)),
            Stage::Opening | Stage::OtherVersion { .. } | Stage::Failed(_) => {}
        }
    }

    pub fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = false;
        if let Stage::Ready(app) = &self.stage {
            app.update(cx, |app, cx| app.go(window, cx));
        }
    }

    /// The view of a client that runs.
    fn ready(
        &self,
        client: ClientHandle,
        passphrase: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<HearthApp> {
        let start = Start {
            profile: self.profile.clone(),
            passphrase,
            shown: self.shown,
            given: !self.first.is_empty(),
            ready: false,
            relays: self.opener.relays.clone(),
            relay_menu: self.opener.relay_menu.clone(),
        };
        let app = cx.new(|cx| HearthApp::new(client, start, window, cx));
        #[cfg(not(target_arch = "wasm32"))]
        cx.subscribe_in(&app, window, |this, _, asked: &Asked, w, cx| {
            if let Asked::Restored = asked {
                this.stage = Stage::Opening;
                this.open(None, w, cx);
                cx.notify();
            }
        })
        .detach();
        app
    }

    /// Open the profile with the passphrase typed, or else with that of the
    /// others.
    fn open(&mut self, typed: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let was_typed = typed.is_some();
        let passphrase = typed
            .or_else(|| self.restored.take())
            .or_else(|| self.opener.together.passphrase())
            .or_else(|| self.opener.passphrase.clone());
        let started = (self.opener.start)(&self.profile, passphrase.clone(), cx);
        cx.spawn_in(window, async move |this, cx| {
            let started = started.await;
            this.update_in(cx, |this, window, cx| {
                this.started(started, passphrase, was_typed, window, cx)
            })
        })
        .detach();
    }

    /// A backup sealed with this takes the place of the profile.
    pub fn restores(&mut self, passphrase: String) {
        self.restored = Some(passphrase);
    }

    /// Another profile opened: its passphrase may open this one.
    pub fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Stage::Unlock { busy, .. } = &mut self.stage
            && !*busy
        {
            *busy = true;
            self.open(None, window, cx);
            cx.notify();
        }
    }

    fn started(
        &mut self,
        started: Result<ClientHandle, String>,
        passphrase: Option<String>,
        typed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stage = match started {
            Ok(client) => {
                let client = client.with(&self.opener.together);
                (self.opener.on_start.borrow_mut())(&self.profile, &client, cx);
                let app = self.ready(client.clone(), passphrase, window, cx);
                for c in self.first.drain(..) {
                    client.send(c);
                }
                cx.emit(Opened(app.clone()));
                Stage::Ready(app)
            }
            Err(e) => match Locked::of(&e) {
                Some(locked) => {
                    let wrong = typed && locked == Locked::WrongPassphrase;
                    let input = match std::mem::replace(&mut self.stage, Stage::Opening) {
                        Stage::Unlock { input, .. } => input,
                        _ => passphrase_input(window, cx),
                    };
                    let shown = self.shown;
                    input.update(cx, |s, cx| {
                        if wrong {
                            s.set_value("", window, cx);
                        }
                        if shown {
                            s.focus(window, cx);
                        }
                    });
                    let enter = cx.subscribe_in(&input, window, |this, _, ev, window, cx| {
                        if let InputEvent::PressEnter { .. } = ev {
                            this.unlock(window, cx);
                        }
                    });
                    // the browser end-to-end test waits for this line
                    tracing::debug!("ui: locked");
                    Stage::Unlock {
                        input,
                        wrong,
                        busy: false,
                        _enter: enter,
                    }
                }
                None if OtherVersion::is(&e) => {
                    tracing::debug!("ui: profile of another version");
                    Stage::OtherVersion {
                        sure: false,
                        busy: false,
                    }
                }
                None => {
                    tracing::error!("hearth: could not start: {e}");
                    Stage::Failed(t!("Hearth could not start: %{error}", error = e).into())
                }
            },
        };
        cx.notify();
    }

    /// Asks once more, then erases the profile and opens a new one.
    fn start_afresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::OtherVersion { sure, busy } = &mut self.stage else {
            return;
        };
        cx.notify();
        if !std::mem::replace(sure, true) || std::mem::replace(busy, true) {
            return;
        }
        let (profiles, profile) = (self.opener.profiles.clone(), self.profile.clone());
        cx.spawn_in(window, async move |this, cx| {
            let erased = profiles.erase(&profile).await;
            this.update_in(cx, |this, window, cx| {
                match erased {
                    Ok(()) => {
                        this.stage = Stage::Opening;
                        this.open(None, window, cx);
                    }
                    Err(e) => {
                        tracing::error!("could not erase a profile: {e:#}");
                        let e = format!("{e:#}");
                        let e = t!("Hearth could not start: %{error}", error = e);
                        this.stage = Stage::Failed(e.into());
                    }
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn keep(&mut self, cx: &mut Context<Self>) {
        if let Stage::OtherVersion { sure, busy: false } = &mut self.stage {
            *sure = false;
            cx.notify();
        }
    }

    fn other_version(&self, sure: bool, busy: bool, cx: &mut Context<Self>) -> Div {
        let (title, why) = match sure {
            false => (
                t!("This profile comes from another version of Hearth"),
                t!(
                    "It is not damaged, but this version cannot read it. The version that made it \
                     still can."
                ),
            ),
            true => (
                t!("Erase this profile?"),
                t!(
                    "Its identity, contacts, groups and messages go from this device for good. Your \
                     friends will have to add you again."
                ),
            ),
        };
        let go = cx.listener(|this, _: &ClickEvent, window, cx| this.start_afresh(window, cx));
        let buttons = h_flex().gap_2();
        let buttons = match sure {
            false => buttons.child(
                Button::new("start-afresh")
                    .label(t!("Start afresh…"))
                    .outline()
                    .on_click(go),
            ),
            true => buttons
                .child(
                    Button::new("keep")
                        .label(t!("Cancel"))
                        .outline()
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.keep(cx))),
                )
                .child(
                    Button::new("erase")
                        .label(t!("Erase and start afresh"))
                        .danger()
                        .loading(busy)
                        .on_click(go),
                ),
        };
        in_place_of_all(I::TriangleAlert, title, why, cx, |d| d.child(buttons))
    }

    fn unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Unlock { input, busy, .. } = &mut self.stage else {
            return;
        };
        let passphrase = input.read(cx).value().to_string();
        if *busy || passphrase.is_empty() {
            return;
        }
        *busy = true;
        self.open(Some(passphrase), window, cx);
        cx.notify();
    }
}

impl Render for Boot {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (bg, muted_fg) = (t.background, t.muted_foreground);
        let screen = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(bg)
            .text_color(muted_fg);
        match &self.stage {
            Stage::Ready(app) => div().size_full().child(app.clone()),
            Stage::Opening => screen.child(t!("Opening profile…")),
            Stage::OtherVersion { sure, busy } => self.other_version(*sure, *busy, cx),
            Stage::Failed(e) => screen.child(e.clone()),
            Stage::Unlock {
                input, wrong, busy, ..
            } => lock_screen(
                (input, *wrong, *busy),
                None,
                cx.listener(|this, _: &ClickEvent, window, cx| this.unlock(window, cx)),
                cx,
            ),
        }
    }
}

/// Asks for the passphrase, in place of everything: what was typed, whether
/// the last one was wrong, and whether this one is being tried.
pub(crate) fn lock_screen(
    (input, wrong, busy): (&Entity<InputState>, bool, bool),
    note: Option<SharedString>,
    unlock: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let t = cx.theme();
    let title = t!("Hearth is locked");
    let ask = t!("Type the passphrase of this profile to open it.");
    in_place_of_all(I::Lock, title, ask, cx, |d| {
        d.children(note.map(|n| div().text_sm().text_color(t.foreground).child(n)))
            .child(Input::new(input).mask_toggle())
            .when(wrong, |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(t.danger)
                        .child(t!("Wrong passphrase.")),
                )
            })
            .child(
                Button::new("unlock")
                    .label(t!("Unlock"))
                    .primary()
                    .loading(busy)
                    .on_click(unlock),
            )
    })
}

/// A screen with nothing else than an icon, a title, a text and what `rest`
/// adds under them.
fn in_place_of_all(
    icon: I,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &App,
    rest: impl FnOnce(Div) -> Div,
) -> Div {
    let t = cx.theme();
    let title = div()
        .text_xl()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.foreground)
        .child(title.into());
    let text = div().text_sm().child(text.into());
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .px_4()
        .bg(t.background)
        .text_color(t.muted_foreground)
        .child(rest(
            v_flex()
                .w_full()
                .max_w(px(360.))
                .gap_4()
                .child(Icon::new(icon).size(px(28.)).text_color(t.foreground))
                .child(v_flex().gap_1().child(title).child(text)),
        ))
}

/// Where the passphrase is typed.
pub(crate) fn passphrase_input(window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(t!("Passphrase"))
    })
}
