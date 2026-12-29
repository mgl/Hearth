//! Dialogs about the profile: its passphrase, its backups.

use super::*;

/// Set, change or remove the passphrase, or give a backup its own: the new
/// one typed twice.
pub(in crate::app) struct PassphraseDialog {
    backup: bool,
    pub(super) new: [Entity<InputState>; 2],
    error: Option<SharedString>,
}

fn secret(placeholder: Cow<'static, str>, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(placeholder)
    })
}

impl HearthApp {
    /// Ask for a passphrase: that of the profile, or of a backup to make.
    pub(in crate::app) fn open_passphrase(
        &mut self,
        backup: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new = [t!("New passphrase"), t!("Repeat it")].map(|p| secret(p, window, cx));
        let dialog = PassphraseDialog {
            backup,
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
                Ok(Some(backup)) => {
                    let passphrase = secret(t!("Passphrase"), window, cx);
                    this.open_modal(Modal::Restore { backup, passphrase }, window, cx)
                }
                Ok(None) => {}
                Err(e) => window.push_notification(
                    Notification::error(t!("Could not open the file: %{error}", error = e)),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(super) fn apply_passphrase(
        &mut self,
        d: &mut PassphraseDialog,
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
        match d.backup {
            true => cx.emit(Asked::BackUp(new)),
            false => self.client.send(Command::SetPassphrase(Some(new))),
        }
        true
    }

    pub(super) fn passphrase_dialog(
        &self,
        dialog: Dialog,
        d: &PassphraseDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let remove = (self.passphrase && !d.backup).then(|| {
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
        let help = if d.backup && several {
            t!(
                "A file with your identities, contacts and messages on all your relays, to restore \
             if you lose this device or to move to another. Choose a long passphrase: whoever has \
             the file and guesses it becomes you. Nobody can recover a forgotten one."
            )
        } else if d.backup {
            t!(
                "A file with your identity, contacts and messages, to restore if you lose this device \
             or to move to another. Choose a long passphrase: whoever has the file and guesses it \
             becomes you. Nobody can recover a forgotten one."
            )
        } else {
            t!(
                "Without a passphrase, anyone who can read this device's files can open your profile. \
             With one, Hearth asks for it at each start. Nobody can recover a forgotten \
             passphrase: not even the relay."
            )
        };
        let [new, again] = d.new.each_ref().map(|f| Input::new(f).mask_toggle());
        dialog
            .title(match (d.backup, self.passphrase) {
                (true, _) if several => t!("Back up all your relays"),
                (true, _) => t!("Back up this profile"),
                (false, true) => t!("Change passphrase"),
                (false, false) => t!("Set a passphrase"),
            })
            .body(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(field(t!("New passphrase"), new, p))
                    .child(field(t!("Repeat it"), again, p))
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
            .title(t!("Restore a backup"))
            .body(v_flex().gap_4().child(note(help, p)).child(field(
                t!("Passphrase of the backup"),
                passphrase,
                p,
            )))
            .footer(self.footer(Some(t!("Restore")), cx))
    }
}
