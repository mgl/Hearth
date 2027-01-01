//! The lock, on one relay: the app asks for the passphrase again. It still runs
//! behind: messages arrive, and calls ring. [`Relays`] says when, for all.

use super::*;
use crate::boot::{lock_screen, passphrase_input};

/// Notices kept for when the user is back, at most.
const HELD_MAX: usize = 20;

/// How often the core is told that the user is there, ms.
const PRESENT_EVERY: u64 = 5000;

#[derive(Default)]
pub(super) struct Lock {
    /// Minutes without the user before it locks.
    pub(super) after: Option<u16>,
    /// Whether someone calls on another relay.
    pub(super) called: bool,
    screen: Option<Screen>,
    /// What to tell once it opens.
    pub(super) held: Vec<Event>,
}

struct Screen {
    input: Entity<InputState>,
    wrong: bool,
    busy: bool,
    _enter: Subscription,
}

/// Keep `e` for later, and the last ones only.
pub(super) fn hold(held: &mut Vec<Event>, e: Event) {
    if held.len() == HELD_MAX {
        held.remove(0);
    }
    held.push(e);
}

impl Lock {
    /// Whether the passphrase is asked for.
    pub(super) fn on(&self) -> bool {
        self.screen.is_some()
    }

    /// Tell this once it opens.
    pub(super) fn hold(&mut self, e: Event) {
        hold(&mut self.held, e);
    }
}

impl HearthApp {
    /// Whether the user is busy with something that needs neither the mouse
    /// nor the keyboard.
    pub(super) fn listens(&self, cx: &App) -> bool {
        self.call.is_some()
            || self.recording.is_some()
            || self.playing.is_some()
            || self.media_plays(cx)
    }

    /// The user did something. Tell the core, which looks after the absences
    /// in a call: now and then, or at once if it waits for that.
    pub(super) fn present(&mut self) {
        let Some(c) = &self.call else { return };
        let now = hearth_client::now_millis();
        if c.absence != Absence::Here || now.abs_diff(self.told_present) >= PRESENT_EVERY {
            self.told_present = now;
            self.client.send(Command::Present);
        }
    }

    /// The user asks for it, on all the relays.
    pub(super) fn lock_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.passphrase {
            let text = t!("Set a passphrase first: it is what opens Hearth again.");
            window.push_notification(Notification::info(text), cx);
        } else {
            cx.emit(Asked::Lock);
        }
    }

    pub(super) fn lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lock.on() {
            return;
        }
        self.client.send(Command::Lock);
        self.stop_media(cx);
        self.close_modal(window, cx);
        window.close_all_dialogs(cx);
        window.clear_notifications(cx);
        self.picking = None;
        let input = passphrase_input(window, cx);
        if self.start.shown {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
        let enter = cx.subscribe_in(&input, window, |this, _, e, _, cx| {
            if let InputEvent::PressEnter { .. } = e {
                this.unlock(cx);
            }
        });
        self.lock.screen = Some(Screen {
            input,
            wrong: false,
            busy: false,
            _enter: enter,
        });
        tracing::debug!("ui: locked");
        cx.notify();
    }

    /// What opens behind the lock does not take the keys typed.
    pub(super) fn keep_locked(&self, window: &mut Window, cx: &mut App) {
        if let Some(s) = &self.lock.screen {
            s.input.update(cx, |s, cx| s.focus(window, cx));
        }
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
        let shown = self.start.shown;
        let Some(s) = &mut self.lock.screen else {
            return;
        };
        match state {
            LockState::Locked => {}
            LockState::WrongPassphrase => {
                (s.wrong, s.busy) = (true, false);
                s.input.update(cx, |s, cx| {
                    s.set_value("", window, cx);
                    if shown {
                        s.focus(window, cx);
                    }
                });
            }
            LockState::Open => {
                self.lock.screen = None;
                if shown {
                    window.focus(&self.focus, cx);
                }
                for e in std::mem::take(&mut self.lock.held) {
                    self.on_event(e, window, cx);
                }
                self.look(window, cx);
                tracing::debug!("ui: unlocked");
                cx.emit(Asked::Unlocked);
            }
        }
    }

    /// What shows in place of the app while it is locked.
    pub(super) fn render_lock(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.lock.screen.as_ref()?;
        let called = self.lock.called || !self.incoming.is_empty();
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
