//! What people like differently: how it is applied, and where it is chosen in
//! the settings.

use super::dialogs::{DialogExt, note};
use super::settings::{Part, card, row, wide};
use super::*;
use crate::i18n::thousands;
use gpui_component::dialog::Dialog;
use std::path::PathBuf;

/// In percent.
const TEXT_SIZES: [u8; 5] = [90, 100, 110, 125, 150];
const VOLUMES: [u8; 4] = [25, 50, 75, 100];

/// How many messages each conversation keeps.
const HISTORIES: [u32; 4] = [1000, 5000, 20_000, 50_000];

/// Minutes without the user before the videos of a call stop.
const ABSENT_AFTER: [Option<u16>; 5] = [None, Some(5), Some(10), Some(30), Some(60)];

/// Whether this Enter sends the message, rather than start a line.
fn enter_sends(alone: bool, shift: bool, secondary: bool) -> bool {
    !shift && (alone || secondary)
}

impl ClosApp {
    pub(super) fn enter_sends(&self, shift: bool, secondary: bool) -> bool {
        enter_sends(self.enter_alone_sends(), shift, secondary)
    }

    /// The keyboard of a phone has no Shift+Enter, and its page has a button
    /// that sends.
    fn enter_alone_sends(&self) -> bool {
        self.preferences.enter_sends && !crate::on_touch_screen()
    }

    pub(super) fn prefer(
        &mut self,
        change: impl FnOnce(&mut Preferences),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        change(&mut self.preferences);
        self.client
            .send(Command::SetPreferences(self.preferences.clone()));
        self.apply_preferences(window, cx);
        cx.notify();
    }

    pub(super) fn apply_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let p = &self.preferences;
        Keys::of(&p.shortcuts).bind(cx);
        use_twelve_hours(p.twelve_hours);
        // off, it is as the system says
        match (p.still, self.system_still) {
            (true, None) => {
                self.system_still = Some(cx.reduce_motion());
                cx.set_reduce_motion(true);
            }
            (false, Some(system)) => {
                self.system_still = None;
                cx.set_reduce_motion(system);
            }
            _ => {}
        }
        let enter_sends = self.enter_alone_sends();
        self.composer
            .update(cx, |s, cx| s.set_submit_on_enter(enter_sends, cx));
        crate::theme::size_texts(p.text_size, window, cx);
        // their messages may be of another height now
        self.list.remeasure_items(0..self.visible.len());
    }

    /// One of a few values.
    pub(super) fn choices<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        of: impl IntoIterator<Item = (T, SharedString)>,
        now: T,
        set: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + Copy + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let buttons = of.into_iter().enumerate().map(|(i, (value, label))| {
            let b = Button::new((id, i)).label(label);
            let b = match value == now {
                true => b.primary(),
                false => b.outline(),
            };
            b.on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| set(this, value, window, cx)),
            )
        });
        let buttons: Vec<_> = buttons.collect();
        h_flex().flex_wrap().gap_1().children(buttons)
    }

    /// [`Self::option`], for one of the preferences.
    fn preference(
        &self,
        id: &'static str,
        text: (Cow<'static, str>, Cow<'static, str>),
        on: bool,
        set: fn(&mut Preferences, bool),
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let set = move |this: &mut Self, on: bool, window: &mut Window, cx: &mut Context<Self>| {
            this.prefer(|p| set(p, on), window, cx)
        };
        self.option_in(id, text, on, set, p, cx)
    }

    /// How texts and times read.
    pub(super) fn reading_card(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let sizes = TEXT_SIZES.map(|s| (s, format!("{s}%").into()));
        let size = self.choices(
            "text-size",
            sizes,
            self.preferences.text_size,
            |this, size, window, cx| this.prefer(|p| p.text_size = size, window, cx),
            cx,
        );
        let clock = self.preference(
            "twelve-hours",
            (
                t!("12-hour clock"),
                t!("Times read 3:30 PM rather than 15:30."),
            ),
            self.preferences.twelve_hours,
            |p, on| p.twelve_hours = on,
            p,
            cx,
        );
        let still = self.preference(
            "still",
            (
                t!("Reduce animations"),
                t!("Moving pictures stay still too."),
            ),
            self.preferences.still,
            |p, on| p.still = on,
            p,
            cx,
        );
        let size = wide(t!("Text size"), "", size, p);
        card([size, clock, still], p)
    }

    pub(super) fn messages_part(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let enter = self.preference(
            "enter-sends",
            (
                t!("Send with Enter"),
                t!(
                    "Off, Enter starts a line and %{key}+Enter sends.",
                    key = COMMAND_KEY
                ),
            ),
            self.preferences.enter_sends,
            |p, on| p.enter_sends = on,
            p,
            cx,
        );
        let pictures = self.preference(
            "show-pictures",
            (
                t!("Show pictures as they arrive"),
                t!("Off, each one is downloaded when you ask for it."),
            ),
            self.preferences.show_pictures,
            |p, on| p.show_pictures = on,
            p,
            cx,
        );
        // a page may not read another one
        let links = (!cfg!(target_arch = "wasm32")).then(|| {
            let text = (
                t!("Show what your links lead to"),
                t!(
                    "When you send a link, this device opens it to show its title and picture with \
                     your message: the site sees your address. Those who get the message contact \
                     no site."
                ),
            );
            let set = |this: &mut Self, on| {
                this.link_previews = on;
                this.client.send(Command::SetLinkPreviews(on));
            };
            self.option("link-previews", text, self.link_previews, set, p, cx)
        });
        let scan = antivirus::AVAILABLE.then(|| {
            let text = (
                t!("Scan files before saving them"),
                t!(
                    "The antivirus of this computer looks at each file from others that you save. \
                     Clos sends it to nobody."
                ),
            );
            let set = |this: &mut Self, on| {
                this.file_scan = on;
                this.client.send(Command::SetFileScan(on));
            };
            self.option("file-scan", text, self.file_scan, set, p, cx)
        });
        let kept = self.choices(
            "history",
            HISTORIES.map(|n| (n, thousands(n).into())),
            self.preferences.history,
            |this, n, window, cx| match n < this.preferences.history {
                true => this.open_modal(Modal::KeepFewer(n), window, cx),
                false => this.keep_history(n, window, cx),
            },
            cx,
        );
        let kept = wide(
            t!("Messages kept in each conversation"),
            t!(
                "On this device. Beyond that, the oldest are deleted as new ones come. Keeping \
                 more takes more memory."
            ),
            kept,
            p,
        );
        v_flex()
            .gap_4()
            .when(!crate::on_touch_screen(), |d| d.child(card([enter], p)))
            .child(card([pictures].into_iter().chain(links), p))
            // a browser has its own setting for this
            .when(cfg!(not(target_arch = "wasm32")), |d| {
                d.child(card([self.folder_row(p, cx)].into_iter().chain(scan), p))
            })
            .child(card([kept], p))
    }

    /// Where files are saved.
    fn folder_row(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let folder = self.preferences.downloads.as_ref();
        let help = match folder {
            Some(folder) => folder.display().to_string().into(),
            None => t!("Clos asks where to save each file."),
        };
        let buttons = h_flex()
            .gap_1()
            .when(folder.is_some(), |d| {
                d.child(
                    Button::new("folder-ask")
                        .label(t!("Ask each time"))
                        .outline()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.prefer(|p| p.downloads = None, window, cx)
                        })),
                )
            })
            .child(
                Button::new("folder-choose")
                    .label(t!("Choose…"))
                    .outline()
                    .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                        Self::choose_folder(window, cx, |this, folder, window, cx| {
                            this.prefer(|p| p.downloads = Some(folder), window, cx)
                        })
                    })),
            );
        row(t!("Folder of saved files"), help, buttons, p)
    }

    /// Have the user choose a folder, then do `then` with it.
    pub(super) fn choose_folder(
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("Choose").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(folders))) = picked.await
                && let Some(folder) = folders.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| then(this, folder, window, cx));
            }
        })
        .detach();
    }

    /// Keep this many messages in each conversation.
    pub(super) fn keep_history(&mut self, n: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.prefer(|p| p.history = n, window, cx);
    }

    pub(super) fn keep_fewer_dialog(
        &self,
        dialog: Dialog,
        n: u32,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        dialog
            .titled(t!("Keep only %{n} messages?", n = thousands(n)))
            .body(note(
                t!(
                    "In each longer conversation, the oldest are deleted from this device now, \
                     and do not come back."
                ),
                p,
            ))
            .footer(self.danger_footer(t!("Delete the oldest"), cx))
    }

    /// At the top of a conversation whose oldest messages are gone.
    pub(super) fn forgotten_line(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        if !self.forgets() {
            return None;
        }
        let text = t!(
            "This device keeps the last %{n} messages of each conversation: older ones are \
             deleted.",
            n = thousands(self.preferences.history)
        );
        Some(
            v_flex()
                .w_full()
                .items_center()
                .px_5()
                .pt_4()
                .gap_1()
                .child(small(text, p).text_center())
                .child(
                    Button::new("forgotten-settings")
                        .label(t!("Change…"))
                        .link()
                        .small()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_settings_at(Some(Part::Messages), window, cx)
                        })),
                ),
        )
    }

    pub(super) fn sound_volume(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let volumes = self.choices(
            "sound-volume",
            VOLUMES.map(|v| (v, format!("{v}%").into())),
            self.alerts.volume,
            |this, volume, _, cx| {
                this.alerts.volume = volume;
                this.client.send(Command::SetAlerts(this.alerts));
                // to hear it
                this.client.send(Command::MessageSound);
                cx.notify();
            },
            cx,
        );
        wide(
            t!("Volume of these sounds"),
            t!("Not that of voices in calls."),
            volumes,
            p,
        )
    }

    pub(super) fn video_quality(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let qualities = [
            (VideoQuality::Best, t!("Best").into()),
            (VideoQuality::Medium, t!("Medium").into()),
            (VideoQuality::Low, t!("Low").into()),
        ];
        let quality = self.choices(
            "video-quality",
            qualities,
            self.preferences.video,
            |this, video, window, cx| this.prefer(|p| p.video = video, window, cx),
            cx,
        );
        wide(
            t!("Quality of your camera and screen"),
            t!(
                "Best uses all that the connection can take. Medium sends at most 1 Mb/s, Low \
                 0.3 Mb/s, for a slow or metered connection."
            ),
            quality,
            p,
        )
    }

    /// When the videos of a call stop for want of someone to see them.
    pub(super) fn absence_row(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let choices = self.choices(
            "absent-after",
            ABSENT_AFTER.map(|after| (after, minutes(after))),
            self.preferences.absent_after,
            |this, after, window, cx| this.prefer(|p| p.absent_after = after, window, cx),
            cx,
        );
        wide(
            t!("Save bandwidth when I am away"),
            t!(
                "In a call, once nobody has used this device for that long, videos stop arriving \
                 and your camera is paused. All comes back with you. Voices go on, and so does a \
                 screen you share. While you watch someone's screen, Clos waits for an hour."
            ),
            choices,
            p,
        )
    }

    pub(super) fn relay_bar_row(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let choices = self.choices(
            "relay-bar",
            [
                (RelayBar::WhenSeveral, t!("With several relays").into()),
                (RelayBar::Always, t!("Always").into()),
                (RelayBar::Never, t!("Never").into()),
            ],
            self.preferences.relay_bar,
            |this, bar, window, cx| this.prefer(|p| p.relay_bar = bar, window, cx),
            cx,
        );
        wide(
            t!("Show the bar of relays"),
            t!(
                "Without it, the name of the relay, above your conversations, opens the list of \
                 your relays."
            ),
            choices,
            p,
        )
    }

    /// What the relay does with the messages of who is away.
    pub(super) fn mailbox_row(&self, p: Pal) -> Option<Div> {
        let keep = kept_for(self.keep_messages?);
        let help = t!(
            "While you are away, this relay keeps them for %{time}. Open Clos before that, or \
             the oldest are lost.",
            time = keep
        );
        Some(row(t!("Messages waiting for you"), help, div(), p))
    }

    /// Say that messages were lost while we were away, until it is closed.
    pub(super) fn tell_away(
        &self,
        from: u64,
        to: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::debug!("ui: away for too long");
        let text = t!(
            "The relay did not keep what was sent to you between %{from} and %{to}. Ask the \
             others to send it again.",
            from = fmt_time(from),
            to = fmt_time(to)
        );
        let notice = Notification::warning(text)
            .title(t!("Messages may be missing"))
            .autohide(false);
        window.push_notification(notice, cx);
    }
}

/// `None` is never.
pub(super) fn minutes(n: Option<u16>) -> SharedString {
    match n {
        None => t!("Never").into(),
        Some(60) => counted("1 hour", "%{count} hours", 1),
        Some(n) => counted("1 minute", "%{count} minutes", n.into()),
    }
}

fn kept_for(secs: u64) -> SharedString {
    // an hour at least, and in whole days as soon as it makes one
    let hours = (secs / 3600).max(1);
    let secs = if hours > 24 { hours / 24 * 24 } else { hours } * 3600;
    fmt_lifetime(secs.try_into().unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_sends_alone_or_with_its_key() {
        assert!(enter_sends(true, false, false));
        assert!(enter_sends(true, false, true));
        assert!(!enter_sends(true, true, false));
        assert!(!enter_sends(false, false, false));
        assert!(enter_sends(false, false, true));
        assert!(!enter_sends(false, true, true));
    }

    #[test]
    fn what_the_relay_keeps_is_said_in_days() {
        let said = |hours: u64| kept_for(hours * 3600).to_string();
        assert_eq!(said(0), "1 hour");
        assert_eq!(said(24), "1 day");
        assert_eq!(said(30), "1 day");
        assert_eq!(said(30 * 24), "30 days");
    }

    #[test]
    fn the_histories_offered_are_accepted() {
        let default = Preferences::default();
        assert!(HISTORIES.iter().all(|n| Preferences::HISTORY.contains(n)));
        assert!(HISTORIES.contains(&default.history));
        assert!(TEXT_SIZES.contains(&default.text_size));
        assert!(ABSENT_AFTER.contains(&default.absent_after));
    }
}
