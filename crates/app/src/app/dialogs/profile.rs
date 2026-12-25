//! Dialogs about the profile: its passphrase, its backups.

use super::*;

/// Set, change or remove the passphrase, or give a backup its own: the new
/// one typed twice.
pub(in crate::app) struct PassphraseDialog {
    backup: bool,
    pub(super) new: [Entity<InputState>; 2],
    error: Option<&'static str>,
}

fn secret(placeholder: &'static str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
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
        let new = ["New passphrase", "Repeat it"].map(|p| secret(p, window, cx));
        let dialog = PassphraseDialog {
            backup,
            new,
            error: None,
        };
        self.open_modal(Modal::Passphrase(dialog), window, cx);
    }

    /// Have the user choose a backup, then ask for its passphrase.
    pub(in crate::app) fn pick_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = Self::pick_file("Restore", cx);
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            let _ = this.update_in(cx, |this, window, cx| match picked {
                Ok(Some(backup)) => {
                    let passphrase = secret("Passphrase", window, cx);
                    this.open_modal(Modal::Restore { backup, passphrase }, window, cx)
                }
                Ok(None) => {}
                Err(e) => window.push_notification(
                    Notification::error(format!("Could not open the file: {e}")),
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
            Some("Type the new passphrase twice.")
        } else if new != again {
            Some("The two passphrases differ.")
        } else {
            None
        };
        if d.error.is_some() {
            return false;
        }
        let new = Passphrase(new);
        self.client.send(match d.backup {
            true => Command::Backup(new),
            false => Command::SetPassphrase(Some(new)),
        });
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
                .label("Remove passphrase")
                .danger()
                .outline()
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.client.send(Command::SetPassphrase(None));
                    this.close_modal(window, cx);
                }))
        });
        let help = if d.backup {
            "A file with your identity, contacts and messages, to restore if you lose this device \
             or to move to another. Choose a long passphrase: whoever has the file and guesses it \
             becomes you. Nobody can recover a forgotten one."
        } else {
            "Without a passphrase, anyone who can read this device's files can open your profile. \
             With one, Hearth asks for it at each start. Nobody can recover a forgotten \
             passphrase: not even the relay."
        };
        let [new, again] = d.new.each_ref().map(|f| Input::new(f).mask_toggle());
        dialog
            .title(match (d.backup, self.passphrase) {
                (true, _) => "Back up this profile",
                (false, true) => "Change passphrase",
                (false, false) => "Set a passphrase",
            })
            .child(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(field("New passphrase", new, p))
                    .child(field("Repeat it", again, p))
                    .children(refusal(d.error, p)),
            )
            .footer(self.footer_after(remove, Some("Save"), cx))
    }

    pub(super) fn restore_dialog(
        &self,
        dialog: Dialog,
        passphrase: &Entity<InputState>,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let help = "Your identity, contacts and messages come here, and the device you had goes \
                    offline: a backup is for one that replaces it.";
        let passphrase = Input::new(passphrase).mask_toggle();
        dialog
            .title("Restore a backup")
            .child(v_flex().gap_4().child(note(help, p)).child(field(
                "Passphrase of the backup",
                passphrase,
                p,
            )))
            .footer(self.footer(Some("Restore"), cx))
    }
}
