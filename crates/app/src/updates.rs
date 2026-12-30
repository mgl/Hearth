//! Keeps the desktop app up to date: downloads a new version when there is
//! one, and tells that it is ready.

use crate::background;
use crate::i18n::say;
use gpui::*;
use gpui_component::{WindowExt, button::Button, notification::Notification};
use hearth_client::update::{self, Found};
use rust_i18n::t;
use std::borrow::Cow;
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

/// Where the last look for a new version is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Look {
    NotYet,
    Now,
    /// When it ended.
    Done(SystemTime),
    Failed,
}

static LOOK: Mutex<Look> = Mutex::new(Look::NotYet);

/// The last look, and the version found.
pub(crate) fn state() -> (Look, Option<Found>) {
    (*LOOK.lock().unwrap(), LATEST.lock().unwrap().clone())
}

fn set_look(look: Look, cx: &mut App) {
    *LOOK.lock().unwrap() = look;
    // the settings show it
    if let Some(window) = background::in_window(cx) {
        let _ = window.update(cx, |_, window, _| window.refresh());
    }
}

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
            match look(true, cx).await {
                Some(true) => {
                    retry = RETRY;
                    wait = DAY;
                }
                Some(false) => {
                    wait = retry;
                    retry = (retry * 2).min(DAY);
                }
                None => {}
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

/// Look now: the user asks, from where the answer shows.
pub(crate) fn look_now(cx: &mut App) {
    // once this click is over: `look` reads the app
    cx.spawn(async move |cx| look(false, cx).await).detach();
}

/// Look for a new version, and tell it if `notify`. Whether that worked, `None`
/// when it may not look, or already does.
async fn look(notify: bool, cx: &mut AsyncApp) -> Option<bool> {
    let proxy = cx.update(|cx| {
        let proxy = background::may_update(cx)?;
        if *LOOK.lock().unwrap() == Look::Now {
            return None;
        }
        set_look(Look::Now, cx);
        Some(proxy)
    })?;
    let looked = cx.background_executor();
    let looked = looked.spawn(async move { update::look(&proxy) }).await;
    cx.update(|cx| match looked {
        Ok(found) => {
            let kept = tell(found, notify, cx);
            let done = Look::Done(SystemTime::now());
            set_look(if kept { done } else { Look::NotYet }, cx);
            kept.then_some(true)
        }
        Err(e) => {
            tracing::warn!("could not look for updates: {e:#}");
            set_look(Look::Failed, cx);
            Some(false)
        }
    })
}

/// Whether it may still install what was found.
fn tell(found: Option<Found>, notify: bool, cx: &mut App) -> bool {
    if background::may_update(cx).is_none() {
        forget();
        return false;
    }
    if found.is_some() && found != *LATEST.lock().unwrap() {
        *LATEST.lock().unwrap() = found;
        if notify && let Some(window) = background::in_window(cx) {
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

/// Install the version found, or show where to download it.
pub(crate) fn take(found: &Found, cx: &mut App) {
    if matches!(found, Found::Ready(_)) {
        update::now();
        cx.quit();
    } else {
        cx.open_url(&update::page());
    }
}

/// What is said of a version found, and the button that goes with it.
pub(crate) fn told(found: &Found) -> (Cow<'static, str>, Cow<'static, str>) {
    match found {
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
    }
}

fn notice(found: &Found) -> Notification {
    let (text, label) = told(found);
    let found = found.clone();
    Notification::info(text)
        .id::<Notice>()
        // until it is answered or closed
        .autohide(false)
        .action(move |_, _, cx| {
            let found = found.clone();
            Button::new("update")
                .label(label.clone())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.dismiss(window, cx);
                    take(&found, cx);
                }))
        })
}
