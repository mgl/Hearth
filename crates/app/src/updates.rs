//! Keeps the desktop app up to date: downloads a new version when there is
//! one, and tells that it is ready.

use crate::background;
use crate::i18n::say;
use gpui::*;
use gpui_component::{WindowExt, button::Button, notification::Notification};
use hearth_client::update::{self, Found};
use rust_i18n::t;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 3600);
/// After an error, twice as long each time.
const RETRY: Duration = Duration::from_secs(60);
/// How often the clock is read: a timer stops while the computer sleeps.
const TICK: Duration = Duration::from_secs(600);

/// The notice of a new version: one at a time.
struct Notice;

/// The version found, told in each window that opens.
static LATEST: Mutex<Option<Found>> = Mutex::new(None);

/// Look now, then once a day, while the setting is on.
pub(crate) fn follow(cx: &mut App) {
    if !update::ENABLED {
        return;
    }
    cx.spawn(async move |cx| {
        let mut retry = RETRY;
        loop {
            // off, or no name yet: soon, as that may change
            let mut wait = RETRY;
            if let Some(proxy) = cx.update(|cx| background::may_update(cx)) {
                let looked = cx.background_executor();
                match looked.spawn(async move { update::look(&proxy) }).await {
                    Ok(found) => {
                        retry = RETRY;
                        if cx.update(|cx| tell(found, cx)) {
                            wait = DAY;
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

/// Whether it may still install what was found.
fn tell(found: Option<Found>, cx: &mut App) -> bool {
    if background::may_update(cx).is_none() {
        forget();
        return false;
    }
    if found.is_some() && found != *LATEST.lock().unwrap() {
        *LATEST.lock().unwrap() = found;
        if let Some(window) = background::in_window(cx) {
            let _ = window.update(cx, |_, window, cx| remind(window, cx));
        }
    }
    true
}

/// Tell the version found, if any, in a window.
pub(crate) fn remind(window: &mut Window, cx: &mut App) {
    if let Some(found) = &*LATEST.lock().unwrap() {
        window.push_notification(notice(found), cx);
    }
}

/// Updates are no longer wanted.
pub(crate) fn forget() {
    update::forget();
    *LATEST.lock().unwrap() = None;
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
