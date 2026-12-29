//! A key heard while another app has the focus, for push-to-talk: the
//! desktop's portal on Linux, the system's hot keys on Windows and macOS.
//! None in the browser, whose pages hear keys only while they have the focus.

pub use imp::{Hotkey, listen};

/// `key` as the system names it, `logo` being its name for the Super key.
#[cfg(not(target_arch = "wasm32"))]
fn trigger(key: &gpui::Keystroke, logo: &str, name: String) -> String {
    let m = &key.modifiers;
    [
        (m.control, "CTRL"),
        (m.alt, "ALT"),
        (m.shift, "SHIFT"),
        (m.platform, logo),
    ]
    .into_iter()
    .filter_map(|(held, name)| held.then_some(name))
    .chain([&*name])
    .collect::<Vec<_>>()
    .join("+")
}

#[cfg(target_os = "linux")]
mod imp {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use ashpd::{AppID, register_host_app_with_connection, zbus};
    use async_channel::Sender;
    use futures_util::{StreamExt, stream};
    use gpui::{App, AppContext, Keystroke, Task};
    use rust_i18n::t;

    /// The key is listened to until this is dropped.
    pub struct Hotkey(#[expect(dead_code, reason = "stops when dropped")] Task<()>);

    /// Send whether `key` is held to `tx`, which closes if it cannot be heard.
    pub fn listen(key: &Keystroke, tx: Sender<bool>, cx: &App) -> Option<Hotkey> {
        let trigger = super::trigger(key, "LOGO", keysym(&key.key)?);
        Some(Hotkey(cx.background_spawn(async move {
            if let Err(e) = run(&trigger, tx).await {
                tracing::info!("push-to-talk only while Hearth has the focus: {e}");
            }
        })))
    }

    /// GPUI's name for a key as xkbcommon's, which the portal takes.
    pub(super) fn keysym(key: &str) -> Option<String> {
        Some(match key {
            "insert" => "Insert".into(),
            "delete" => "Delete".into(),
            "pause" => "Pause".into(),
            "enter" => "Return".into(),
            "tab" => "Tab".into(),
            "backspace" => "BackSpace".into(),
            "home" => "Home".into(),
            "end" => "End".into(),
            "pageup" => "Page_Up".into(),
            "pagedown" => "Page_Down".into(),
            "left" => "Left".into(),
            "right" => "Right".into(),
            "up" => "Up".into(),
            "down" => "Down".into(),
            "space" => "space".into(),
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => k.into(),
            k if k.strip_prefix('f')?.parse::<u8>().is_ok() => k.to_uppercase(),
            _ => return None,
        })
    }

    /// The desktop may ask the user first, and let them choose another key.
    /// It forgets the key when the connection closes, so this has its own.
    async fn run(trigger: &str, tx: Sender<bool>) -> ashpd::Result<()> {
        let bus = zbus::Connection::session().await?;
        // the desktop remembers the user's answer under this name. Without it
        // (an older portal, no installed .desktop file) it may still know us
        if let Err(e) =
            register_host_app_with_connection(bus.clone(), AppID::try_from("app.hearth.Hearth")?)
                .await
        {
            tracing::debug!("not registered with the desktop portal: {e}");
        }
        let portal = GlobalShortcuts::with_connection(bus).await?;
        let mut keys = stream::select(
            portal.receive_activated().await?.map(|_| true),
            portal.receive_deactivated().await?.map(|_| false),
        );
        let session = portal.create_session(Default::default()).await?;
        let key = NewShortcut::new("push-to-talk", &*t!("Hold to talk")).preferred_trigger(trigger);
        portal
            .bind_shortcuts(&session, &[key], None, Default::default())
            .await?
            .response()?;
        while let Some(down) = keys.next().await {
            if tx.send(down).await.is_err() {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use async_channel::Sender;
    use global_hotkey::hotkey::HotKey;
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    use gpui::{App, Keystroke};
    use std::sync::{Mutex, Once};

    /// Where the presses go: the system calls one function for the whole app.
    static LISTENER: Mutex<Option<Sender<bool>>> = Mutex::new(None);

    /// The key is listened to until this is dropped.
    pub struct Hotkey(
        #[expect(dead_code, reason = "unregisters when dropped")] GlobalHotKeyManager,
    );

    impl Drop for Hotkey {
        fn drop(&mut self) {
            *LISTENER.lock().unwrap() = None;
        }
    }

    /// Send whether `key` is held to `tx`. None if it cannot be heard, because
    /// another app has it for instance. No other app hears it meanwhile. On
    /// macOS, letters are where a US keyboard has them.
    pub fn listen(key: &Keystroke, tx: Sender<bool>, _: &App) -> Option<Hotkey> {
        static HANDLER: Once = Once::new();
        HANDLER.call_once(|| {
            GlobalHotKeyEvent::set_event_handler(Some(|e: GlobalHotKeyEvent| {
                if let Some(tx) = &*LISTENER.lock().unwrap() {
                    let _ = tx.try_send(e.state == HotKeyState::Pressed);
                }
            }));
        });
        let trigger = super::trigger(key, "SUPER", key.key.to_uppercase());
        let registered = trigger.parse::<HotKey>().map_err(|e| e.to_string());
        let registered = registered.and_then(|key| {
            let keys = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
            keys.register(key).map_err(|e| e.to_string())?;
            Ok(keys)
        });
        match registered {
            Ok(keys) => {
                *LISTENER.lock().unwrap() = Some(tx);
                Some(Hotkey(keys))
            }
            Err(e) => {
                tracing::info!("push-to-talk only while Hearth has the focus: {e}");
                None
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use async_channel::Sender;
    use gpui::{App, Keystroke};

    pub struct Hotkey;

    pub fn listen(_: &Keystroke, _: Sender<bool>, _: &App) -> Option<Hotkey> {
        None
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn keys_are_named_as_the_portal_expects() {
        for (key, expected) in [
            ("f8", Some("F8")),
            ("insert", Some("Insert")),
            ("ctrl-space", Some("CTRL+space")),
            ("ctrl-alt-shift-v", Some("CTRL+ALT+SHIFT+v")),
            ("super-pageup", Some("LOGO+Page_Up")),
            ("ctrl-,", None),
            ("ctrl-é", None),
        ] {
            let k = gpui::Keystroke::parse(key).unwrap();
            let named = imp::keysym(&k.key).map(|name| trigger(&k, "LOGO", name));
            assert_eq!(named.as_deref(), expected, "{key}");
        }
    }
}
