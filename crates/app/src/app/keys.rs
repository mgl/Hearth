//! Keys that act on what is on screen, wherever the focus is.

use super::*;
use gpui::KeyDownEvent;
use gpui_base::TextSelection;

impl HearthApp {
    /// Close what is over the conversation, the last opened first. Whether
    /// there was something.
    pub(super) fn close_top(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.picking.is_some() {
            self.close_picker(window, cx);
        } else if self.reacting.take().is_some() {
            cx.notify();
        } else if self.viewer.is_some() {
            self.close_viewer(window, cx);
        } else if TextSelection::has_selection(window, cx) {
            TextSelection::clear(window, cx);
        } else {
            return false;
        }
        true
    }

    /// How many times "back" has something to leave, where one thing shows at
    /// a time: what is over the window, a dialog, a part of the settings, the
    /// settings, the conversation.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn depth(&self, window: &mut Window, cx: &mut App) -> u32 {
        if !self.narrow {
            return 0;
        }
        let settings = self.settings.is_some() as u32 + self.part_shown().is_some() as u32;
        let conversation = self.current.is_some() && !self.lists();
        self.is_covered() as u32
            + window.has_active_dialog(cx) as u32
            + settings
            + conversation as u32
    }

    /// Whether something small is over the window, a dialog aside.
    #[cfg(target_arch = "wasm32")]
    fn is_covered(&self) -> bool {
        let picks = self.picking.is_some() || self.reacting.is_some();
        self.menu.is_some() || picks || self.viewer.is_some()
    }

    /// Leave the topmost of what [`Self::depth`] counts.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_covered() {
            if self.menu.take().is_some() {
                self.focus_composer(window, cx);
                cx.notify();
            } else {
                self.close_top(window, cx);
            }
        } else if window.has_active_dialog(cx) {
            self.close_modal(window, cx);
        } else if self.settings.is_some() {
            self.settings_back(window, cx);
        } else {
            self.list_again(window, cx);
        }
    }

    /// Give the keys back to the composer, or to the window without one.
    pub(super) fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.writes() {
            true => self.composer.update(cx, |s, cx| s.focus(window, cx)),
            false => window.focus(&self.focus, cx),
        }
    }

    /// Whether the composer is on screen.
    fn writes(&self) -> bool {
        self.reads() && self.current.is_some_and(|c| !self.is_request(c))
    }

    /// Copy the text selected, or else the picture on screen. Whether there
    /// was one.
    pub(super) fn copy_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(id) = self.viewed() {
            self.copy_picture(&id, cx);
            return true;
        }
        let text = TextSelection::selected_text(window, cx);
        let some = !text.is_empty();
        if some {
            menus::copy(text, cx);
        }
        some
    }

    pub(super) fn key_down(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if e.keystroke.key == "escape" {
            if self.menu.is_none() && self.close_top(window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        // what is typed after a click among the messages is for the composer
        if !self.focus.is_focused(window) || !self.writes() || self.recording.is_some() {
            return;
        }
        let m = e.keystroke.modifiers;
        // a browser pastes by itself, where the focus is
        #[cfg(not(target_arch = "wasm32"))]
        if e.keystroke.key == "v" && m.secondary(cx) {
            self.focus_composer(window, cx);
            let item = cx.read_from_clipboard();
            if let Some(item) = item.filter(|i| !self.paste(i, window, cx)) {
                let text = item.text().unwrap_or_default();
                self.composer.update(cx, |s, cx| s.insert(text, window, cx));
            }
            cx.stop_propagation();
            return;
        }
        if m.control && !m.alt || m.platform {
            return;
        }
        let typed = e.keystroke.key_char.clone();
        let Some(typed) = typed.filter(|t| !t.chars().any(char::is_control)) else {
            return;
        };
        self.composer.update(cx, |s, cx| {
            s.focus(window, cx);
            // a browser then types it there by itself
            if cfg!(not(target_arch = "wasm32")) {
                s.insert(typed, window, cx);
            }
        });
        if cfg!(not(target_arch = "wasm32")) {
            cx.stop_propagation();
        }
    }
}
