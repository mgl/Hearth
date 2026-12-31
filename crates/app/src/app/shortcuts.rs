//! The part of the settings that lists the keyboard shortcuts.

use super::settings::card;
use super::*;
use gpui_component::kbd::Kbd;

/// A combination with the key of the shortcuts, as the system writes it.
fn with_command(key: &str) -> String {
    match cfg!(target_os = "macos") {
        true => format!("{COMMAND_KEY}{}", key.replace("Shift+", "⇧")),
        false => format!("{COMMAND_KEY}+{key}"),
    }
}

impl HearthApp {
    pub(super) fn shortcuts_part(&self, p: Pal) -> Div {
        let (send, line) = match self.preferences.enter_sends {
            true => ("Enter".to_string(), "Shift+Enter".to_string()),
            false => (with_command("Enter"), "Enter".to_string()),
        };
        let c = with_command;
        let between = match cfg!(target_os = "macos") {
            true => "⌥↑ / ⌥↓",
            false => "Alt+↑ / Alt+↓",
        };
        let anywhere = vec![
            (c("F"), t!("Search")),
            (c("N"), t!("Add contact")),
            (c("Shift+N"), t!("New group")),
            (
                c("I"),
                t!("Details of the conversation, members of the group"),
            ),
            (between.into(), t!("Previous or next conversation")),
            (c("1–9"), t!("Go to another relay")),
            (c(","), t!("Settings")),
            (c("/"), t!("Keyboard shortcuts")),
            (c("L"), t!("Lock Hearth, if it has a passphrase")),
            (c("Q"), t!("Quit Hearth")),
        ];
        // a page does not close its own window
        let web = cfg!(target_arch = "wasm32");
        let quit = c("Q");
        let anywhere = anywhere.into_iter().filter(|(k, _)| !web || *k != quit);
        let writing = vec![
            (send, t!("Send")),
            (line, t!("New line")),
            (
                "↑".into(),
                t!("Edit your last message, when nothing is written"),
            ),
            (c("V"), t!("Paste text, a picture or files")),
            (
                "Esc".into(),
                t!("Close what is open, stop replying or editing"),
            ),
        ];
        let mut calls = vec![
            (c("Shift+M"), t!("Mute or unmute your microphone")),
            (c("Shift+D"), t!("Stop hearing the call, or hear it again")),
            (c("Shift+E"), t!("Turn your camera on or off")),
        ];
        if self.push_to_talk.on {
            calls.push((key_name(&self.push_to_talk.key), t!("Hold to talk")));
        }
        let list = |of: Vec<(String, Cow<'static, str>)>| {
            card(
                of.into_iter().map(|(keys, what)| shortcut(keys, what, p)),
                p,
            )
        };
        v_flex()
            .gap_4()
            .child(list(anywhere.collect()))
            .child(section_title(t!("Messages"), p))
            .child(list(writing))
            .child(section_title(t!("In a call"), p))
            .child(list(calls))
    }
}

fn shortcut(keys: String, what: Cow<'static, str>, p: Pal) -> Div {
    h_flex()
        .gap_4()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(p.fg)
                .child(said(what)),
        )
        .child(
            div()
                .id(ElementId::Name(keys.clone().into()))
                .role(Role::Label)
                .aria_value(keys.clone())
                .child(Kbd::label(keys)),
        )
}
