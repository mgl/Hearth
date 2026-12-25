//! Tells of a new version of the desktop app, and installs it when asked to.

use crate::app::HearthApp;
use gpui::*;
use gpui_component::{WindowExt, button::Button, notification::Notification};
use hearth_client::ProxySettings;
use hearth_client::update::{self, Update};
use std::time::Duration;

const DAY: Duration = Duration::from_secs(24 * 3600);

/// The notice of a new version: one at a time.
struct Notice;

impl HearthApp {
    /// Look now, then once a day, while the setting is on.
    pub(crate) fn look_for_updates(&self, window: &Window, cx: &mut Context<Self>) {
        if !update::ENABLED {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            // not before the first settings are saved: they say if it may
            while let Ok((on, proxy)) = this.read_with(cx, |this, _| {
                (this.updates && this.is_set_up(), this.proxy.clone())
            }) {
                if on {
                    match cx
                        .background_executor()
                        .spawn(async move { update::check(&proxy) })
                        .await
                    {
                        Ok(Some(u)) => {
                            let _ = this.update_in(cx, |this, window, cx| {
                                window.push_notification(notice(u, this.proxy.clone()), cx);
                            });
                        }
                        Ok(None) => {}
                        Err(e) => tracing::warn!("could not look for updates: {e:#}"),
                    }
                }
                cx.background_executor().timer(DAY).await;
            }
        })
        .detach();
    }
}

fn notice(update: Update, proxy: ProxySettings) -> Notification {
    let label = if update::INSTALLS {
        "Update and restart"
    } else {
        "Download"
    };
    Notification::info(format!("Hearth {} is available.", update.version))
        .id::<Notice>()
        .action(move |_, _, cx| {
            let (update, proxy) = (update.clone(), proxy.clone());
            Button::new("update")
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.dismiss(window, cx);
                    if update::INSTALLS {
                        install(update.clone(), proxy.clone(), window, cx);
                    } else {
                        cx.open_url(update::PAGE);
                    }
                }))
        })
}

fn install(update: Update, proxy: ProxySettings, window: &mut Window, cx: &mut App) {
    let downloading = format!("Downloading Hearth {}…", update.version);
    window.push_notification(Notification::info(downloading).id::<Notice>(), cx);
    let done = cx.background_executor().spawn(async move {
        let file = update.download(&std::env::temp_dir(), &proxy)?;
        update::install(&file)
    });
    window
        .spawn(cx, async move |cx| {
            let done = done.await;
            let _ = cx.update(|window, cx| match done {
                Ok(()) => cx.quit(),
                Err(e) => {
                    let failed = format!("Could not update: {e:#}");
                    window.push_notification(Notification::error(failed).id::<Notice>(), cx);
                }
            });
        })
        .detach();
}
