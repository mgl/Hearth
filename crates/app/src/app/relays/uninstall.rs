//! The dialog that uninstalls Clos. It speaks of backups first: the profile
//! stays on the computer unless the user asks otherwise, and then says twice
//! that nobody can bring it back.

use super::*;
use crate::app::dialogs::Sealed;
use crate::uninstall::{self, Left};
use clos_client::{Backups, now_millis};
use gpui_component::checkbox::Checkbox;
use std::time::{Duration, Instant};

/// How long a backup asked for here may take to come back to it.
const BACKUP_WITHIN: Duration = Duration::from_secs(600);
/// How long the profiles may take to save and close.
const CLOSE_WITHIN: Duration = Duration::from_secs(10);
const DAY: u64 = 24 * 3600 * 1000;

#[derive(Default)]
pub(super) struct Uninstall {
    /// The profile goes too.
    erase: bool,
    /// And the user said they know what that means.
    sure: bool,
    error: Option<SharedString>,
    /// It is being done.
    going: bool,
}

impl Uninstall {
    fn may_go(&self) -> bool {
        !self.going && (!self.erase || self.sure)
    }
}

/// What the user has to bring their profile back.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Saved {
    /// No profile is open to tell.
    Unknown,
    Never,
    /// A backup of today.
    Fresh(u64),
    Old(u64),
    Daily(std::path::PathBuf),
    /// Those of each day no longer come.
    Stopped,
}

fn saved(b: &Backups, fails: bool, now: u64) -> Saved {
    match (&b.daily, b.last) {
        (Some(_), _) if fails => Saved::Stopped,
        (Some(d), _) => Saved::Daily(d.file.clone()),
        (None, Some(last)) if now.saturating_sub(last) < DAY => Saved::Fresh(last),
        (None, Some(last)) => Saved::Old(last),
        (None, None) => Saved::Never,
    }
}

impl Saved {
    /// Whether it is enough to lose nothing.
    fn is_good(&self) -> bool {
        matches!(self, Self::Fresh(_) | Self::Daily(_))
    }

    fn told(&self) -> Cow<'static, str> {
        match self {
            Self::Unknown => t!("Unlock Clos to see your backups, and to make one."),
            Self::Never => t!(
                "You have no backup. Your identity, contacts and messages are on this computer \
                 only."
            ),
            Self::Fresh(last) => t!("Your last backup is of %{date}.", date = fmt_time(*last)),
            Self::Old(last) => t!(
                "Your last backup is of %{date}. What came since would be lost with this device.",
                date = fmt_day(*last)
            ),
            Self::Daily(file) => t!(
                "A backup is made every day in %{file}.",
                file = file.display().to_string()
            ),
            Self::Stopped => {
                t!("The backup of each day no longer works. See why in the settings.")
            }
        }
    }
}

impl Relays {
    /// An open profile, to ask about backups and to make one: the one on
    /// screen if it can be.
    fn open_app(&self, cx: &App) -> Option<Entity<ClosApp>> {
        if self.locked(cx) {
            return None;
        }
        let ready = |s: &Space| s.app(cx).filter(|a| a.read(cx).start.ready).cloned();
        let current = self.spaces.get(self.current).and_then(ready);
        current.or_else(|| self.spaces.iter().find_map(ready))
    }

    /// The user asked to uninstall, here or from outside: once the profiles
    /// are there, as the dialog tells what they have.
    pub(super) fn ask_uninstall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.uninstalls = true;
        self.follow_uninstall(window, cx);
    }

    pub(super) fn follow_uninstall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // an app that opens asks for a name in a dialog, which would take the
        // place of this one
        let opening = |s: &Space| {
            let boot = s.boot.read(cx);
            boot.is_opening() || boot.app().is_some_and(|a| !a.read(cx).start.ready)
        };
        if !self.uninstalls || self.spaces.is_empty() || self.spaces.iter().any(opening) {
            return;
        }
        self.uninstalls = false;
        self.open_dialog(Modal::Uninstall(Uninstall::default()), window, cx);
    }

    /// A backup was saved: back to the dialog that asked for it.
    pub(super) fn backup_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self.backs_up_first.take();
        if asked.is_some_and(|at| at.elapsed() < BACKUP_WITHIN) {
            self.ask_uninstall(window, cx);
        }
    }

    fn back_up_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.open_app(cx) else { return };
        self.modal = None;
        window.close_dialog(cx);
        self.backs_up_first = Some(Instant::now());
        app.update(cx, |app, cx| {
            app.open_passphrase(Sealed::Backup, window, cx)
        });
        cx.notify();
    }

    /// Close every profile, then remove Clos. The app ends there, or the
    /// dialog says what went wrong.
    fn uninstall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Uninstall(d)) = &mut self.modal else {
            return;
        };
        if !d.may_go() {
            return;
        }
        d.going = true;
        d.error = None;
        cx.notify();
        let erase = d.erase;
        let apps = self.spaces.iter().filter_map(|s| s.app(cx));
        let clients: Vec<_> = apps.map(|a| a.read(cx).client.clone()).collect();
        // all the profiles of the user go together: the others are run by
        // other apps, which quit first
        let (all, here) = crate::desk::here().unwrap_or_else(|| {
            let alone = clos_client::desks::Desks::new(self.profiles.path(""));
            (alone, String::new())
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = cx
                .background_executor()
                .spawn(async move {
                    // all at once, then wait for each
                    for c in &clients {
                        c.send(Command::Shutdown);
                    }
                    let end = Instant::now() + CLOSE_WITHIN;
                    for c in &clients {
                        let closed = c.stop(end.saturating_duration_since(Instant::now()));
                        anyhow::ensure!(closed, "a profile is busy");
                    }
                    let quit = uninstall::quit(&all, Some(&here));
                    anyhow::ensure!(quit, "another profile is busy");
                    uninstall::run(&all, erase)
                })
                .await;
            let Err(e) = done else {
                tracing::debug!("ui: uninstalled");
                // not as the app usually quits: nothing is left to save, nor
                // a place to save it to
                std::process::exit(0);
            };
            tracing::error!("could not uninstall: {e:#}");
            let _ = this.update(cx, |this, cx| {
                if let Some(Modal::Uninstall(d)) = &mut this.modal {
                    d.going = false;
                    let e = format!("{e:#}");
                    let told = t!(
                        "Could not uninstall: %{error}. Quit Clos, then try again.",
                        error = e
                    );
                    d.error = Some(told.into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_uninstall(
        &self,
        d: &Uninstall,
        dialog: Dialog,
        cancel: Button,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let what = match uninstall::left() {
            Left::Nothing => t!(
                "The program goes from this computer, with its shortcuts, its updates and its \
                 logs."
            ),
            Left::Package(command) => t!(
                "What Clos added for you goes from this computer. Then remove its package \
                 yourself: %{command}",
                command = command
            ),
            Left::Program(file) => t!(
                "What Clos added for you goes from this computer. Then delete the program \
                 yourself: %{file}",
                file = file.display().to_string()
            ),
        };
        let app = self.open_app(cx);
        let saved = app.as_ref().map_or(Saved::Unknown, |app| {
            let fails = crate::daily::trouble(cx).is_some();
            saved(&app.read(cx).backups(), fails, now_millis())
        });
        let set = |change: fn(&mut Uninstall, bool)| {
            cx.listener(move |this, on: &bool, _, cx| {
                if let Some(Modal::Uninstall(d)) = &mut this.modal {
                    change(d, *on);
                }
                cx.notify();
            })
        };
        let erase = Checkbox::new("uninstall-erase")
            .tab_index(1)
            .label(SharedString::from(t!(
                "Also delete my profile from this computer"
            )))
            .checked(d.erase)
            .disabled(d.going)
            .on_click(set(|d, on| {
                d.erase = on;
                d.sure = false;
            }));
        let fate = match d.erase {
            false => note(
                t!(
                    "Your profile stays on this computer: install Clos again, and you are back \
                     where you left."
                ),
                p,
            ),
            true => div().text_sm().text_color(p.danger).child(said(t!(
                "Your identity, contacts, groups and messages go from this computer, on all your \
                 relays. Nobody can bring them back without a backup and its passphrase, or \
                 another of your devices."
            ))),
        };
        let sure = d.erase.then(|| {
            let label = match saved.is_good() {
                true => t!("I know the passphrase of my backup"),
                false => t!("I accept to lose what no backup holds"),
            };
            Checkbox::new("uninstall-sure")
                .tab_index(1)
                .label(SharedString::from(label))
                .checked(d.sure)
                .disabled(d.going)
                .on_click(set(|d, on| d.sure = on))
        });
        let go = Button::new("dlg-ok")
            .danger()
            .disabled(!d.may_go())
            .waits(t!("Uninstall"), d.going)
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.uninstall(window, cx)));
        dialog
            .titled(t!("Uninstall Clos"))
            .body(
                v_flex()
                    .gap_4()
                    .child(note(what, p))
                    .child(self.backup_state(&saved, app.is_some(), p, cx))
                    .child(v_flex().gap_2().child(erase).child(fate).children(sure))
                    .children(refusal(d.error.clone(), p)),
            )
            .footer(DialogFooter::new().child(cancel).child(go))
    }

    /// What backup there is, and the way to make one now.
    fn backup_state(&self, saved: &Saved, open: bool, p: Pal, cx: &mut Context<Self>) -> Div {
        let (face, color) = match saved.is_good() {
            true => (I::ShieldCheck, p.success),
            false => (I::TriangleAlert, p.warning),
        };
        let passphrase = (!matches!(saved, Saved::Unknown | Saved::Never))
            .then(|| small(t!("A backup only opens with its passphrase."), p));
        let back_up = Button::new("uninstall-backup")
            .label(t!("Back up now…"))
            .primary()
            .small()
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.back_up_first(window, cx)),
            );
        v_flex()
            .p_3()
            .gap_2()
            .rounded(px(10.))
            .border_1()
            .border_color(p.border)
            .bg(p.card)
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(icon(face, 16., color).flex_none())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().text_sm().text_color(p.fg).child(said(saved.told())))
                            .children(passphrase),
                    ),
            )
            .children(open.then(|| h_flex().justify_end().child(back_up)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_client::{BackupKey, DailyBackup};

    #[test]
    fn the_dialog_tells_what_backup_there_is() {
        let mut b = Backups::default();
        assert_eq!(saved(&b, false, 0), Saved::Never);
        b = Backups::made(5);
        assert_eq!(saved(&b, false, DAY), Saved::Fresh(5));
        assert_eq!(saved(&b, false, DAY + 5), Saved::Old(5));
        let key = BackupKey::new("p").unwrap();
        b.daily = Some(DailyBackup::new("d".as_ref(), key, 0));
        let daily = Saved::Daily(b.daily.as_ref().unwrap().file.clone());
        assert_eq!(saved(&b, false, 9 * DAY), daily);
        assert_eq!(saved(&b, true, 9 * DAY), Saved::Stopped);
        let good = [Saved::Fresh(5), daily];
        assert!(good.iter().all(Saved::is_good));
        let bad = [Saved::Unknown, Saved::Never, Saved::Old(5), Saved::Stopped];
        assert!(!bad.iter().any(Saved::is_good));
    }

    #[test]
    fn the_profile_is_only_erased_once_the_user_is_sure() {
        let mut d = Uninstall::default();
        assert!(d.may_go(), "the profile stays");
        d.erase = true;
        assert!(!d.may_go());
        d.sure = true;
        assert!(d.may_go());
        d.going = true;
        assert!(!d.may_go(), "not twice");
    }
}
