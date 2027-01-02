//! What keeps a profile from being lost with its device: backups, by hand or
//! each day, and the reminder of them above our name.

use super::dialogs::Sealed;
use super::settings::{card, row};
use super::*;
use clos_client::{Backups, now_millis};

/// Why to speak of backups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reminder {
    /// There is none.
    None,
    /// The last one is old.
    Old(u64),
    /// Those of each day no longer come.
    Stopped,
    /// Does the user still know their passphrase?
    Check,
}

/// `fails`: the last try of the day did.
fn reminder(b: &Backups, fails: bool, now: u64) -> Option<Reminder> {
    let late = now >= b.remind;
    match (&b.daily, b.last) {
        // without an error, the computer was off: it is about to be made
        (Some(_), _) if late && fails => Some(Reminder::Stopped),
        (Some(d), _) => (now >= d.check).then_some(Reminder::Check),
        (None, Some(last)) => late.then_some(Reminder::Old(last)),
        (None, None) => late.then_some(Reminder::None),
    }
}

impl ClosApp {
    pub(super) fn backups(&self) -> Backups {
        self.client.together().backups().unwrap_or_default()
    }

    pub(super) fn change_backups(&self, change: impl FnOnce(&mut Backups, u64)) {
        let mut backups = self.backups();
        change(&mut backups, now_millis());
        self.client.send(Command::SetBackups(backups));
    }

    /// Whether another device has our identity.
    fn has_others(&self) -> bool {
        self.own_devices.len() > 1
    }

    /// The reminder, when it is time. Not on a device that another one can
    /// replace.
    pub(super) fn render_reminder(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let main = self.own_devices.iter().any(|d| d.main && d.this);
        if !self.start.ready || self.is_new() || self.removed || !main {
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let fails = crate::daily::trouble(cx).is_some();
        #[cfg(target_arch = "wasm32")]
        let fails = false;
        let why = reminder(&self.backups(), fails, now_millis())?;
        let text = match why {
            Reminder::None if cfg!(target_arch = "wasm32") => t!(
                "Your identity and messages are in this browser only. Clearing its data for this \
                 site erases them, and nobody can bring them back."
            ),
            Reminder::None if self.has_others() => t!(
                "Only this device can add and remove your others. If you lose it without a backup, \
                 nobody can give that back."
            ),
            Reminder::None => t!(
                "Your identity and messages are on this device only. If you lose it, nobody can \
                 bring them back."
            ),
            Reminder::Old(last) => t!(
                "Your last backup is of %{date}. What came since would be lost with this device.",
                date = fmt_day(last)
            ),
            Reminder::Stopped => {
                t!("The backup of each day no longer works. See why in the settings.")
            }
            Reminder::Check => t!(
                "Do you still know the passphrase of your backups? Without it, they are of no use."
            ),
        };
        let act = Button::new("reminder-act").primary().small();
        let act = match why {
            Reminder::Check => act.label(t!("Check the passphrase…")).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.open_check(window, cx)),
            ),
            Reminder::Stopped => act.label(t!("Settings")).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.open_security(window, cx)),
            ),
            // there are two ways, in the settings
            Reminder::None | Reminder::Old(_) => act.label(t!("Back up…")).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| match cfg!(target_arch = "wasm32") {
                    true => this.open_passphrase(Sealed::Backup, window, cx),
                    false => this.open_security(window, cx),
                },
            )),
        };
        let later = Button::new("reminder-later")
            .label(t!("Later"))
            .ghost()
            .small()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.change_backups(Backups::later);
                cx.notify();
            }));
        Some(
            v_flex()
                .flex_none()
                .mx_2()
                .mb_2()
                .p_3()
                .gap_2()
                .rounded(px(10.))
                .border_1()
                .border_color(p.side_border)
                .bg(p.card)
                .child(
                    h_flex()
                        .items_start()
                        .gap_2()
                        .child(icon(I::TriangleAlert, 16., p.warning).flex_none())
                        .child(small(text, p).flex_1().min_w_0()),
                )
                .child(h_flex().gap_1().justify_end().child(later).child(act)),
        )
    }

    /// The settings about backups.
    pub(super) fn backup_card(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let backups = self.backups();
        let what = match self.client.together().several() {
            true => t!(
                "A file with your identities, contacts and messages on all your relays, in case \
                 you lose this device."
            ),
            false => t!(
                "A file with your identity, contacts and messages, in case you lose this device."
            ),
        };
        let last = match backups.last {
            Some(last) => t!("Last one: %{date}.", date = fmt_time(last)),
            None => t!("There is none yet."),
        };
        let backup = Button::new("backup-open")
            .label(t!("Back up…"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_passphrase(Sealed::Backup, window, cx)
            }));
        let mut rows = vec![row(t!("Backup"), format!("{what} {last}"), backup, p)];
        #[cfg(target_arch = "wasm32")]
        rows.push(row(
            t!("Kept in this browser"),
            t!(
                "Clearing the data of this site, or of the whole browser, erases your profile. \
                 A private window forgets it once closed."
            ),
            div(),
            p,
        ));
        #[cfg(not(target_arch = "wasm32"))]
        rows.push(self.daily_row(&backups, p, cx));
        if self.is_new() {
            let restore = Button::new("restore-open")
                .label(t!("Restore…"))
                .outline()
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.pick_backup(window, cx)),
                );
            let title = t!("Restore a backup");
            let help = t!("Its profile takes the place of this new one.");
            #[cfg(target_arch = "wasm32")]
            rows.push(row(title, help, restore, p));
            // the two ways do not fit beside the text
            #[cfg(not(target_arch = "wasm32"))]
            rows.push(
                v_flex().gap_2().child(row(title, help, div(), p)).child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .child(restore)
                        .child(Self::restore_online("restore-online", cx)),
                ),
            );
        }
        card(rows, p)
    }

    /// The backup of each day: where it goes, and how it does.
    #[cfg(not(target_arch = "wasm32"))]
    fn daily_row(&self, b: &Backups, p: Pal, cx: &mut Context<Self>) -> Div {
        let title = t!("Back up every day");
        let Some(daily) = &b.daily else {
            let help = t!(
                "By itself, online or in a folder you choose. Online, the service only gets a \
                 sealed file, that nothing opens without your passphrase. Each backup takes the \
                 place of the last."
            );
            return v_flex()
                .gap_2()
                .child(row(title, help, div(), p))
                .child(self.backup_places(cx));
        };
        let change = Button::new("daily-change")
            .label(t!("Change…"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.backup_places = !this.backup_places;
                cx.notify();
            }));
        let check = Button::new("daily-check")
            .label(t!("Check the passphrase…"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_check(window, cx)));
        let off = Button::new("daily-off")
            .label(t!("Turn off"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.backup_places = false;
                this.change_backups(|b, _| b.daily = None);
                cx.notify();
            }));
        let trouble = crate::daily::trouble(cx).map(|why| {
            small(t!("Could not back up: %{error}", error = why), p).text_color(p.danger)
        });
        let buttons = h_flex()
            .flex_wrap()
            .gap_1()
            .child(change)
            .child(check)
            .child(off);
        v_flex()
            .gap_2()
            .child(row(title, daily.place.shown(), div(), p))
            .children(trouble)
            .child(buttons)
            .when(self.backup_places, |d| d.child(self.backup_places(cx)))
    }

    /// Where the backup of each day can go: the folders of this computer
    /// that a service keeps online, any other folder, and a storage service
    /// that the app writes to itself.
    #[cfg(not(target_arch = "wasm32"))]
    fn backup_places(&self, cx: &mut Context<Self>) -> Div {
        let clouds = crate::daily::clouds(cx).iter().enumerate();
        let clouds: Vec<_> = clouds
            .map(|(i, (cloud, folder))| {
                let folder = folder.clone();
                Button::new(("daily-cloud", i))
                    .label(cloud.name())
                    .outline()
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        match crate::clouds::ours(&folder) {
                            Ok(ours) => this.open_passphrase(Sealed::Daily(ours), window, cx),
                            Err(e) => {
                                let told = t!("Could not back up: %{error}", error = e);
                                window.push_notification(Notification::error(told), cx)
                            }
                        }
                    }))
            })
            .collect();
        let folder = Button::new("daily-on")
            .label(t!("Choose a folder…"))
            .outline()
            .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                Self::choose_folder(window, cx, |this, folder, window, cx| {
                    this.open_passphrase(Sealed::Daily(folder), window, cx)
                })
            }));
        let online = Button::new("daily-online")
            .label(t!("Online storage (S3)…"))
            .outline()
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.open_online(false, window, cx)),
            );
        h_flex()
            .flex_wrap()
            .gap_1()
            .children(clouds)
            .child(folder)
            .child(online)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_client::{BackupKey, DailyBackup};

    const DAY: u64 = 24 * 3600 * 1000;

    #[test]
    fn the_user_is_reminded_of_what_is_missing() {
        let mut b = Backups::default();
        assert_eq!(reminder(&b, false, 0), Some(Reminder::None));
        b.later(0);
        assert_eq!(reminder(&b, false, 7 * DAY - 1), None);
        assert_eq!(reminder(&b, false, 7 * DAY), Some(Reminder::None));
        let mut b = Backups::made(5);
        assert_eq!(reminder(&b, false, 29 * DAY), None);
        assert_eq!(reminder(&b, false, 31 * DAY), Some(Reminder::Old(5)));

        let key = BackupKey::new("p").unwrap();
        b.daily = Some(DailyBackup::new("d".as_ref(), key, 0));
        b.made_daily(DAY);
        assert_eq!(reminder(&b, true, 3 * DAY), None, "it may still come");
        assert_eq!(reminder(&b, true, 5 * DAY), Some(Reminder::Stopped));
        assert_eq!(reminder(&b, false, 5 * DAY), None, "the computer was off");
        assert_eq!(reminder(&b, false, 8 * DAY), Some(Reminder::Check));
        b.daily.as_mut().unwrap().checked(8 * DAY);
        assert_eq!(reminder(&b, false, 8 * DAY), None);
    }
}
