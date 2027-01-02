//! The keyboard shortcuts: which keys do what, and the part of the settings
//! that lists them and changes them.

use super::settings::card;
use super::talk::{HERE, holds, parse_key, shown};
use super::*;
use gpui::{Action, Global, KeyBindingContextPredicate, Keystroke};
use gpui_component::kbd::Kbd;
use std::collections::BTreeMap;

/// What a key does, that the user chooses the key of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shortcut {
    Search,
    AddContact,
    NewGroup,
    Info,
    Previous,
    Next,
    Settings,
    Shortcuts,
    Lock,
    Quit,
    Mute,
    Deafen,
    Camera,
}

use Shortcut as S;

impl Shortcut {
    /// In the order of the settings.
    const ALL: [Self; 13] = [
        S::Search,
        S::AddContact,
        S::NewGroup,
        S::Info,
        S::Previous,
        S::Next,
        S::Settings,
        S::Shortcuts,
        S::Lock,
        S::Quit,
        S::Mute,
        S::Deafen,
        S::Camera,
    ];

    /// Its name in the profile, which never changes.
    fn name(self) -> &'static str {
        match self {
            S::Search => "search",
            S::AddContact => "add-contact",
            S::NewGroup => "new-group",
            S::Info => "info",
            S::Previous => "previous",
            S::Next => "next",
            S::Settings => "settings",
            S::Shortcuts => "shortcuts",
            S::Lock => "lock",
            S::Quit => "quit",
            S::Mute => "mute",
            S::Deafen => "deafen",
            S::Camera => "camera",
        }
    }

    /// Its keys until the user chooses others: `secondary` is Cmd on macOS,
    /// Ctrl elsewhere.
    fn usual(self) -> Keystroke {
        let keys = match self {
            S::Search => "secondary-f",
            S::AddContact => "secondary-n",
            S::NewGroup => "secondary-shift-n",
            S::Info => "secondary-i",
            S::Previous => "alt-up",
            S::Next => "alt-down",
            S::Settings => "secondary-,",
            S::Shortcuts => "secondary-/",
            S::Lock => "secondary-l",
            S::Quit => "secondary-q",
            S::Mute => "secondary-shift-m",
            S::Deafen => "secondary-shift-d",
            S::Camera => "secondary-shift-e",
        };
        parse_key(keys).expect("a key")
    }

    fn what(self) -> Cow<'static, str> {
        match self {
            S::Search => t!("Search"),
            S::AddContact => t!("Add contact"),
            S::NewGroup => t!("New group"),
            S::Info => t!("Details of the conversation, members of the group"),
            S::Previous => t!("Previous conversation"),
            S::Next => t!("Next conversation"),
            S::Settings => t!("Settings"),
            S::Shortcuts => t!("Keyboard shortcuts"),
            S::Lock => t!("Lock Clos, if it has a passphrase"),
            S::Quit => t!("Quit Clos"),
            S::Mute => t!("Mute or unmute your microphone"),
            S::Deafen => t!("Stop hearing the call, or hear it again"),
            S::Camera => t!("Turn your camera on or off"),
        }
    }

    fn in_calls(self) -> bool {
        matches!(self, S::Mute | S::Deafen | S::Camera)
    }

    /// Whether it may have no keys. Nothing else quits where the desktop shows
    /// no icon near the clock.
    fn may_have_none(self) -> bool {
        self != S::Quit
    }

    fn action(self) -> Box<dyn Action> {
        match self {
            S::Search => Box::new(Search),
            S::AddContact => Box::new(AddContact),
            S::NewGroup => Box::new(NewGroup),
            S::Info => Box::new(ConversationInfo),
            S::Previous => Box::new(PreviousConversation),
            S::Next => Box::new(NextConversation),
            S::Settings => Box::new(OpenSettings),
            S::Shortcuts => Box::new(OpenShortcuts),
            S::Lock => Box::new(LockNow),
            S::Quit => Box::new(Quit),
            S::Mute => Box::new(ToggleMute),
            S::Deafen => Box::new(ToggleDeafen),
            S::Camera => Box::new(ToggleCamera),
        }
    }

    /// These keys as the profile keeps them, if they are not the usual ones.
    fn saves(self, keys: Option<&Keystroke>) -> Option<String> {
        match keys {
            Some(k) if *k == self.usual() => None,
            Some(k) => Some(k.unparse(HERE)),
            None => Some(String::new()),
        }
    }
}

/// The keys of each shortcut, in the order of [`Shortcut::ALL`]: the same in
/// every window.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Keys([Option<Keystroke>; Shortcut::ALL.len()]);

impl Global for Keys {}

impl Keys {
    /// Those that a profile has. What it cannot have is as usual: keys that
    /// mean nothing or that write text, or none where some are needed. Of two
    /// shortcuts with the same keys, the second has none.
    pub(crate) fn of(saved: &BTreeMap<String, String>) -> Self {
        let mut keys = Shortcut::ALL.map(|s| match saved.get(s.name()) {
            Some(none) if none.is_empty() && s.may_have_none() => None,
            Some(keys) => Some(parse_key(keys).filter(holds).unwrap_or(s.usual())),
            None => Some(s.usual()),
        });
        // quitting keeps keys, its usual ones rather than those of another
        let quit = S::Quit as usize;
        let mut others = keys.iter().enumerate().filter(|(i, _)| *i != quit);
        if others.any(|(_, k)| *k == keys[quit]) {
            keys[quit] = Some(S::Quit.usual());
        }
        for i in (0..keys.len()).filter(|i| *i != quit) {
            if keys[i].is_some() && (keys[i] == keys[quit] || keys[..i].contains(&keys[i])) {
                keys[i] = None;
            }
        }
        Self(keys)
    }

    pub(crate) fn get(&self, s: Shortcut) -> Option<&Keystroke> {
        self.0[s as usize].as_ref()
    }

    /// What has these keys.
    fn user(&self, keys: &Keystroke) -> Option<Shortcut> {
        let at = self.0.iter().position(|k| k.as_ref() == Some(keys))?;
        Some(Shortcut::ALL[at])
    }

    /// Have the app follow them.
    pub(crate) fn bind(self, cx: &mut App) {
        if cx.try_global::<Self>() == Some(&self) {
            return;
        }
        let ours = Shortcut::ALL.map(|s| s.action().as_any().type_id());
        let keymap = cx.key_bindings();
        let others = keymap.borrow().bindings().cloned().collect::<Vec<_>>();
        let others = others
            .into_iter()
            .filter(|b| !ours.contains(&b.action().as_any().type_id()));
        let window = KeyBindingContextPredicate::parse("ClosApp").ok();
        let window = window.map(std::rc::Rc::new);
        let bound = Shortcut::ALL.into_iter().filter_map(|s| {
            // the window may be locked, or hidden
            let within = window.clone().filter(|_| s != S::Quit);
            let keys = self.get(s)?.unparse(HERE);
            gpui::KeyBinding::load(&keys, s.action(), within, false, None, cx).ok()
        });
        let all = others.chain(bound).collect::<Vec<_>>();
        cx.clear_key_bindings();
        cx.bind_keys(all);
        cx.set_global(self);
    }
}

/// The keys of a shortcut, as a keyboard shows them.
pub(crate) fn keys(s: Shortcut, cx: &App) -> Option<String> {
    cx.try_global::<Keys>()?.get(s).map(shown)
}

/// Why keys cannot be those of a shortcut.
#[derive(Clone, PartialEq, Debug)]
enum Refused {
    /// They would write text, or close what is open.
    Types,
    /// They do this already.
    Does(Cow<'static, str>),
    /// They do something that has no other keys.
    Taken,
}

/// A shortcut whose keys are being chosen.
pub(super) struct Choosing {
    which: Shortcut,
    /// What was pressed last, and why not.
    refused: Option<(String, Refused)>,
    /// Takes the keys meanwhile.
    _keys: Subscription,
}

/// Whether other keys than those of the shortcuts do something in the app:
/// writing, copying, going to a relay.
fn is_taken(keys: &Keystroke, cx: &App) -> bool {
    let mut fixed = ["secondary-v", "secondary-enter"].into_iter();
    if fixed.any(|k| parse_key(k).as_ref() == Some(keys)) {
        return true;
    }
    let ours = Shortcut::ALL.map(|s| s.action().as_any().type_id());
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    keymap.bindings().any(|b| {
        let [only] = b.keystrokes() else { return false };
        only.inner() == keys && !ours.contains(&b.action().as_any().type_id())
    })
}

impl ClosApp {
    /// Why `keys` cannot be those of `which`, if they cannot.
    fn refuses(&self, which: Shortcut, keys: &Keystroke, cx: &App) -> Option<Refused> {
        let now = Keys::of(&self.preferences.shortcuts);
        let talk = self.push_to_talk.on && parse_key(&self.push_to_talk.key).as_ref() == Some(keys);
        if !holds(keys) {
            Some(Refused::Types)
        } else if let Some(other) = now.user(keys).filter(|s| *s != which) {
            Some(Refused::Does(other.what()))
        } else if talk {
            Some(Refused::Does(t!("Hold to talk")))
        } else if Shortcut::ALL.iter().all(|s| s.usual() != *keys) && is_taken(keys, cx) {
            Some(Refused::Taken)
        } else {
            None
        }
    }

    /// Give `which` these keys, or none. Whether it has them.
    fn set_shortcut(
        &mut self,
        which: Shortcut,
        keys: Option<Keystroke>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), Refused> {
        if let Some(refused) = keys.as_ref().and_then(|k| self.refuses(which, k, cx)) {
            return Err(refused);
        }
        let saved = which.saves(keys.as_ref());
        self.prefer(
            |p| match saved {
                Some(keys) => drop(p.shortcuts.insert(which.name().into(), keys)),
                None => drop(p.shortcuts.remove(which.name())),
            },
            window,
            cx,
        );
        Ok(())
    }

    /// Take the next keys pressed for those of `which`, or leave it as it is
    /// if its keys were already being chosen.
    fn choose_shortcut(&mut self, which: Shortcut, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.choosing_shortcut.take();
        cx.notify();
        if was.is_some_and(|c| c.which == which) {
            return;
        }
        let view = cx.entity().downgrade();
        let here = window.window_handle();
        let keys = cx.intercept_keystrokes(move |e, window, cx| {
            if window.window_handle() != here {
                return;
            }
            let k = Keystroke {
                key_char: None,
                ..e.keystroke.clone()
            };
            // a modifier alone comes before the key that it goes with
            if matches!(
                &k.key[..],
                "" | "control" | "ctrl" | "shift" | "alt" | "platform" | "function"
            ) {
                return;
            }
            cx.stop_propagation();
            let _ = view.update(cx, |this, cx| {
                if k.key == "escape" && !k.modifiers.modified() {
                    this.choosing_shortcut = None;
                } else if let Err(why) = this.set_shortcut(which, Some(k.clone()), window, cx) {
                    if let Some(c) = &mut this.choosing_shortcut {
                        c.refused = Some((shown(&k), why));
                    }
                } else {
                    this.choosing_shortcut = None;
                }
                cx.notify();
            });
        });
        self.choosing_shortcut = Some(Choosing {
            which,
            refused: None,
            _keys: keys,
        });
    }

    /// Every shortcut has its usual keys again.
    fn reset_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choosing_shortcut = None;
        self.prefer(|p| p.shortcuts.clear(), window, cx);
    }

    pub(super) fn shortcuts_part(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let (send, line) = match self.preferences.enter_sends {
            true => ("Enter".to_string(), "Shift+Enter".to_string()),
            false => (with_command("Enter"), "Enter".to_string()),
        };
        let c = with_command;
        let now = Keys::of(&self.preferences.shortcuts);
        // a page does not close its own window
        let web = cfg!(target_arch = "wasm32");
        let chosen = |in_calls: bool, cx: &mut Context<Self>| {
            let all = Shortcut::ALL.into_iter();
            let all = all.filter(|s| s.in_calls() == in_calls && !(web && *s == S::Quit));
            all.map(|s| {
                self.chosen_shortcut(s, now.get(s), p, cx)
                    .into_any_element()
            })
            .collect::<Vec<_>>()
        };
        let mut anywhere = chosen(false, cx);
        let relays = shortcut(c("1–9"), t!("Go to another relay"), p);
        anywhere.insert(6.min(anywhere.len()), relays.into_any_element());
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
        let writing = writing.into_iter();
        let writing = writing.map(|(keys, what)| shortcut(keys, what, p).into_any_element());
        let mut calls = chosen(true, cx);
        if self.push_to_talk.on {
            let keys = key_name(&self.push_to_talk.key);
            calls.push(shortcut(keys, t!("Hold to talk"), p).into_any_element());
        }
        let usual = now == Keys::of(&BTreeMap::new());
        let reset = Button::new("reset-shortcuts")
            .label(t!("Reset all shortcuts"))
            .outline()
            .small()
            .disabled(usual)
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.reset_shortcuts(window, cx)),
            );
        let how = h_flex()
            .flex_wrap()
            .gap_x_4()
            .gap_y_2()
            .child(div().flex_1().min_w(px(180.)).child(small(
                t!("Click a shortcut to change it, then press its new keys. Esc cancels."),
                p,
            )))
            .child(reset);
        v_flex()
            .gap_4()
            .child(how)
            .child(card(anywhere, p))
            .child(section_title(t!("Messages"), p))
            .child(card(writing, p))
            .child(section_title(t!("In a call"), p))
            .child(card(calls, p))
    }

    /// A shortcut and its keys, which a click changes.
    fn chosen_shortcut(
        &self,
        which: Shortcut,
        keys: Option<&Keystroke>,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let choosing = self.choosing_shortcut.as_ref();
        let choosing = choosing.filter(|c| c.which == which);
        let name = which.name();
        let change = Button::new(SharedString::from(format!("shortcut-{name}")))
            .label(match (choosing.is_some(), keys) {
                (true, _) => t!("Press a key…").to_string(),
                (false, Some(keys)) => shown(keys),
                (false, None) => t!("No shortcut").to_string(),
            })
            .map(|b| match choosing.is_some() {
                true => b.primary(),
                false => b.outline(),
            })
            .small()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.choose_shortcut(which, window, cx)
            }));
        let remove = Button::new(SharedString::from(format!("no-shortcut-{name}")))
            .label(t!("Remove"))
            .ghost()
            .small()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.choosing_shortcut = None;
                let _ = this.set_shortcut(which, None, window, cx);
            }));
        let reset = Button::new(SharedString::from(format!("usual-shortcut-{name}")))
            .label(t!("Reset"))
            .ghost()
            .small()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                let usual = Some(which.usual());
                match this.set_shortcut(which, usual.clone(), window, cx) {
                    Ok(()) => this.choosing_shortcut = None,
                    Err(why) => {
                        if let Some(c) = &mut this.choosing_shortcut {
                            c.refused = usual.as_ref().map(|k| (shown(k), why));
                        }
                    }
                }
                cx.notify();
            }));
        let removes = choosing.is_some() && keys.is_some() && which.may_have_none();
        let resets = choosing.is_some() && keys != Some(&which.usual());
        let refused = choosing.and_then(|c| c.refused.clone());
        let refused = refused.map(|(keys, why)| match why {
            Refused::Types => t!("A function key, Insert or Pause, or any key with Ctrl or Alt."),
            Refused::Does(what) => {
                t!(
                    "%{keys} is already used: %{what}.",
                    keys = keys,
                    what = what
                )
            }
            Refused::Taken => t!("%{keys} is already used elsewhere in Clos.", keys = keys),
        });
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_4()
                    .gap_y_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.))
                            .text_sm()
                            .text_color(p.fg)
                            .child(said(which.what())),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .when(removes, |d| d.child(remove))
                            .when(resets, |d| d.child(reset))
                            .child(change),
                    ),
            )
            .children(refused.map(|why| div().text_xs().text_color(p.danger).child(said(why))))
    }
}

/// A combination with the key of the shortcuts, as the system writes it.
fn with_command(key: &str) -> String {
    match cfg!(target_os = "macos") {
        true => format!("{COMMAND_KEY}{}", key.replace("Shift+", "⇧")),
        false => format!("{COMMAND_KEY}+{key}"),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(of: &[(&str, &str)]) -> BTreeMap<String, String> {
        let of = of.iter().map(|(s, k)| (s.to_string(), k.to_string()));
        of.collect()
    }

    #[test]
    fn a_profile_without_shortcuts_has_the_usual_ones() {
        let keys = Keys::of(&BTreeMap::new());
        for s in Shortcut::ALL {
            assert_eq!(keys.get(s), Some(&s.usual()), "{s:?}");
            assert!(holds(&s.usual()), "{s:?}");
            assert_eq!(keys.user(&s.usual()), Some(s), "{s:?}");
            assert_eq!(s.saves(Some(&s.usual())), None);
            assert_eq!(Shortcut::ALL[s as usize], s);
        }
        let names = Shortcut::ALL.map(Shortcut::name);
        let apart = names.iter().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(apart.len(), names.len());
    }

    #[test]
    fn a_profile_keeps_the_keys_chosen_and_the_shortcuts_without_any() {
        let f9 = parse_key("f9").unwrap();
        let keys = Keys::of(&saved(&[("search", "f9"), ("lock", "")]));
        assert_eq!(keys.get(S::Search), Some(&f9));
        assert_eq!(keys.get(S::Lock), None);
        assert_eq!(keys.get(S::Quit), Some(&S::Quit.usual()));
        assert_eq!(keys.user(&S::Search.usual()), None);
        assert_eq!(S::Search.saves(Some(&f9)).as_deref(), Some("f9"));
        assert_eq!(S::Lock.saves(None).as_deref(), Some(""));
    }

    #[test]
    fn what_a_profile_cannot_have_is_as_usual() {
        let odd = [
            ("search", "a-b-c"),
            ("lock", "x"),
            ("quit", ""),
            ("no", "f2"),
        ];
        let keys = Keys::of(&saved(&odd));
        assert_eq!(keys, Keys::of(&BTreeMap::new()));
    }

    #[test]
    fn two_shortcuts_never_have_the_same_keys() {
        let keys = Keys::of(&saved(&[("lock", "f9"), ("search", "f9")]));
        assert_eq!(keys.get(S::Search), Some(&parse_key("f9").unwrap()));
        assert_eq!(keys.get(S::Lock), None);
        // that of another, which still has them
        let keys = Keys::of(&saved(&[("settings", "alt-up")]));
        assert_eq!(keys.get(S::Previous), Some(&S::Previous.usual()));
        assert_eq!(keys.get(S::Settings), None);
        // quitting needs keys
        let keys = Keys::of(&saved(&[("search", "f9"), ("quit", "f9")]));
        assert_eq!(keys.get(S::Quit), Some(&S::Quit.usual()));
    }
}
