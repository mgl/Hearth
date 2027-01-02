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

/// How one gets to a relay.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// By the link of someone who is there.
    Invited,
    Alone,
}

pub(in crate::app) struct SetupDialog {
    pub(super) name: Entity<InputState>,
    /// The link that opened the app: nothing else is asked than a name.
    invitation: Option<Link>,
    way: Way,
    link: Entity<InputState>,
    relay: Entity<InputState>,
    /// Shown when asked for.
    proxy: Option<Entity<ProxyForm>>,
    /// Start with the computer (desktop).
    login: bool,
    error: Option<SharedString>,
}

/// Go through the proxy typed, if any. Returns whether it can be used.
fn use_proxy(form: Option<&Entity<ProxyForm>>, cx: &mut Context<ClosApp>) -> bool {
    form.is_none_or(|form| form.update(cx, |form, cx| form.apply(cx)))
}

impl ClosApp {
    /// The first questions, perhaps asked by a link.
    pub(in crate::app) fn open_setup(
        &mut self,
        link: Option<Link>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // the link may come while they are being answered
        let (name, proxy) = match &self.modal {
            Some(Modal::Setup(d)) => (typed(&d.name, cx), d.proxy.clone()),
            _ => (self.display_name.clone(), None),
        };
        let relay = self.relay.as_ref().map(|r| r.addr.clone());
        // without a relay, it does not say where to go
        let (invitation, link) = match link {
            Some(l) if l.relay().is_some() || relay.is_some() => (Some(l), None),
            link => (None, link.map(|l| l.link())),
        };
        let example = clos_client::page("invite/#add/7Hq3…");
        let dialog = SetupDialog {
            name: Self::text_input(t!("Your name"), Some(name), window, cx),
            invitation,
            way: Way::Invited,
            link: Self::text_input(example, link, window, cx),
            relay: Self::text_input("relay.example.org:7443", relay, window, cx),
            proxy,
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
        let name = typed(&d.name, cx);
        let relay = self.way_typed(d, cx);
        d.error = if name.is_empty() {
            Some(t!("Type the name your friends will see.").into())
        } else {
            self.refused(d.way, &relay).map(Into::into)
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
        // where to say hello
        if let Some(Link::Contact(i)) = Link::parse(&relay)
            && i.id != self.me
            && !self.is_elsewhere(&Link::Contact(i.clone()))
        {
            self.select(Some(ConvId::Direct(i.id)), None, window, cx);
        }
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
        let label = t!("Start Clos when I log in");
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

    /// The link or the relay given.
    fn way_typed(&self, d: &SetupDialog, cx: &App) -> String {
        match (&d.invitation, d.way) {
            (Some(link), _) => link.link(),
            (None, Way::Invited) => typed(&d.link, cx),
            (None, Way::Alone) => typed(&d.relay, cx),
        }
    }

    /// Why what was typed leads to no relay, if it does not. Each field takes
    /// what belongs in the other.
    fn refused(&self, way: Way, typed: &str) -> Option<Cow<'static, str>> {
        if typed.is_empty() {
            return match way {
                _ if self.relay.is_some() => None,
                Way::Invited => Some(t!("Paste the link a friend sent you.")),
                Way::Alone => Some(t!("Type the address of a relay.")),
            };
        }
        match (Link::parse(typed), way) {
            (Some(link), _) => (link.relay().is_none() && self.relay.is_none())
                .then(|| t!("This link does not say on which relay they are.")),
            (None, _) if Relay::parse(typed).is_some() => None,
            (None, Way::Invited) => Some(t!("This is not an invite link.")),
            (None, Way::Alone) => Some(t!("This is not the address of a relay.")),
        }
    }

    /// Who invites us, and where.
    fn invitation(&self, link: &Link, p: Pal, cx: &mut Context<Self>) -> Div {
        let relay = link.relay().or(self.relay.as_ref());
        let relay = relay.map_or_default(|r| r.addr.clone());
        let text = match link {
            Link::Contact(i) if i.name.is_empty() => {
                t!("You are invited to the relay %{relay}.", relay = relay)
            }
            Link::Contact(i) => t!(
                "%{name} invites you to the relay %{relay}.",
                name = i.name,
                relay = relay
            ),
            Link::Group(i) => t!(
                "You are invited to the group “%{name}”, on the relay %{relay}.",
                name = i.name,
                relay = relay
            ),
        };
        let other = Button::new("setup-other")
            .label(t!("Not this invitation"))
            .link()
            .small()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(Modal::Setup(d)) = &mut this.modal {
                    d.invitation = None;
                }
                cx.notify();
            }));
        v_flex()
            .gap_2()
            .p_3()
            .rounded(p.radius)
            .bg(p.muted)
            .child(div().text_sm().text_color(p.fg).child(said(text)))
            .child(h_flex().child(other))
    }

    /// The two ways to a relay, and what the one chosen asks.
    fn ways(&self, d: &SetupDialog, p: Pal, cx: &mut Context<Self>) -> Div {
        let tile = |way: Way, what: I, label: Cow<'static, str>, cx: &mut Context<Self>| {
            let chosen = d.way == way;
            h_flex()
                .id(("setup-way", way as usize))
                .pressable(Role::RadioButton, label.clone(), p)
                .aria_toggled(chosen.into())
                .flex_1()
                .min_w_0()
                .gap_2()
                .p_3()
                .rounded(p.radius)
                .border_1()
                .border_color(if chosen { p.primary } else { p.border })
                .cursor_pointer()
                .text_sm()
                .child(icon(what, 18., if chosen { p.primary } else { p.muted_fg }))
                .child(div().flex_1().min_w_0().child(label))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if let Some(Modal::Setup(d)) = &mut this.modal {
                        (d.way, d.error) = (way, None);
                        let next = if way == Way::Invited {
                            &d.link
                        } else {
                            &d.relay
                        };
                        next.update(cx, |s, cx| s.focus(window, cx));
                    }
                    cx.notify();
                }))
        };
        let tiles = h_flex()
            .gap_2()
            .items_stretch()
            .child(tile(Way::Invited, I::Link, t!("I have an invite link"), cx))
            .child(tile(Way::Alone, I::Server, t!("I have no link"), cx));
        let helps = [
            t!("A friend sent it to you: it adds them, and brings you to their relay."),
            t!(
                "Friends who talk together share a relay, a small server that one of them \
                 runs. It carries what you say, and cannot read it."
            ),
        ];
        let help = among((d.way == Way::Alone).into(), helps);
        let guide = Button::new("setup-guide")
            .label(t!("Set up a relay"))
            .link()
            .small();
        let asked = match d.way {
            Way::Invited => {
                let link = v_flex()
                    .gap_1()
                    .child(Input::new(&d.link).aria_label(t!("Invite link")))
                    .child(small(help, p))
                    // the room of the guide, which the other way shows
                    .child(
                        h_flex()
                            .invisible()
                            .child(guide.disabled(true).tab_stop(false)),
                    );
                field(t!("Invite link"), link, p)
            }
            Way::Alone => {
                let guide =
                    guide.on_click(|_, _, cx| cx.open_url(&clos_client::page("start/relay/")));
                let relay = v_flex()
                    .gap_1()
                    .child(Input::new(&d.relay).aria_label(t!("Address of the relay")))
                    .child(small(help, p))
                    .child(h_flex().child(guide));
                field(t!("Address of the relay"), relay, p)
            }
        };
        v_flex().gap_4().child(tiles).child(asked)
    }

    /// This device becomes one of an identity that is on the relay given.
    fn join_from_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Setup(d)) = &self.modal else {
            return;
        };
        let (given, form) = (self.way_typed(d, cx), d.proxy.clone());
        if !use_proxy(form.as_ref(), cx) {
            return;
        }
        // of a link, the relay alone: that identity may know who it is about
        let relay = match Link::parse(&given) {
            Some(link) => link.relay().cloned().map(Relay::portable),
            None => Relay::parse(&given),
        };
        if let Some(relay) = relay {
            self.use_relay(&relay.to_string(), cx);
        }
        self.open_join(window, cx)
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
        let link = Button::new("setup-join")
            .label(t!("Link to my other device"))
            .outline()
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.join_from_setup(window, cx)),
            );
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
            .titled(t!("Welcome to Clos"))
            // nothing works without a name and a relay
            .close_button(false)
            .overlay_closable(false)
            .on_cancel(|_, _, _| false)
            .body(
                v_flex()
                    .gap_4()
                    .child(note(
                        t!("No account, no email: your identity is a key made on this device."),
                        p,
                    ))
                    .child(entry(t!("Display name"), Input::new(&d.name), p))
                    .map(|v| match &d.invitation {
                        Some(link) => v.child(self.invitation(link, p, cx)),
                        None if crate::asks_relay() => v.child(self.ways(d, p, cx)),
                        None => v,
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
                            t!("Already on Clos?"),
                            h_flex()
                                .flex_wrap()
                                .gap_2()
                                .child(link)
                                .child(restore)
                                .map(|d| {
                                    #[cfg(not(target_arch = "wasm32"))]
                                    let d =
                                        d.child(Self::restore_online("setup-restore-online", cx));
                                    d
                                }),
                            p,
                        ))
                    }),
            )
            .footer(DialogFooter::new().child(Self::accept_button(t!("Start"), cx).primary()))
    }
}
