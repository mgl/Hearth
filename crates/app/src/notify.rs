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
    use std::cell::RefCell;

    thread_local! {
        static CLICKS: RefCell<Option<Sender<SystemNotificationResponse>>> = const { RefCell::new(None) };
    }

    /// A click on what stands in for a notification.
    pub fn clicked(r: SystemNotificationResponse) {
        CLICKS.with_borrow(|tx| tx.as_ref().map(|tx| tx.try_send(r)));
    }

    pub fn listen(tx: Sender<SystemNotificationResponse>, cx: &App) {
        CLICKS.set(Some(tx.clone()));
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
    use wasm_bindgen_futures::{JsFuture, spawn_local};
    use web_sys::{
        Notification, NotificationOptions, NotificationPermission, ServiceWorkerContainer,
        ServiceWorkerRegistration,
    };

    /// What the user lets this page show. An iPhone has no notifications at all
    /// outside of its home screen.
    fn permission() -> NotificationPermission {
        let has = js_sys::Reflect::has(&js_sys::global(), &"Notification".into());
        match has {
            Ok(true) => Notification::permission(),
            _ => NotificationPermission::Denied,
        }
    }

    type Shown = (Notification, Closure<dyn FnMut()>);

    thread_local! {
        static CLICKS: RefCell<Option<Sender<SystemNotificationResponse>>> = const { RefCell::new(None) };
        static SHOWN: RefCell<HashMap<String, Shown>> = RefCell::default();
    }

    fn clicked(tag: &str, action: Option<String>) {
        CLICKS.with_borrow(|tx| {
            let (tag, action_id) = (tag.to_string().into(), action.map(Into::into));
            tx.as_ref()
                .map(|tx| tx.try_send(SystemNotificationResponse { tag, action_id }))
        });
    }

    pub fn listen(tx: Sender<SystemNotificationResponse>, _: &App) {
        CLICKS.set(Some(tx));
        // what web/src/sw.ts says of a click
        let Some(worker) = service_worker() else {
            return;
        };
        crate::page::on(&worker, "message", |e: web_sys::MessageEvent| {
            let get = |name: &str| {
                js_sys::Reflect::get(&e.data(), &name.into())
                    .ok()?
                    .as_string()
            };
            if let Some(tag) = get("tag") {
                clicked(&tag, get("action").filter(|a| !a.is_empty()));
            }
        });
    }

    /// Browsers have none where the page is not secure.
    fn service_worker() -> Option<ServiceWorkerContainer> {
        let navigator = web_sys::window()?.navigator();
        let some = js_sys::Reflect::has(&navigator, &"serviceWorker".into());
        some.unwrap_or(false).then(|| navigator.service_worker())
    }

    async fn registration() -> Option<ServiceWorkerRegistration> {
        let got = JsFuture::from(service_worker()?.get_registration()).await;
        got.ok()?.dyn_into().ok()
    }

    pub fn show(n: SystemNotification, _: &App) {
        if permission() != NotificationPermission::Granted {
            return;
        }
        let opts = NotificationOptions::new();
        opts.set_body(&n.body);
        opts.set_tag(&n.tag);
        opts.set_icon("icon-192.png");
        let Ok(shown) = Notification::new_with_options(&n.title, &opts) else {
            // the browsers of phones: only the service worker shows them
            spawn_local(show_by_worker(n, opts));
            return;
        };
        let tag = n.tag.clone();
        let click = Closure::new(move || {
            if let Some(w) = web_sys::window() {
                let _ = w.focus();
            }
            clicked(&tag, None);
        });
        shown.set_onclick(Some(click.as_ref().unchecked_ref()));
        SHOWN.with_borrow_mut(|s| s.insert(n.tag.to_string(), (shown, click)));
    }

    async fn show_by_worker(n: SystemNotification, opts: NotificationOptions) {
        let Some(r) = registration().await else {
            return;
        };
        let actions = js_sys::Array::new();
        for a in &n.actions {
            let action = js_sys::Object::new();
            for (name, value) in [("action", &a.id), ("title", &a.label)] {
                let _ = js_sys::Reflect::set(&action, &name.into(), &value.as_ref().into());
            }
            actions.push(&action);
        }
        opts.set_actions(&actions);
        // the next message of a conversation is told too
        opts.set_renotify(true);
        let shown = r.show_notification_with_options(&n.title, &opts);
        if let Err(e) = match shown {
            Ok(shown) => JsFuture::from(shown).await,
            Err(e) => Err(e),
        } {
            tracing::warn!("notification: {e:?}");
        }
    }

    pub fn dismiss(tag: &str, _: &App) {
        if let Some((n, _)) = SHOWN.with_borrow_mut(|s| s.remove(tag)) {
            n.close();
            return;
        }
        let tag = tag.to_string();
        spawn_local(async move {
            if let Some(r) = registration().await {
                close_all(&r, Some(&tag)).await;
            }
        });
    }

    /// Take away what a worker shows, or what it shows with that tag.
    pub async fn close_all(r: &ServiceWorkerRegistration, tag: Option<&str>) {
        let filter = NotificationOptions::new();
        if let Some(tag) = tag {
            filter.set_tag(tag);
        }
        let get = js_sys::Reflect::get(r, &"getNotifications".into());
        let Ok(get) = get.and_then(|f| f.dyn_into::<js_sys::Function>()) else {
            return;
        };
        let Ok(all) = get.call1(r, &filter) else {
            return;
        };
        if let Ok(all) = JsFuture::from(js_sys::Promise::resolve(&all)).await {
            for n in js_sys::Array::from(&all).iter() {
                n.unchecked_into::<Notification>().close();
            }
        }
    }

    /// Ask to show notifications, unless the user already answered: call it
    /// when they do something, which browsers require.
    pub fn ask() {
        if permission() == NotificationPermission::Default {
            let _ = Notification::request_permission();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use imp::clicked;
#[cfg(target_arch = "wasm32")]
pub use imp::close_all;
use imp::listen;
pub use imp::{ask, dismiss, show};
