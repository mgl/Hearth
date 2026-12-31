//! Whether this browser is woken when Hearth is closed ([`crate::wake`]): the
//! user turns it on for each relay, and the browser remembers it.

use super::*;
use crate::wake;
use hearth_client::{WakeAddress, WakeKey};

/// What came of asking the browser.
type Answer = anyhow::Result<Option<Box<WakeAddress>>>;

#[derive(Default)]
pub(super) struct Waking {
    /// What the relay wakes devices with, once connected.
    key: Option<WakeKey>,
    on: bool,
    /// The browser is being asked.
    busy: bool,
}

/// What a notification says when Hearth is closed, and nobody can read what
/// came.
fn says() -> String {
    t!("Something new came. Open Hearth to see it.").into()
}

impl HearthApp {
    /// The relay wakes devices with this key, or none.
    pub(super) fn wake_key(
        &mut self,
        key: Option<WakeKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.waking.key = key;
        if let Some(key) = key.filter(|_| wake::possible()) {
            let profile = self.notices.profile().to_string();
            let asked = async move { wake::current(&profile, &key, &says()).await };
            self.ask_browser(asked, false, window, cx);
        }
        cx.notify();
    }

    /// Where the relay said it wakes nobody.
    pub(super) fn not_woken(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wake(false, window, cx);
        let text = t!("This relay cannot wake this browser: it does not use its push service.");
        window.push_notification(Notification::error(text), cx);
    }

    fn ask_browser(
        &mut self,
        asked: impl Future<Output = Answer> + 'static,
        tell: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.waking.busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let asked = asked.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.waking.busy = false;
                let at = asked.unwrap_or_else(|e| {
                    tracing::warn!("waking this browser: {e:#}");
                    if tell {
                        let error = e.to_string();
                        let text = t!("This browser cannot be woken: %{error}", error = error);
                        window.push_notification(Notification::error(text), cx);
                    }
                    None
                });
                this.waking.on = at.is_some();
                tracing::debug!("ui: waking {}", this.waking.on);
                this.client.send(Command::WakeAt(at));
                cx.notify();
            });
        })
        .detach();
    }

    fn wake(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let profile = self.notices.profile().to_string();
        match self.waking.key {
            Some(key) if on => {
                // asks the user at once: a browser wants it while they click
                let asked = async move { wake::start(&profile, &key, &says()).await.map(Some) };
                self.ask_browser(asked, true, window, cx);
            }
            _ => {
                let asked = async move { wake::stop(&profile).await.map(|()| None) };
                self.ask_browser(asked, false, window, cx);
            }
        }
    }

    pub(super) fn wake_option(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        if !wake::possible() {
            return None;
        }
        let help = match self.waking.key {
            Some(_) => t!(
                "The push service of this browser learns when something comes for you, never from whom or what. The notification does not say it either, and muted conversations count too."
            ),
            None => t!("This relay wakes no devices."),
        };
        let text = (t!("Notify me when Hearth is closed"), help);
        let set = |this: &mut Self, on: bool, window: &mut Window, cx: &mut Context<Self>| {
            if this.waking.key.is_some() && !this.waking.busy {
                this.wake(on, window, cx)
            }
        };
        Some(self.option_in("alert-wake", text, self.waking.on, set, p, cx))
    }
}
