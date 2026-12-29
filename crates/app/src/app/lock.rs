//! The lock: the app asks for the passphrase again once nobody used it for a
//! while. It still runs behind: messages arrive, and calls ring.

use super::*;
use crate::boot::{lock_screen, passphrase_input};
use gpui::{MouseDownEvent, MouseMoveEvent, ScrollEvent, canvas};
use std::time::Duration;

/// Notices kept for when the user is back, at most.
const HELD_MAX: usize = 20;

#[derive(Default)]
pub(super) struct Lock {
    /// Minutes without the user before it locks.
    pub(super) after: Option<u16>,
    /// When the user last did something, by the clock of the system: it goes
    /// on while the computer sleeps.
    last: u64,
    /// Waits for the time to come.
    waiting: Option<Task<()>>,
    screen: Option<Screen>,
    /// What to tell once it opens.
    held: Vec<Event>,
}

struct Screen {
    input: Entity<InputState>,
    wrong: bool,
    busy: bool,
    _enter: Subscription,
}

/// How long until it locks: nothing left once it is time. A clock put back
/// starts the count again.
fn left(after: u16, last: u64, now: u64) -> Option<Duration> {
    let after = u64::from(after) * 60_000;
    let left = after.checked_sub(now.saturating_sub(last))?;
    (left > 0).then(|| Duration::from_millis(left))
}

impl Lock {
    /// Whether the passphrase is asked for.
    pub(super) fn on(&self) -> bool {
        self.screen.is_some()
    }

    /// The user is there.
    pub(super) fn used(&mut self) {
        self.last = hearth_client::now_millis();
    }

    /// Tell this once it opens.
    pub(super) fn hold(&mut self, e: Event) {
        if self.held.len() == HELD_MAX {
            self.held.remove(0);
        }
        self.held.push(e);
    }
}

impl HearthApp {
    /// Whether the user is busy with something that needs neither the mouse
    /// nor the keyboard.
    fn listens(&self) -> bool {
        self.call.is_some() || self.recording.is_some() || self.playing.is_some()
    }

    /// Lock if it is time, or say how long is left.
    fn idle(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Duration> {
        let after = self.lock.after.filter(|_| self.passphrase)?;
        if self.lock.on() {
            return None;
        }
        if self.listens() {
            self.lock.used();
        }
        let left = left(after, self.lock.last, hearth_client::now_millis());
        if left.is_none() {
            self.lock_screen_on(window, cx);
        }
        left
    }

    /// The user did something. After a sleep of the computer, this may come
    /// before the wait ends: it is then too late.
    pub(super) fn seen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.idle(window, cx).is_some() {
            self.lock.used();
        }
    }

    /// Count the time without the user from now, if it matters.
    pub(super) fn count_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lock.waiting = None;
        self.lock.used();
        if self.lock.after.is_none() || !self.passphrase || self.lock.on() {
            return;
        }
        self.lock.waiting = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(Some(left)) = this.update_in(cx, |this, window, cx| this.idle(window, cx))
            {
                cx.background_executor().timer(left).await;
            }
        }));
    }

    /// Hears the mouse wherever it goes in the window, a
    /// dialog included.
    pub(super) fn watch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let counts = self.lock.after.is_some() && self.passphrase;
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if !counts {
                    return;
                }
                fn hear<E: gpui::MouseEvent>(
                    view: gpui::WeakEntity<HearthApp>,
                    window: &mut Window,
                ) {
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
        if !self.passphrase {
            let text = t!("Set a passphrase first: it is what opens Hearth again.");
            window.push_notification(Notification::info(text), cx);
        } else if self.call.is_some() {
            let text = t!("Hearth does not lock during a call.");
            window.push_notification(Notification::info(text), cx);
        } else {
            self.lock_screen_on(window, cx);
        }
    }

    fn lock_screen_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock.on() {
            return;
        }
        self.client.send(Command::Lock);
        self.close_modal(window, cx);
        window.close_all_dialogs(cx);
        window.clear_notifications(cx);
        self.picking = None;
        let input = passphrase_input(window, cx);
        input.update(cx, |s, cx| s.focus(window, cx));
        let enter = cx.subscribe_in(&input, window, |this, _, e, _, cx| {
            if let InputEvent::PressEnter { .. } = e {
                this.unlock(cx);
            }
        });
        self.lock.waiting = None;
        self.lock.screen = Some(Screen {
            input,
            wrong: false,
            busy: false,
            _enter: enter,
        });
        tracing::debug!("ui: locked");
        cx.notify();
    }

    fn unlock(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &mut self.lock.screen else {
            return;
        };
        let typed = s.input.read(cx).value().to_string();
        if s.busy || typed.is_empty() {
            return;
        }
        s.busy = true;
        self.client.send(Command::Unlock(Passphrase(typed)));
        cx.notify();
    }

    pub(super) fn lock_changed(
        &mut self,
        state: LockState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = &mut self.lock.screen else {
            return;
        };
        match state {
            LockState::Locked => {}
            LockState::WrongPassphrase => {
                (s.wrong, s.busy) = (true, false);
                s.input.update(cx, |s, cx| {
                    s.set_value("", window, cx);
                    s.focus(window, cx);
                });
            }
            LockState::Open => {
                self.lock.screen = None;
                window.focus(&self.focus, cx);
                self.count_idle(window, cx);
                for e in std::mem::take(&mut self.lock.held) {
                    self.on_event(e, window, cx);
                }
                self.mark_read(window, cx);
                tracing::debug!("ui: unlocked");
            }
        }
    }

    /// What shows in place of the app while it is locked.
    pub(super) fn render_lock(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.lock.screen.as_ref()?;
        let called = !self.incoming.is_empty();
        let note = called.then(|| t!("Someone is calling: unlock to answer.").into());
        let screen = lock_screen(
            (&s.input, s.wrong, s.busy),
            note,
            cx.listener(|this, _: &ClickEvent, _, cx| this.unlock(cx)),
            cx,
        );
        let screen = screen.on_action(cx.listener(|this, _: &Quit, _, cx| {
            this.shutdown();
            cx.quit();
        }));
        Some(screen.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_time_once_so_many_minutes_went_by() {
        let ms = |n| Some(Duration::from_millis(n));
        assert_eq!(left(1, 5, 5), ms(60_000));
        assert_eq!(left(5, 0, 299_999), ms(1));
        assert_eq!(left(5, 0, 300_000), None);
        assert_eq!(left(5, 0, 90_000_000), None);
        assert_eq!(left(5, 1000, 0), ms(300_000), "a clock put back");
    }

    #[test]
    fn the_last_notices_are_kept_for_later() {
        let mut lock = Lock::default();
        for n in 0..HELD_MAX + 2 {
            lock.hold(Event::Error(n.to_string().into()));
        }
        assert_eq!(lock.held.len(), HELD_MAX);
        assert!(matches!(&lock.held[0], Event::Error(t) if t.to_string() == "2"));
        assert!(!lock.on());
    }
}
