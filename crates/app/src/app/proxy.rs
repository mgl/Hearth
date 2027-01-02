//! The proxy to reach the relay through: in the settings, and among the first
//! questions, as some networks let nothing else out.

use super::*;
use gpui_component::radio::Radio;

const ADDRESS: &str = "proxy.example.com:3128";

/// What is chosen and typed; it takes effect by itself.
pub(super) struct ProxyForm {
    client: ClientHandle,
    /// In use.
    saved: ProxySettings,
    mode: ProxyMode,
    address: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    error: Option<SharedString>,
    /// Whether it has its own button to use what is typed; the dialog around it
    /// does it otherwise.
    button: bool,
    _subs: Vec<Subscription>,
}

/// The settings now in use.
pub(super) struct ProxyChanged(ProxySettings);

impl gpui::EventEmitter<ProxyChanged> for ProxyForm {}

impl ProxyForm {
    fn new(
        client: ClientHandle,
        saved: ProxySettings,
        button: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut field = |value: &str, example: Cow<'static, str>, masked| {
            let value = value.to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(example)
                    .masked(masked)
                    .default_value(value)
            })
        };
        let address = field(&saved.address, ADDRESS.into(), false);
        let user = field(&saved.user, t!("If the proxy asks for one"), false);
        let password = field(&saved.password, "".into(), true);
        let subs = [&address, &user, &password].map(|f| {
            cx.subscribe(f, |this, _, e, cx| match e {
                InputEvent::PressEnter { .. } => {
                    this.apply(cx);
                }
                InputEvent::Change => cx.notify(), // the button shows
                _ => {}
            })
        });
        Self {
            client,
            mode: saved.mode,
            saved,
            address,
            user,
            password,
            error: None,
            button,
            _subs: subs.into(),
        }
    }

    fn typed(&self, cx: &App) -> ProxySettings {
        let text = |f: &Entity<InputState>| f.read(cx).value().to_string();
        ProxySettings {
            mode: self.mode,
            address: text(&self.address).trim().into(),
            user: text(&self.user).trim().into(),
            password: text(&self.password),
        }
    }

    fn choose(&mut self, mode: ProxyMode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.error = None;
        // this one waits for its address
        if mode != ProxyMode::Manual || self.typed(cx).server().is_some() {
            self.apply(cx);
        }
        cx.notify();
    }

    /// Use what is chosen from now on. Returns whether it can be.
    pub(super) fn apply(&mut self, cx: &mut Context<Self>) -> bool {
        let typed = self.typed(cx);
        cx.notify();
        if typed.mode == ProxyMode::Manual && typed.server().is_none() {
            self.error = Some(t!("Type the address of an HTTP proxy and its port.").into());
            return false;
        }
        self.error = None;
        if typed != self.saved {
            self.client.send(Command::SetProxy(typed.clone()));
            self.saved = typed.clone();
            cx.emit(ProxyChanged(typed));
        }
        true
    }
}

impl Render for ProxyForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let helps = [
            t!(
                "Clos connects directly when it can, or else through the proxy set on this \
                     computer."
            ),
            t!("Clos connects directly, even if this computer has a proxy."),
            t!(
                "Everything goes through this proxy. Calls may lag more than with a direct \
                     connection."
            ),
        ];
        let help = match self.mode {
            ProxyMode::System => 0,
            ProxyMode::Off => 1,
            ProxyMode::Manual => 2,
        };
        let modes = [
            (
                ProxyMode::System,
                "proxy-system",
                t!("Same as this computer"),
            ),
            (ProxyMode::Off, "proxy-off", t!("No proxy")),
            (ProxyMode::Manual, "proxy-manual", t!("Another proxy")),
        ];
        let modes = modes.map(|(mode, id, label)| {
            Radio::new(id)
                .label(SharedString::from(label))
                .checked(self.mode == mode)
                .on_click(cx.listener(move |this, _: &bool, _, cx| this.choose(mode, cx)))
        });
        v_flex()
            .w_full()
            .gap_3()
            .child(v_flex().gap_2().children(modes))
            .child(small(among(help, helps), p))
            .when(self.mode == ProxyMode::Manual, |d| {
                let apply = Button::new("proxy-use")
                    .label(t!("Use this proxy"))
                    .primary()
                    .disabled(self.typed(cx) == self.saved)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.apply(cx);
                    }));
                let error = self
                    .error
                    .clone()
                    .map(|e| div().text_sm().text_color(p.danger).child(e));
                d.child(entry(t!("Address"), Input::new(&self.address), p).children(error))
                    .child(
                        entry(t!("User name"), Input::new(&self.user), p).child(small(
                            t!("For a Windows account, type its domain too: DOMAIN\\name."),
                            p,
                        )),
                    )
                    .child(entry(
                        t!("Password"),
                        Input::new(&self.password).mask_toggle(),
                        p,
                    ))
                    .when(self.button, |d| d.child(h_flex().child(apply)))
            })
    }
}

impl ClosApp {
    pub(super) fn proxy_form(
        &self,
        button: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ProxyForm> {
        let (client, saved) = (self.client.clone(), self.proxy.clone());
        let form = cx.new(|cx| ProxyForm::new(client, saved, button, window, cx));
        cx.subscribe(&form, |this, _, ProxyChanged(proxy), _| {
            this.proxy = proxy.clone();
        })
        .detach();
        form
    }
}
