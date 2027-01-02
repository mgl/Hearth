//! Push-to-talk: the key that opens the microphone while it is held.

use super::*;
use crate::hotkey::Hotkey;
use async_channel::Receiver;
use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, OperatingSystem};
use std::cell::Cell;
use std::rc::Rc;

/// How keys are written here, and shown.
pub(super) const HERE: OperatingSystem = if cfg!(target_os = "macos") {
    OperatingSystem::Mac
} else if cfg!(target_os = "windows") {
    OperatingSystem::Windows
} else {
    OperatingSystem::Linux
};

pub(super) fn parse_key(key: &str) -> Option<Keystroke> {
    Keystroke::parse_with_os(key, HERE).ok()
}

/// Whether a key may be held to talk: one that types nothing, or text could
/// not be written during a call.
pub(super) fn holds(k: &Keystroke) -> bool {
    let m = &k.modifiers;
    let function = k.key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok());
    let alone = function.is_some_and(|n| n > 0) || matches!(&k.key[..], "insert" | "pause");
    // modifiers held with nothing else are not keys here
    let modifier = matches!(
        &k.key[..],
        "" | "control" | "ctrl" | "shift" | "alt" | "platform" | "function"
    );
    !modifier && (alone || (m.control || m.alt || m.platform) && k.key != "escape")
}

/// The key as the settings show it.
pub(super) fn key_name(key: &str) -> String {
    match parse_key(key) {
        Some(k) => shown(&k),
        None => key.to_uppercase(),
    }
}

/// Keys as a keyboard shows them.
pub(super) fn shown(k: &Keystroke) -> String {
    let (m, mac) = (&k.modifiers, cfg!(target_os = "macos"));
    let mut name = String::new();
    for (held, modifier) in [
        (m.control, if mac { "⌃" } else { "Ctrl+" }),
        (m.alt, if mac { "⌥" } else { "Alt+" }),
        (m.shift, if mac { "⇧" } else { "Shift+" }),
        (m.platform, if mac { "⌘" } else { "Super+" }),
    ] {
        if held {
            name += modifier;
        }
    }
    let arrow = match &k.key[..] {
        "up" => "↑",
        "down" => "↓",
        "left" => "←",
        "right" => "→",
        _ => "",
    };
    if !arrow.is_empty() {
        return name + arrow;
    }
    let mut rest = k.key.chars();
    name.extend(rest.next().into_iter().flat_map(char::to_uppercase));
    name + rest.as_str()
}

/// Who saw the key pressed, and so will see it released.
#[derive(Clone, Copy)]
pub(super) enum Held {
    /// This window, while it has the focus.
    Here,
    /// The desktop, whichever app has it.
    Anywhere,
}

/// Whether the key is held.
#[derive(Clone, Copy, Default)]
pub(super) struct Talking {
    here: bool,
    anywhere: bool,
}

impl Talking {
    pub(super) fn any(self) -> bool {
        self.here || self.anywhere
    }

    /// Whether that starts or stops talking.
    fn set(&mut self, by: Held, down: bool) -> bool {
        let before = self.any();
        match by {
            Held::Here => self.here = down,
            Held::Anywhere => self.anywhere = down,
        }
        before != self.any()
    }
}

/// The key as the desktop tells it, in a call. It goes with the call from a
/// window to the next: the desktop may ask the user each time we want it.
pub(crate) struct TalkKey {
    key: String,
    /// Heard until this is dropped.
    _heard: Option<Hotkey>,
    downs: Receiver<bool>,
    /// Whether it is held.
    down: Rc<Cell<bool>>,
}

impl TalkKey {
    fn new(key: String, cx: &App) -> Option<Self> {
        let k = parse_key(&key)?;
        let (tx, downs) = async_channel::unbounded();
        Some(Self {
            _heard: crate::hotkey::listen(&k, tx, cx),
            key,
            downs,
            down: Rc::default(),
        })
    }

    /// What it tells, from now on: only one hears it.
    pub fn follow(&self) -> impl AsyncFnMut() -> Option<bool> + use<> {
        let (downs, held) = (self.downs.clone(), self.down.clone());
        async move || {
            let down = downs.recv().await.ok();
            held.set(down == Some(true));
            down
        }
    }
}

impl ClosApp {
    /// Hold or release the microphone's key.
    pub(super) fn talk(&mut self, by: Held, down: bool) {
        if self.talking.set(by, down) {
            self.client.send(Command::Talk(self.talking.any()));
        }
    }

    /// Ask the desktop for the key during calls only: no other app may hear
    /// it meanwhile.
    pub(super) fn listen_to_talk_key(&mut self, cx: &mut Context<Self>) {
        let on = self.push_to_talk.on && self.call.is_some();
        let key = on.then(|| self.push_to_talk.key.clone());
        if self.hotkey.as_ref().map(|(k, _)| &k.key) == key.as_ref() {
            return;
        }
        self.hotkey = None; // the old key first: the new one may be the same
        self.talk(Held::Anywhere, false);
        if let Some(key) = key.and_then(|key| TalkKey::new(key, cx)) {
            self.hear_talk_key(key, cx);
        }
    }

    pub(super) fn hear_talk_key(&mut self, key: TalkKey, cx: &mut Context<Self>) {
        self.talking.anywhere = key.down.get();
        let mut next = key.follow();
        let task = cx.spawn(async move |this, cx| {
            loop {
                let down = next().await;
                let heard = this.update(cx, |this, cx| {
                    // released too if the desktop stops telling
                    this.talk(Held::Anywhere, down.unwrap_or(false));
                    cx.notify();
                });
                if down.is_none() || heard.is_err() {
                    break;
                }
            }
        });
        self.hotkey = Some((key, task));
    }

    /// Whether it was the key to hold.
    pub(super) fn talk_key_down(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if !self.push_to_talk.on || self.call.is_none() {
            return false;
        }
        let key = parse_key(&self.push_to_talk.key);
        let held =
            key.is_some_and(|k| k.key == e.keystroke.key && k.modifiers == e.keystroke.modifiers);
        if held {
            self.talk(Held::Here, true);
            cx.stop_propagation();
            cx.notify();
        }
        held
    }

    /// The modifiers may be released before the key, or after.
    pub(super) fn talk_key_up(&mut self, e: &KeyUpEvent, cx: &mut Context<Self>) {
        let key = parse_key(&self.push_to_talk.key);
        if self.talking.here && key.is_some_and(|k| k.key == e.keystroke.key) {
            self.talk(Held::Here, false);
            cx.notify();
        }
    }

    /// Take the next key pressed for the one to hold, in the settings.
    pub(super) fn choose_talk_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let here = window.window_handle();
        self.choosing_key = Some(cx.intercept_keystrokes(move |e, window, cx| {
            if window.window_handle() != here {
                return;
            }
            cx.stop_propagation();
            let k = e.keystroke.clone();
            let _ = view.update(cx, |this, cx| {
                if k.key == "escape" {
                    this.choosing_key = None;
                } else if holds(&k) {
                    this.choosing_key = None;
                    let key = k.unparse(HERE);
                    this.client.send(Command::SetPushToTalk(PushToTalk {
                        key,
                        ..this.push_to_talk.clone()
                    }));
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The setting, and its key once it is on.
    pub(super) fn talk_setting(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let talk = &self.push_to_talk;
        let choosing = self.choosing_key.is_some();
        v_flex()
            .gap_2()
            .child(self.option(
                "push-to-talk",
                (
                    t!("Push to talk"),
                    t!("In a call, your microphone is heard only while you hold a key."),
                ),
                talk.on,
                |this, on| {
                    this.push_to_talk.on = on;
                    let talk = this.push_to_talk.clone();
                    this.client.send(Command::SetPushToTalk(talk));
                },
                p,
                cx,
            ))
            .when(talk.on, |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("talk-key")
                                .label(match choosing {
                                    true => t!("Press a key…").into(),
                                    false => key_name(&talk.key),
                                })
                                .outline()
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.choose_talk_key(window, cx)
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(p.muted_fg)
                                .child(t!(
                                    "A function key, Insert or Pause, or any key with Ctrl or Alt."
                                )),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_types_is_not_held_to_talk() {
        for (key, may) in [
            ("f8", true),
            ("insert", true),
            ("ctrl-space", true),
            ("alt-v", true),
            ("ctrl-shift-t", true),
            ("v", false),
            ("shift-v", false),
            ("space", false),
            ("f", false),
            ("enter", false),
            ("ctrl-escape", false),
            ("escape", false),
        ] {
            let k = parse_key(key).unwrap();
            assert_eq!(holds(&k), may, "{key}");
        }
    }

    #[test]
    fn talking_lasts_until_whoever_saw_the_key_sees_it_released() {
        let mut t = Talking::default();
        assert!(t.set(Held::Anywhere, true));
        // the window loses the focus while the desktop holds the key
        assert!(!t.set(Held::Here, true));
        assert!(!t.set(Held::Here, false));
        assert!(t.any());
        assert!(t.set(Held::Anywhere, false));
        assert!(!t.any());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn keys_are_shown_as_on_a_keyboard() {
        assert_eq!(key_name("ctrl-shift-space"), "Ctrl+Shift+Space");
        assert_eq!(key_name("alt-v"), "Alt+V");
        assert_eq!(key_name("alt-up"), "Alt+↑");
        assert_eq!(key_name("ctrl-,"), "Ctrl+,");
    }

    #[test]
    fn the_default_key_is_one_to_hold() {
        let key = PushToTalk::default().key;
        assert!(holds(&parse_key(&key).unwrap()));
        assert_eq!(key_name(&key), "F8");
    }
}
