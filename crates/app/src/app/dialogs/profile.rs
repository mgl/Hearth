//! Dialogs about the profile: its passphrase, its backups.

use super::*;
#[cfg(not(target_arch = "wasm32"))]
use clos_client::BackupPlace;
use clos_client::{BackupKey, DailyBackup};
use std::path::PathBuf;

/// What a passphrase is for.
#[derive(Clone, PartialEq)]
pub(in crate::app) enum Sealed {
    Profile,
    Backup,
    /// The backups of each day, in this folder.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code))]
    Daily(PathBuf),
    /// The backups of each day, in this bucket of a storage service.
    #[cfg(not(target_arch = "wasm32"))]
    Online(clos_client::Bucket),
}

impl Sealed {
    /// Backups that are made without the user.
    fn daily(&self) -> bool {
        !matches!(self, Self::Profile | Self::Backup)
    }
}

/// Set, change or remove the passphrase, or give a backup its own: the new
/// one typed twice.
pub(in crate::app) struct PassphraseDialog {
    seals: Sealed,
    pub(super) new: [Entity<InputState>; 2],
    error: Option<SharedString>,
}

/// Whether the user still knows the passphrase of the backups of each day.
pub(in crate::app) struct CheckDialog {
    pub(super) typed: Entity<InputState>,
    wrong: bool,
}

fn secret(placeholder: Cow<'static, str>, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(placeholder)
    })
}

impl ClosApp {
    /// Ask for a passphrase: that of the profile, or of backups to make.
    pub(in crate::app) fn open_passphrase(
        &mut self,
        seals: Sealed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new = [t!("New passphrase"), t!("Repeat it")].map(|p| secret(p, window, cx));
        let dialog = PassphraseDialog {
            seals,
            new,
            error: None,
        };
        self.open_modal(Modal::Passphrase(dialog), window, cx);
    }

    /// Have the user choose a backup, then ask for its passphrase.
    pub(in crate::app) fn pick_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = Self::pick_file(t!("Restore"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            let _ = this.update_in(cx, |this, window, cx| match picked {
                Ok(Some(backup)) => this.ask_to_restore(backup, window, cx),
                Ok(None) => {}
                Err(e) => window.push_notification(
                    Notification::error(t!("Could not open the file: %{error}", error = e)),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Ask for the passphrase of this backup, to restore it.
    pub(super) fn ask_to_restore(
        &mut self,
        backup: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let passphrase = secret(t!("Passphrase"), window, cx);
        self.open_modal(Modal::Restore { backup, passphrase }, window, cx)
    }

    pub(super) fn apply_passphrase(
        &mut self,
        d: &mut PassphraseDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let [new, again] = d.new.each_ref().map(|p| p.read(cx).value().to_string());
        d.error = if new.is_empty() {
            Some(t!("Type the new passphrase twice.").into())
        } else if new != again {
            Some(t!("The two passphrases differ.").into())
        } else {
            None
        };
        if d.error.is_some() {
            return false;
        }
        let new = Passphrase(new);
        self.dialog_waits(cx);
        match &d.seals {
            Sealed::Backup => cx.emit(Asked::BackUp(new)),
            Sealed::Profile => self.client.send(Command::SetPassphrase(Some(new))),
            Sealed::Daily(folder) => {
                let folder = folder.clone();
                let daily = move |key, now| DailyBackup::new(&folder, key, now);
                self.back_up_daily(daily, new, window, cx)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Sealed::Online(bucket) => {
                let place = BackupPlace::Bucket(Box::new(bucket.clone()));
                let daily = move |key, now| DailyBackup::at(place, key, now);
                self.back_up_daily(daily, new, window, cx)
            }
        }
        false // until it is done
    }

    /// Make the backup that `daily` tells each day from now on.
    fn back_up_daily(
        &self,
        daily: impl FnOnce(BackupKey, u64) -> DailyBackup + 'static,
        passphrase: Passphrase,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = cx.background_spawn(async move { BackupKey::new(&passphrase.0) });
        cx.spawn_in(window, async move |this, cx| {
            let key = key.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_done(window, cx);
                let Ok(key) = key else { return };
                this.change_backups(|b, now| b.daily = Some(daily(key, now)));
                this.backup_places = false;
                #[cfg(not(target_arch = "wasm32"))]
                crate::daily::begin(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn open_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = CheckDialog {
            typed: secret(t!("Passphrase"), window, cx),
            wrong: false,
        };
        self.open_modal(Modal::Check(dialog), window, cx);
    }

    /// Try the passphrase typed: the dialog stays until it is the right one.
    pub(super) fn apply_check(
        &mut self,
        d: &mut CheckDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = Passphrase(d.typed.read(cx).value().to_string());
        let backups = self.client.together().backups();
        let Some(daily) = backups.and_then(|b| b.daily) else {
            return;
        };
        d.wrong = false;
        self.dialog_waits(cx);
        let opens = cx.background_spawn(async move { daily.key.opens_with(&typed.0) });
        cx.spawn_in(window, async move |this, cx| {
            let opens = opens.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // it may have been closed since
                let Some(Modal::Check(d)) = &mut this.modal else {
                    return;
                };
                d.wrong = !opens;
                this.waits.dialog = None;
                if opens {
                    this.change_backups(|b, now| {
                        if let Some(daily) = &mut b.daily {
                            daily.checked(now);
                        }
                    });
                    this.close_modal(window, cx);
                    let told = t!("That is it: this passphrase opens your backups.");
                    window.push_notification(Notification::success(told), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn check_dialog(
        &self,
        dialog: Dialog,
        d: &CheckDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let help = t!(
            "Nobody can recover it. If you no longer know it, close this and choose again where \
             your backups go: you then choose another passphrase."
        );
        let wrong = d.wrong.then(|| t!("Wrong passphrase.").into());
        dialog
            .titled(t!("Check the passphrase of your backups"))
            .body(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(entry(
                        t!("Passphrase"),
                        Input::new(&d.typed).mask_toggle(),
                        p,
                    ))
                    .children(refusal(wrong, p)),
            )
            .footer(self.footer(Some(t!("Check")), cx))
    }

    pub(super) fn passphrase_dialog(
        &self,
        dialog: Dialog,
        d: &PassphraseDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let profile = d.seals == Sealed::Profile;
        let daily = d.seals.daily();
        let remove = (self.passphrase && profile).then(|| {
            Button::new("passphrase-remove")
                .label(t!("Remove passphrase"))
                .danger()
                .outline()
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.client.send(Command::SetPassphrase(None));
                    this.close_modal(window, cx);
                }))
        });
        let several = self.client.together().several();
        let help = if daily {
            t!(
                "A file with your identity, contacts and messages is written there each day. Choose \
                 a long passphrase: whoever has the file and guesses it becomes you. Write it down \
                 in a safe place: nobody can recover a forgotten one."
            )
        } else if !profile && several {
            t!(
                "A file with your identities, contacts and messages on all your relays, to restore \
             if you lose this device or to move to another. Choose a long passphrase: whoever has \
             the file and guesses it becomes you. Nobody can recover a forgotten one."
            )
        } else if !profile {
            t!(
                "A file with your identity, contacts and messages, to restore if you lose this device \
             or to move to another. Choose a long passphrase: whoever has the file and guesses it \
             becomes you. Nobody can recover a forgotten one."
            )
        } else {
            t!(
                "Without a passphrase, anyone who can read this device's files can open your profile. \
             With one, Clos asks for it at each start. Nobody can recover a forgotten \
             passphrase: not even the relay."
            )
        };
        let [new, again] = d.new.each_ref().map(|f| Input::new(f).mask_toggle());
        dialog
            .titled(match (!profile, self.passphrase) {
                (true, _) if daily => t!("Back up every day"),
                (true, _) if several => t!("Back up all your relays"),
                (true, _) => t!("Back up this profile"),
                (false, true) => t!("Change passphrase"),
                (false, false) => t!("Set a passphrase"),
            })
            .body(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(entry(t!("New passphrase"), new, p))
                    .child(entry(t!("Repeat it"), again, p))
                    .children(refusal(d.error.clone(), p)),
            )
            .footer(self.footer_after(remove, Some(t!("Save")), cx))
    }

    pub(super) fn restore_dialog(
        &self,
        dialog: Dialog,
        passphrase: &Entity<InputState>,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let help = t!(
            "Your identity, contacts and messages come here, and the device you had goes \
                    offline: a backup is for one that replaces it."
        );
        let passphrase = Input::new(passphrase).mask_toggle();
        dialog
            .titled(t!("Restore a backup"))
            .body(v_flex().gap_4().child(note(help, p)).child(entry(
                t!("Passphrase of the backup"),
                passphrase,
                p,
            )))
            .footer(self.footer(Some(t!("Restore")), cx))
    }
}
