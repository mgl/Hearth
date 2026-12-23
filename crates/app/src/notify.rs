//! System notifications: GPUI's on the desktop, the page's in the browser.

use async_channel::{Receiver, Sender};
use gpui::{App, SystemNotification, SystemNotificationResponse};

/// The user's clicks on notifications.
pub fn responses(cx: &App) -> Receiver<SystemNotificationResponse> {
    let (tx, rx) = async_channel::unbounded();
    listen(tx, cx);
    rx
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::*;

    pub fn listen(tx: Sender<SystemNotificationResponse>, cx: &App) {
        cx.on_system_notification_response(move |r, _| {
            let _ = tx.try_send(r);
        });
    }

    pub fn show(mut n: SystemNotification, cx: &App) {
        // Linux desktops read markup in the body: what a peer writes is text
        if cfg!(target_os = "linux") {
            let body = n.body.replace('&', "&amp;").replace('<', "&lt;");
            n.body = body.replace('>', "&gt;").into();
        }
        cx.show_system_notification(n);
    }

    pub fn dismiss(tag: &str, cx: &App) {
        cx.dismiss_system_notification(tag).detach();
    }

    /// The desktop needs no permission, or asks for it itself.
    pub fn ask() {}
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use wasm_bindgen::prelude::*;
    use web_sys::{Notification, NotificationOptions, NotificationPermission};

    type Shown = (Notification, Closure<dyn FnMut()>);

    thread_local! {
        static CLICKS: RefCell<Option<Sender<SystemNotificationResponse>>> = const { RefCell::new(None) };
        static SHOWN: RefCell<HashMap<String, Shown>> = RefCell::default();
    }

    pub fn listen(tx: Sender<SystemNotificationResponse>, _: &App) {
        CLICKS.set(Some(tx));
    }

    pub fn show(n: SystemNotification, _: &App) {
        if Notification::permission() != NotificationPermission::Granted {
            return;
        }
        let opts = NotificationOptions::new();
        opts.set_body(&n.body);
        opts.set_tag(&n.tag);
        let Ok(shown) = Notification::new_with_options(&n.title, &opts) else {
            return;
        };
        let tag = n.tag.clone();
        let click = Closure::new(move || {
            if let Some(w) = web_sys::window() {
                let _ = w.focus();
            }
            CLICKS.with_borrow(|tx| {
                let (tag, action_id) = (tag.clone(), None);
                tx.as_ref()
                    .map(|tx| tx.try_send(SystemNotificationResponse { tag, action_id }))
            });
        });
        shown.set_onclick(Some(click.as_ref().unchecked_ref()));
        SHOWN.with_borrow_mut(|s| s.insert(n.tag.to_string(), (shown, click)));
    }

    pub fn dismiss(tag: &str, _: &App) {
        if let Some((n, _)) = SHOWN.with_borrow_mut(|s| s.remove(tag)) {
            n.close();
        }
    }

    /// Ask to show notifications, unless the user already answered: call it
    /// when they do something, which browsers require.
    pub fn ask() {
        if Notification::permission() == NotificationPermission::Default {
            let _ = Notification::request_permission();
        }
    }
}

use imp::listen;
pub use imp::{ask, dismiss, show};
