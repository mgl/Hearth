//! One file that backs up all the relays, and brings them back: a backup for
//! each profile, as each has an identity of its own.

use super::*;
use clos_client::{Backups, join_backups, split_backup};
use std::collections::VecDeque;

/// The backups that make a file, by profile, as they come.
pub(super) struct BackingUp(Vec<(String, Option<Vec<u8>>)>);

/// The backups of a file on their way back.
pub(super) struct Restoring {
    left: VecDeque<Vec<u8>>,
    passphrase: Passphrase,
    /// The profile that takes the next one, or took the last one (`taken`).
    into: String,
    taken: bool,
    /// The one they were asked for.
    first: String,
}

impl Relays {
    pub(super) fn back_up(
        &mut self,
        passphrase: &Passphrase,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ready = |s: &&Space| s.app(cx).is_some_and(|a| a.read(cx).start.ready);
        let open: Vec<_> = self.spaces.iter().filter(ready).collect();
        for app in open.iter().filter_map(|s| s.app(cx)) {
            app.read(cx)
                .client
                .send(Command::Backup(passphrase.clone()));
        }
        let parts = open.iter().map(|s| (s.profile.clone(), None)).collect();
        if open.len() < self.spaces.len() {
            let some = t!(
                "Some relays are not in this backup, as their profile is not open. Open them, then \
                 make another one."
            );
            window.push_notification(Notification::warning(some), cx);
        }
        self.backing_up = Some(BackingUp(parts));
    }

    pub(super) fn backed_up(
        &mut self,
        app: &Entity<ClosApp>,
        data: &[u8],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let there: Vec<_> = self.spaces.iter().map(|s| s.profile.clone()).collect();
        let from = &app.read(cx).start.profile;
        let Some(BackingUp(parts)) = &mut self.backing_up else {
            return;
        };
        if let Some((_, part)) = parts.iter_mut().find(|(p, _)| p == from) {
            *part = Some(data.to_vec());
        }
        // one may have been removed since
        parts.retain(|(profile, _)| there.contains(profile));
        if parts.iter().any(|(_, part)| part.is_none()) {
            return;
        }
        let parts = std::mem::take(parts).into_iter().filter_map(|(_, p)| p);
        let file = Arc::new(join_backups(parts.collect()));
        self.backing_up = None;
        for shown in self
            .spaces
            .iter()
            .filter_map(|s| s.app(cx))
            .cloned()
            .collect::<Vec<_>>()
        {
            shown.update(cx, |app, cx| app.dialog_done(window, cx));
        }
        app.update(cx, |app, cx| {
            let mime = "application/octet-stream";
            let saved = |app: &mut ClosApp, window: &mut Window, cx: &mut Context<ClosApp>| {
                app.change_backups(|b, now| {
                    let daily = b.daily.take();
                    *b = Backups {
                        daily,
                        ..Backups::made(now)
                    };
                });
                window.push_notification(Notification::success(t!("Backup saved.")), cx);
                cx.emit(Asked::BackupSaved);
                cx.notify();
            };
            app.write_file("clos-backup.clos", mime, file, saved, window, cx);
        });
    }

    /// Bring back what a file holds: the first profile in the place of `app`,
    /// which is new, and the others beside it, one after the other.
    pub(super) fn restore(
        &mut self,
        app: &Entity<ClosApp>,
        file: Vec<u8>,
        passphrase: Passphrase,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let left = VecDeque::from(split_backup(file));
        if self.spaces.len() - 1 + left.len() > MAX_RELAYS {
            app.update(cx, |app, cx| app.dialog_failed(cx));
            return Self::full(window, cx);
        }
        let first = app.read(cx).start.profile.clone();
        self.restoring = Some(Restoring {
            left,
            passphrase,
            into: first.clone(),
            taken: false,
            first,
        });
        self.restore_next(window, cx);
    }

    fn restore_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &mut self.restoring else {
            return;
        };
        let Some(backup) = r.left.pop_front() else {
            return self.restored_all(window, cx);
        };
        // the last one took its place: one more
        let more = std::mem::take(&mut r.taken);
        if more {
            r.into = Profiles::fresh();
        }
        let (into, passphrase) = (r.into.clone(), r.passphrase.clone());
        let others = self.spaces.iter().filter(|s| s.profile != into);
        let here = others.filter_map(|s| s.app(cx)).map(|a| a.read(cx).me);
        let restore = Command::Restore {
            backup,
            passphrase: passphrase.clone(),
            here: here.collect(),
        };
        if more {
            self.open(into.clone(), vec![restore], window, cx);
        } else if let Some(i) = self.place(&into) {
            self.send_to(i, restore, cx);
        }
        if let Some(i) = self.place(&into) {
            let boot = self.spaces[i].boot.clone();
            boot.update(cx, |b, _| b.restores(passphrase.0.clone()));
        }
    }

    /// A profile is open: if it comes from a backup, its settings are there
    /// for the next ones.
    pub(super) fn after_restored(
        &mut self,
        app: &Entity<ClosApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let profile = &app.read(cx).start.profile;
        let r = self.restoring.as_ref();
        if r.is_some_and(|r| r.taken && r.into == *profile) {
            self.restore_next(window, cx);
        }
    }

    /// A profile that comes from elsewhere has taken the place of this one.
    /// Its `Boot` opens it again; in a browser, the page starts again once
    /// they are all there.
    pub(super) fn restored(
        &mut self,
        app: &Entity<ClosApp>,
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused))] window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.spaces.len() == 1 {
            self.opener.together.start_over();
        }
        let profile = &app.read(cx).start.profile;
        let r = self.restoring.as_mut().filter(|r| r.into == *profile);
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused))]
        let backup = r.map(|r| r.taken = true).is_some();
        #[cfg(target_arch = "wasm32")]
        match backup {
            true => self.restore_next(window, cx),
            false => crate::web::reload(),
        }
    }

    pub(super) fn not_restored(&mut self, here: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = &mut self.restoring {
            if !here {
                r.left.clear(); // they have the same passphrase
            }
            self.restore_next(window, cx);
        }
    }

    fn restored_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.restoring.take() else {
            return;
        };
        if !r.taken && r.into != r.first {
            // opened for one that did not come
            self.remove(&r.into, window, cx);
        }
        if !r.taken && r.into == r.first {
            if let Some(i) = self.place(&r.first)
                && let Some(app) = self.spaces[i].app(cx).cloned()
            {
                app.update(cx, |app, cx| app.dialog_failed(cx));
            }
            return;
        }
        tracing::debug!("ui: backup restored");
        let saved = self.save_order(cx);
        cx.spawn(async move |_, _| {
            saved.await;
            #[cfg(target_arch = "wasm32")]
            crate::web::reload();
        })
        .detach();
    }
}
