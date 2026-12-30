//! When all the relays lock: once nobody used the app for a while, or when the
//! user asks. One passphrase opens them all again.

use super::*;
use gpui::{MouseDownEvent, MouseMoveEvent, ScrollEvent, canvas};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Idle {
    /// When the user last did something, by the clock of the system: it goes
    /// on while the computer sleeps.
    last: u64,
    /// Waits for the time to come.
    waiting: Option<Task<()>>,
}

impl Idle {
    /// The user is there.
    pub(super) fn used(&mut self) {
        self.last = hearth_client::now_millis();
    }

    /// How long until it locks after so many minutes, or nothing once it is
    /// time. Never while the user is busy without the mouse or the keyboard.
    pub(super) fn left(&mut self, after: u16, busy: bool, now: u64) -> Option<Duration> {
        if busy {
            self.last = now;
        }
        left(after, self.last, now)
    }
}

/// How long until it locks: nothing left once it is time. A clock put back
/// starts the count again.
fn left(after: u16, last: u64, now: u64) -> Option<Duration> {
    let after = u64::from(after) * 60_000;
    let left = after.checked_sub(now.saturating_sub(last))?;
    (left > 0).then(|| Duration::from_millis(left))
}

/// Minutes without the user before it locks.
pub(super) fn locks_after(all: &Together) -> Option<u16> {
    all.passphrase()?;
    all.settings()?.auto_lock
}

impl Relays {
    fn locks_after(&self) -> Option<u16> {
        locks_after(&self.opener.together)
    }

    /// Whether the relay on screen asks for the passphrase again.
    pub(super) fn locked(&self, cx: &App) -> bool {
        let app = self.spaces.get(self.current).and_then(|s| s.app(cx));
        app.is_some_and(|a| a.read(cx).lock.on())
    }

    pub(super) fn apps(&self, cx: &App) -> Vec<Entity<HearthApp>> {
        let apps = self.spaces.iter().filter_map(|s| s.app(cx).cloned());
        apps.collect()
    }

    /// Lock if it is time, or say how long is left.
    fn idle(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Duration> {
        let after = self.locks_after()?;
        if self.locked(cx) {
            return None;
        }
        let busy = self.apps(cx).iter().any(|a| a.read(cx).listens());
        let left = self.idle.left(after, busy, hearth_client::now_millis());
        if left.is_none() {
            self.lock(window, cx);
        }
        left
    }

    /// The user did something. After a sleep of the computer, this may come
    /// before the wait ends: it is then too late.
    pub(super) fn seen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for app in self.apps(cx) {
            app.update(cx, |app, _| app.present());
        }
        if self.idle(window, cx).is_some() {
            self.idle.used();
        }
    }

    /// Count the time without the user from now, if it matters.
    pub(super) fn count_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.idle.waiting = None;
        self.idle.used();
        if self.locks_after().is_none() || self.locked(cx) {
            return;
        }
        self.idle.waiting = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(Some(left)) = this.update_in(cx, |this, window, cx| this.idle(window, cx))
            {
                cx.background_executor().timer(left).await;
            }
        }));
    }

    /// Hears the mouse wherever it goes in the window, a dialog included.
    pub(super) fn watch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let counts = self.locks_after().is_some() || self.in_call(cx).is_some();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if !counts {
                    return;
                }
                fn hear<E: gpui::MouseEvent>(view: gpui::WeakEntity<Relays>, window: &mut Window) {
                    window.on_mouse_event(move |_: &E, phase, window, cx| {
                        if phase == gpui::DispatchPhase::Capture {
                            let _ = view.update(cx, |this, cx| this.seen(window, cx));
                        }
                    });
                }
                hear::<MouseMoveEvent>(view.clone(), window);
                hear::<MouseDownEvent>(view.clone(), window);
                hear::<ScrollEvent>(view.clone(), window);
            },
        )
        .absolute()
        .size_0()
    }

    /// The user asks for it.
    pub(super) fn lock_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_call(cx).is_some() {
            let text = t!("Hearth does not lock during a call.");
            window.push_notification(Notification::info(text), cx);
        } else {
            self.lock(window, cx);
        }
    }

    pub(super) fn lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // on screen, one that can ask for the passphrase
        let asks = |s: &Space| s.app(cx).is_some();
        if !self.spaces.get(self.current).is_some_and(asks)
            && let Some(i) = self.spaces.iter().position(asks)
        {
            self.show(i, true, window, cx);
        }
        self.modal = None;
        self.idle.waiting = None;
        for app in self.apps(cx) {
            app.update(cx, |app, cx| app.lock(window, cx));
        }
        cx.notify();
    }

    /// The passphrase was typed on a relay: it is that of all of them.
    pub(super) fn unlocked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.opener.together.passphrase() {
            for app in self.apps(cx).iter().map(|a| a.read(cx)) {
                if app.lock.on() {
                    app.client.send(Command::Unlock(Passphrase(p.clone())));
                }
            }
        }
        self.count_idle(window, cx);
        self.follow_links(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_puts_it_off() {
        let minute = 60_000;
        let mut idle = Idle {
            last: minute,
            waiting: None,
        };
        let minutes = |n: u64| Some(Duration::from_secs(60 * n));
        assert_eq!(idle.left(5, false, 2 * minute), minutes(4));
        assert_eq!(idle.left(5, true, 9 * minute), minutes(5));
        assert_eq!(idle.left(5, false, 13 * minute), minutes(1));
        assert_eq!(idle.left(5, false, 14 * minute), None);
    }

    #[test]
    fn it_is_time_once_so_many_minutes_went_by() {
        let ms = |n| Some(Duration::from_millis(n));
        assert_eq!(left(1, 5, 5), ms(60_000));
        assert_eq!(left(5, 0, 299_999), ms(1));
        assert_eq!(left(5, 0, 300_000), None);
        assert_eq!(left(5, 0, 90_000_000), None);
        assert_eq!(left(5, 1000, 0), ms(300_000), "a clock put back");
    }
}
