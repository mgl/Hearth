//! Keeps the desktop app up to date: downloads a new version when there is
//! one, and tells that it is ready.

use crate::app::HearthApp;
use crate::i18n::say;
use gpui::*;
use gpui_component::{WindowExt, button::Button, notification::Notification};
use hearth_client::update::{self, Found};
use rust_i18n::t;
use std::time::{Duration, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 3600);
/// After an error, twice as long each time.
const RETRY: Duration = Duration::from_secs(60);
/// How often the clock is read: a timer stops while the computer sleeps.
const TICK: Duration = Duration::from_secs(600);

/// The notice of a new version: one at a time.
struct Notice;

impl HearthApp {
    /// Look now, then once a day, while the setting is on.
    pub(crate) fn look_for_updates(&self, window: &Window, cx: &mut Context<Self>) {
        if !update::ENABLED {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let mut told = None;
            let mut retry = RETRY;
            // not before the first settings are saved: they say if it may
            while let Ok((on, proxy)) = this.read_with(cx, |this, _| {
                // this relay may not be the one where they were changed
                let s = this.client().together().settings();
                let on = s.as_ref().is_some_and(|s| s.updates) && this.is_set_up();
                (on, s.map(|s| s.proxy).unwrap_or_default())
            }) {
                // off, or no name yet: soon, as that may change
                let mut wait = if on { DAY } else { RETRY };
                if on {
                    match cx
                        .background_executor()
                        .spawn(async move { update::look(&proxy) })
                        .await
                    {
                        Ok(found) => {
                            retry = RETRY;
                            if found.is_some() && found != told {
                                told.clone_from(&found);
                                let _ = this.update_in(cx, |this, window, cx| {
                                    // turned off meanwhile
                                    if !this
                                        .client()
                                        .together()
                                        .settings()
                                        .is_some_and(|s| s.updates)
                                    {
                                        update::forget();
                                    } else if let Some(found) = found {
                                        window.push_notification(notice(&found), cx);
                                    }
                                });
                            }
                        }
                        Err(e) => {
                            tracing::warn!("could not look for updates: {e:#}");
                            wait = retry;
                            retry = (retry * 2).min(DAY);
                        }
                    }
                }
                let since = SystemTime::now();
                // an error: the clock went back
                while let Some(left) = wait.checked_sub(since.elapsed().unwrap_or(wait))
                    && !left.is_zero()
                {
                    cx.background_executor().timer(left.min(TICK)).await;
                }
            }
        })
        .detach();
    }
}

fn notice(found: &Found) -> Notification {
    let (text, label) = match found {
        Found::Ready(version) => (
            t!(
                "Hearth %{version} is ready, and installs at the next start.",
                version = version
            ),
            t!("Restart now"),
        ),
        Found::ByHand(version, why) => (
            t!(
                "Hearth %{version} is available. %{why}",
                version = version,
                why = say(why)
            ),
            t!("Download"),
        ),
    };
    let ready = matches!(found, Found::Ready(_));
    Notification::info(text)
        .id::<Notice>()
        // until it is answered or closed
        .autohide(false)
        .action(move |_, _, cx| {
            Button::new("update")
                .label(label.clone())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.dismiss(window, cx);
                    if ready {
                        update::now();
                        cx.quit();
                    } else {
                        cx.open_url(&update::page());
                    }
                }))
        })
}
