//! The window's first content: it opens the profile, asks for the
//! passphrase of a profile that has one, then gives way to the app.

use gpui::{
    AnyView, App, ClickEvent, Context, Div, Entity, FontWeight, SharedString, Subscription, Task,
    Window, div, prelude::*, px,
};
use gpui_component::{
    ActiveTheme, Icon,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit_assets::IconName as I;
use hearth_client::{ClientHandle, Locked};
use rust_i18n::t;
use std::rc::Rc;

/// Starts the client, with the passphrase if one was typed; errors as text.
pub type Starter = Rc<dyn Fn(Option<String>, &mut App) -> Task<Result<ClientHandle, String>>>;
/// Runs when the client has started, before the app shows: again if a backup
/// takes the place of the profile.
pub type OnStart = Box<dyn FnMut(&ClientHandle, &mut Window, &mut App)>;

enum Stage {
    Opening,
    Unlock {
        input: Entity<InputState>,
        wrong: bool,
        busy: bool,
        _enter: Subscription,
    },
    Failed(SharedString),
    Ready(AnyView),
}

pub struct Boot {
    start: Starter,
    on_start: OnStart,
    stage: Stage,
}

impl Boot {
    pub fn new(
        start: Starter,
        on_start: OnStart,
        passphrase: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut boot = Self {
            start,
            on_start,
            stage: Stage::Opening,
        };
        boot.open(passphrase, window, cx);
        boot
    }

    fn open(&mut self, passphrase: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let started = (self.start)(passphrase, cx);
        cx.spawn_in(window, async move |this, cx| {
            let started = started.await;
            this.update_in(cx, |this, window, cx| this.started(started, window, cx))
        })
        .detach();
    }

    fn started(
        &mut self,
        started: Result<ClientHandle, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stage = match started {
            Ok(client) => {
                (self.on_start)(&client, window, cx);
                let app = cx.new(|cx| crate::app::HearthApp::new(client, window, cx));
                #[cfg(not(target_arch = "wasm32"))]
                cx.subscribe_in(&app, window, |this, _, _: &crate::app::Restored, w, cx| {
                    this.stage = Stage::Opening;
                    this.open(None, w, cx);
                    cx.notify();
                })
                .detach();
                Stage::Ready(app.into())
            }
            Err(e) => match Locked::of(&e) {
                Some(locked) => {
                    let wrong = locked == Locked::WrongPassphrase;
                    let input = match std::mem::replace(&mut self.stage, Stage::Opening) {
                        Stage::Unlock { input, .. } => input,
                        _ => passphrase_input(window, cx),
                    };
                    input.update(cx, |s, cx| {
                        if wrong {
                            s.set_value("", window, cx);
                        }
                        s.focus(window, cx);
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
                None => {
                    tracing::error!("hearth: could not start: {e}");
                    Stage::Failed(t!("Hearth could not start: %{error}", error = e).into())
                }
            },
        };
        cx.notify();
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
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .px_4()
        .bg(t.background)
        .text_color(t.muted_foreground)
        .child(
            v_flex()
                .w_full()
                .max_w(px(360.))
                .gap_4()
                .child(Icon::new(I::Lock).size(px(28.)).text_color(t.foreground))
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.foreground)
                                .child(t!("Hearth is locked")),
                        )
                        .child(
                            div()
                                .text_sm()
                                .child(t!("Type the passphrase of this profile to open it.")),
                        ),
                )
                .children(note.map(|n| div().text_sm().text_color(t.foreground).child(n)))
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
                ),
        )
}

/// Where the passphrase is typed.
pub(crate) fn passphrase_input(window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(t!("Passphrase"))
    })
}
