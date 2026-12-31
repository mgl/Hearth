//! The first launch: a name, a relay, or the profile one already has.

use super::*;
use crate::app::proxy::ProxyForm;
use gpui_component::switch::Switch;

pub(in crate::app) fn relay_example() -> Cow<'static, str> {
    t!("relay.example.org:7443, or an invite link")
}

pub(in crate::app) fn relay_help() -> Cow<'static, str> {
    t!(
        "The server that carries your encrypted messages and calls. Use the same one as your \
         contacts: ask the friend who invited you, or run your own."
    )
}

/// The browser has its own.
const ASKS_PROXY: bool = cfg!(not(target_arch = "wasm32"));

pub(in crate::app) struct SetupDialog {
    pub(super) name: Entity<InputState>,
    relay: Entity<InputState>,
    /// Shown when asked for.
    proxy: Option<Entity<ProxyForm>>,
    /// Start with the computer (desktop).
    login: bool,
    error: Option<SharedString>,
}

/// Go through the proxy typed, if any. Returns whether it can be used.
fn use_proxy(form: Option<&Entity<ProxyForm>>, cx: &mut Context<HearthApp>) -> bool {
    form.is_none_or(|form| form.update(cx, |form, cx| form.apply(cx)))
}

impl HearthApp {
    pub(in crate::app) fn open_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let relay = self.relay.as_ref().map(|r| r.addr.clone());
        let name = Some(self.display_name.clone());
        let dialog = SetupDialog {
            name: Self::text_input(t!("Your name"), name, window, cx),
            relay: Self::text_input(relay_example(), relay, window, cx),
            proxy: None,
            #[cfg(not(target_arch = "wasm32"))]
            login: crate::autostart::is_on(),
            #[cfg(target_arch = "wasm32")]
            login: false,
            error: None,
        };
        self.open_modal(Modal::Setup(dialog), window, cx);
    }

    pub(super) fn apply_setup(
        &mut self,
        d: &mut SetupDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (name, relay) = (typed(&d.name, cx), typed(&d.relay, cx));
        d.error = if name.is_empty() {
            Some(t!("Type the name your friends will see.").into())
        } else if relay.is_empty() && self.relay.is_none() {
            Some(t!("Type the address of a relay, or paste the link a friend sent you.").into())
        } else {
            None
        };
        if d.error.is_some() || !fits(&name, MAX_PERSON_NAME, window, cx) {
            return false;
        }
        // first: the relay is then not reached another way
        if !use_proxy(d.proxy.as_ref(), cx) {
            return false;
        }
        if name != self.display_name {
            self.client.send(Command::SetDisplayName(name));
        }
        self.use_relay(&relay, cx);
        #[cfg(not(target_arch = "wasm32"))]
        if d.login != crate::autostart::is_on() {
            crate::app::settings::set_autostart(d.login, window, cx);
        }
        #[cfg(target_arch = "wasm32")]
        crate::web::keep_profile();
        true
    }

    /// Whether to start with the computer.
    fn login_switch(on: bool, cx: &mut Context<Self>) -> Div {
        let label = t!("Start Hearth when I log in");
        let switch = Switch::new("setup-login")
            .checked(on)
            .accessibility_label(label.clone())
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                if let Some(Modal::Setup(d)) = &mut this.modal {
                    d.login = *on;
                }
                cx.notify();
            }));
        let label = div().flex_1().min_w_0().text_sm().child(label);
        h_flex().gap_4().child(label).child(switch)
    }

    fn show_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.proxy_form(false, window, cx);
        if let Some(Modal::Setup(d)) = &mut self.modal {
            d.proxy = Some(form);
        }
        cx.notify();
    }

    pub(super) fn setup_dialog(
        &self,
        dialog: Dialog,
        d: &SetupDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let (relay, form) = (d.relay.clone(), d.proxy.clone());
        let link = Button::new("setup-join")
            .label(t!("Link to my other device"))
            .outline()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if !use_proxy(form.as_ref(), cx) {
                    return;
                }
                // both devices use the same relay
                this.use_relay(&typed(&relay, cx), cx);
                this.open_join(window, cx)
            }));
        let restore = Button::new("setup-restore")
            .label(t!("Restore a backup"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.pick_backup(window, cx)));
        let proxy = Button::new("setup-proxy")
            .label(t!("Set a proxy…"))
            .link()
            .small()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.show_proxy(window, cx)));
        dialog
            .titled(t!("Welcome to Hearth"))
            .body(
                v_flex()
                    .gap_4()
                    .child(note(
                        t!("No account, no email: your identity is a key made on this device."),
                        p,
                    ))
                    .child(entry(t!("Display name"), Input::new(&d.name), p))
                    .when(crate::asks_relay(), |v| {
                        let relay = v_flex()
                            .gap_1()
                            .child(Input::new(&d.relay).aria_label(t!("Relay")))
                            .child(small(relay_help(), p));
                        v.child(field(t!("Relay"), relay, p))
                    })
                    .children(refusal(d.error.clone(), p))
                    .when(ASKS_PROXY, |v| match &d.proxy {
                        Some(form) => v.child(field(t!("Proxy"), form.clone(), p)),
                        None => v.child(h_flex().child(proxy)),
                    })
                    .when(cfg!(not(target_arch = "wasm32")), |v| {
                        v.child(Self::login_switch(d.login, cx))
                    })
                    .when(self.is_new(), |v| {
                        v.child(div().h_px().bg(p.border)).child(field(
                            t!("Already on Hearth?"),
                            h_flex().flex_wrap().gap_2().child(link).child(restore),
                            p,
                        ))
                    }),
            )
            .footer(DialogFooter::new().child(Self::accept_button(t!("Start"), cx).primary()))
    }
}
