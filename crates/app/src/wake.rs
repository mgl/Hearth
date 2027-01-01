//! Waking this browser when Hearth is closed: the address that its push
//! service gives, for the key of one relay (Web Push). web/src/sw.ts then
//! shows that there is something new.
//!
//! A browser gives one address for each service worker, and each relay has a
//! key of its own: the worker is there once for each profile, each time for
//! a folder of its own.

use anyhow::{Context, Result, anyhow, ensure};
use hearth_client::{WakeAddress, WakeKey};
use js_sys::{Array, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Notification, NotificationPermission, PushEncryptionKeyName, PushSubscription,
    PushSubscriptionOptionsInit, RegistrationOptions, ServiceWorkerContainer,
    ServiceWorkerRegistration,
};

fn said(e: JsValue) -> anyhow::Error {
    let text = e.dyn_ref::<js_sys::Error>().map(|e| e.message().into());
    anyhow!("{}", text.unwrap_or_else(|| format!("{e:?}")))
}

async fn done<T: JsCast>(promise: Result<js_sys::Promise, JsValue>) -> Result<T> {
    let got = JsFuture::from(promise.map_err(said)?).await.map_err(said)?;
    got.dyn_into().map_err(said)
}

/// Whether this browser can be woken at all.
pub fn possible() -> bool {
    let has = |of: &JsValue, name: &str| Reflect::has(of, &name.into()).unwrap_or(false);
    web_sys::window().is_some_and(|w| {
        has(&w, "PushManager") && has(&w, "Notification") && has(&w.navigator(), "serviceWorker")
    })
}

fn workers() -> Result<ServiceWorkerContainer> {
    ensure!(possible(), "not possible");
    let window = web_sys::window().context("no window")?;
    Ok(window.navigator().service_worker())
}

/// The folder of the worker of `profile`: nothing is there.
fn scope(profile: &str) -> String {
    let name = String::from(js_sys::encode_uri_component(profile));
    format!("wake/-{name}/")
}

/// The worker of `profile`, if there is one.
async fn there(profile: &str) -> Result<Option<ServiceWorkerRegistration>> {
    let url = scope(profile);
    let got = JsFuture::from(workers()?.get_registration_with_document_url(&url)).await;
    let r = got.map_err(said)?.dyn_into::<ServiceWorkerRegistration>();
    // else that of the whole page
    let own = r.ok().filter(|r| r.scope().ends_with(&url));
    Ok(own)
}

async fn subscription(r: &ServiceWorkerRegistration) -> Result<Option<PushSubscription>> {
    let push = r.push_manager().map_err(said)?;
    let got = JsFuture::from(push.get_subscription().map_err(said)?).await;
    Ok(got.map_err(said)?.dyn_into().ok())
}

/// Whether it was made for `key`.
fn is_for(s: &PushSubscription, key: &WakeKey) -> bool {
    let of = Reflect::get(&s.options(), &"applicationServerKey".into());
    let of = of.ok().filter(|k| k.is_object());
    of.is_some_and(|k| Uint8Array::new(&k).to_vec() == key.0)
}

fn address(s: &PushSubscription) -> Result<Box<WakeAddress>> {
    let get = |name| {
        let key = s.get_key(name).map_err(said)?.context("no key")?;
        anyhow::Ok(Uint8Array::new(&key).to_vec())
    };
    let bad = |_| anyhow!("a key of another size");
    Ok(Box::new(WakeAddress {
        url: s.endpoint(),
        key: WakeKey(
            get(PushEncryptionKeyName::P256dh)?
                .try_into()
                .map_err(bad)?,
        ),
        auth: get(PushEncryptionKeyName::Auth)?.try_into().map_err(bad)?,
    }))
}

async fn subscribe(r: &ServiceWorkerRegistration, key: &WakeKey) -> Result<Box<WakeAddress>> {
    let options = PushSubscriptionOptionsInit::new();
    options.set_user_visible_only(true);
    options.set_application_server_key(&Uint8Array::from(&key.0[..]));
    let push = r.push_manager().map_err(said)?;
    address(&done(push.subscribe_with_options(&options)).await?)
}

/// Where the push service reaches this browser for `profile`, if the user
/// wanted it. `says`: what a notification then says.
pub async fn current(profile: &str, key: &WakeKey, says: &str) -> Result<Option<Box<WakeAddress>>> {
    let Some(r) = there(profile).await? else {
        return Ok(None);
    };
    let Some(s) = subscription(&r).await? else {
        return Ok(None);
    };
    // in the language of today
    register(profile, says).await?;
    if is_for(&s, key) {
        return address(&s).map(Some);
    }
    // the relay started afresh
    done::<JsValue>(s.unsubscribe()).await?;
    subscribe(&r, key).await.map(Some)
}

async fn register(profile: &str, says: &str) -> Result<ServiceWorkerRegistration> {
    let options = RegistrationOptions::new();
    options.set_scope(&scope(profile));
    options.set_type("module");
    let says = String::from(js_sys::encode_uri_component(says));
    let url = format!("sw.js?says={says}");
    let made = workers()?.register_with_options(&url, &options);
    done(Ok(made)).await
}

async fn pause(ms: i32) {
    let wait = |done: js_sys::Function, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&done, ms);
        }
    };
    let _ = JsFuture::from(js_sys::Promise::new(&mut { wait })).await;
}

/// Have the push service wake this browser for `profile`. To call when the
/// user does something: browsers then ask whether notifications may show.
pub async fn start(profile: &str, key: &WakeKey, says: &str) -> Result<Box<WakeAddress>> {
    if Notification::permission() != NotificationPermission::Granted {
        JsFuture::from(Notification::request_permission().map_err(said)?)
            .await
            .map_err(said)?;
    }
    let granted = Notification::permission() == NotificationPermission::Granted;
    ensure!(granted, "notifications are not allowed for this page");
    let r = register(profile, says).await?;
    // it takes a moment to start
    for _ in 0..100 {
        if r.active().is_some() {
            break;
        }
        pause(100).await;
    }
    if let Some(s) = subscription(&r).await? {
        done::<JsValue>(s.unsubscribe()).await?;
    }
    subscribe(&r, key).await
}

/// No longer wake it for `profile`.
pub async fn stop(profile: &str) -> Result<()> {
    if let Some(r) = there(profile).await? {
        if let Some(s) = subscription(&r).await? {
            done::<JsValue>(s.unsubscribe()).await?;
        }
        done::<JsValue>(r.unregister()).await?;
    }
    Ok(())
}

/// The user is here: take away what the workers showed.
pub fn seen_soon() {
    if possible() {
        wasm_bindgen_futures::spawn_local(async {
            if let Err(e) = seen().await {
                tracing::warn!("notifications: {e:#}");
            }
        });
    }
}

async fn seen() -> Result<()> {
    let all: Array = done(Ok(workers()?.get_registrations())).await?;
    for r in all.iter() {
        let r: ServiceWorkerRegistration = r.dyn_into().map_err(said)?;
        if r.scope().contains("/wake/") {
            crate::notify::close_all(&r, None).await;
        }
    }
    Ok(())
}
