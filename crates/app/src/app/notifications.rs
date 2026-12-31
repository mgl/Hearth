//! What the user chooses to be notified of: in the settings, and for one
//! conversation in its menu.

use super::settings::{card, wide};
use super::*;
use gpui_component::menu::PopupMenu;
use hearth_client::{ConvAlerts, Tell};

const LEVELS: [Tell; 3] = [Tell::All, Tell::Mentions, Tell::Nothing];

fn label(tell: Tell) -> Cow<'static, str> {
    match tell {
        Tell::All => t!("All messages"),
        Tell::Mentions => t!("Mentions only"),
        Tell::Nothing => t!("Nothing"),
    }
}

/// What can be chosen for `conv`: nobody has to be named in a conversation
/// with one person.
fn levels(conv: &ConvId) -> impl Iterator<Item = Tell> + use<> {
    let group = matches!(conv, ConvId::Group(_));
    LEVELS
        .into_iter()
        .filter(move |t| group || *t != Tell::Mentions)
}

/// `own`, once `@everyone` is turned over: as in the general settings again
/// when that is the same.
fn everyone_turned(own: ConvAlerts, general: bool) -> ConvAlerts {
    let on = !own.everyone.unwrap_or(general);
    ConvAlerts {
        everyone: (on != general).then_some(on),
        ..own
    }
}

impl HearthApp {
    fn own_alerts(&self, conv: &ConvId) -> ConvAlerts {
        let own = match conv {
            ConvId::Direct(p) => self.contacts.get(p).map(|c| c.alerts),
            ConvId::Group(g) => self.groups.get(g).map(|g| g.alerts),
        };
        own.unwrap_or_default()
    }

    /// What tells a conversation apart from the general settings.
    pub(super) fn alerts_mark(&self, conv: &ConvId, p: Pal) -> Option<impl IntoElement + use<>> {
        let tells = self.alerts.tells(conv, &self.own_alerts(conv));
        let general = self.alerts.tells(conv, &ConvAlerts::default());
        let mark = match tells {
            Tell::All => I::Bell,
            Tell::Mentions => I::AtSign,
            Tell::Nothing => I::BellOff,
        };
        (tells != general).then(|| icon(mark, 14., p.muted_fg))
    }

    /// The menu of what notifies of a conversation.
    pub(super) fn alerts_menu(
        &self,
        conv: ConvId,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + use<> {
        let (client, general) = (self.client.clone(), self.alerts);
        let own = self.own_alerts(&conv);
        move |menu, _, _| {
            let item = |label: Cow<'static, str>, checked, alerts: ConvAlerts| {
                let client = client.clone();
                menus::entry(label)
                    .checked(checked)
                    .on_click(move |_, _, _| client.send(Command::SetConvAlerts { conv, alerts }))
            };
            let with = |messages| ConvAlerts { messages, ..own };
            let default = label(general.tells(&conv, &ConvAlerts::default()));
            let default = t!("By default (%{choice})", choice = default);
            let menu = menu
                .item(item(default, own.messages.is_none(), with(None)))
                .separator();
            let menu = levels(&conv).fold(menu, |menu, tell| {
                let chosen = Some(tell);
                menu.item(item(label(tell), own.messages == chosen, with(chosen)))
            });
            if matches!(conv, ConvId::Direct(_)) {
                return menu;
            }
            // of use only where not all messages, nor none, notify
            let matters = general.tells(&conv, &own) == Tell::Mentions;
            let everyone = item(
                t!("@everyone notifies me"),
                own.everyone.unwrap_or(general.everyone),
                everyone_turned(own, general.everyone),
            );
            menu.separator().item(everyone.disabled(!matters))
        }
    }

    fn set_alerts(&mut self, set: impl FnOnce(&mut AlertSettings), cx: &mut Context<Self>) {
        set(&mut self.alerts);
        self.client.send(Command::SetAlerts(self.alerts));
        cx.notify();
    }

    pub(super) fn notifications_part(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        type Set = fn(&mut AlertSettings, bool);
        let mut switch = |id, text, on, set: Set| {
            let send = move |this: &mut Self, on: bool, _: &mut Window, cx: &mut Context<Self>| {
                this.set_alerts(|a| set(a, on), cx)
            };
            self.option_in(id, text, on, send, p, cx)
        };
        let a = self.alerts;
        let enabled = switch(
            "alert-enabled",
            (
                t!("Notifications"),
                match cfg!(target_arch = "wasm32") {
                    true => t!(
                        "Only while Hearth is open in a tab: once it is closed, neither messages nor \
                         calls reach you here. The app for computers goes on without its window."
                    ),
                    false => t!("Off, nothing shows outside the window. Calls still ring."),
                },
            ),
            a.enabled,
            |a, on| a.enabled = on,
        );
        let quiet = switch(
            "alert-quiet",
            (
                t!("Do not disturb"),
                t!("No notifications, and calls do not ring."),
            ),
            a.do_not_disturb,
            |a, on| a.do_not_disturb = on,
        );
        let preview = switch(
            "alert-preview",
            (
                t!("Show messages"),
                t!("Off, notifications only say who wrote."),
            ),
            a.preview,
            |a, on| a.preview = on,
        );
        let everyone = switch(
            "alert-everyone",
            (
                t!("@everyone notifies me"),
                t!("As a mention of you, where only mentions notify you."),
            ),
            a.everyone,
            |a, on| a.everyone = on,
        );
        let sounds = [
            switch(
                "alert-ring",
                (
                    t!("Ring when someone calls"),
                    t!("Off, a call shows without a sound."),
                ),
                a.ring,
                |a, on| a.ring = on,
            ),
            switch(
                "alert-sound",
                (
                    t!("Sound of messages"),
                    t!("Heard when someone writes and you are not reading them."),
                ),
                a.message_sound,
                |a, on| a.message_sound = on,
            ),
            switch(
                "call-sounds",
                (
                    t!("Sounds of calls"),
                    t!("Heard when you call or hang up, and when someone joins or leaves."),
                ),
                a.call_sounds,
                |a, on| a.call_sounds = on,
            ),
            self.sound_volume(p, cx),
        ];
        let contacts = self.choices(
            "alert-contacts",
            [Tell::All, Tell::Nothing].map(|t| (t, label(t).into())),
            a.contacts,
            |this, tell, _, cx| this.set_alerts(|a| a.contacts = tell, cx),
            cx,
        );
        let groups = self.choices(
            "alert-groups",
            LEVELS.map(|t| (t, label(t).into())),
            a.groups,
            |this, tell, _, cx| this.set_alerts(|a| a.groups = tell, cx),
            cx,
        );
        let own_choice = t!("To choose for one conversation, open the menu at its top right.");
        let which = [
            wide(t!("From contacts"), own_choice, contacts, p),
            wide(t!("In groups"), "", groups, p),
            everyone,
        ];
        let exceptions = self.alerts_exceptions(p);
        let part = v_flex().gap_4().child(card([enabled, quiet, preview], p));
        #[cfg(not(target_arch = "wasm32"))]
        let part = part.child(card(
            [self.background_option(p, cx), self.login_option(p, cx)],
            p,
        ));
        #[cfg(target_arch = "wasm32")]
        let part = part.children(self.wake_option(p, cx).map(|o| card([o], p)));
        part.child(section_title(t!("Messages that notify you"), p))
            .child(card(which, p))
            .when(!exceptions.is_empty(), |d| {
                d.child(section_title(t!("Conversations with their own choice"), p))
                    .child(card(exceptions, p))
            })
            .child(section_title(t!("Sounds"), p))
            .child(card(sounds, p))
    }

    /// The conversations that do not follow the general settings.
    fn alerts_exceptions(&self, p: Pal) -> Vec<Div> {
        let contacts = self.contacts.values();
        let contacts = contacts.map(|c| (ConvId::Direct(c.id), &c.name, c.alerts));
        let groups = self.groups.values();
        let groups = groups.map(|g| (ConvId::Group(g.id), &g.name, g.alerts));
        let mut own: Vec<_> = contacts
            .chain(groups)
            .filter(|(.., own)| *own != ConvAlerts::default())
            .collect();
        own.sort_by_key(|(conv, name, _)| (name.to_lowercase(), format!("{conv:?}")));
        let rows = own.into_iter().enumerate().map(|(i, (conv, name, own))| {
            let face = match &conv {
                ConvId::Direct(id) => self.face(id, 28.).into_any_element(),
                ConvId::Group(g) => self.group_face(g, 28., p),
            };
            let everyone = own.everyone.map(|on| match on {
                true => t!("with @everyone"),
                false => t!("without @everyone"),
            });
            let says: Vec<_> = own
                .messages
                .map(label)
                .into_iter()
                .chain(everyone)
                .collect();
            let alerts = ConvAlerts::default();
            h_flex()
                .gap_3()
                .child(face)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .child(div().truncate().child(name.clone()))
                        .child(small(says.join(" · "), p)),
                )
                .child(
                    Button::new(("alerts-default", i))
                        .label(t!("Reset"))
                        .outline()
                        .small()
                        .tooltip(t!("Follow the general choice again"))
                        .on_click(self.sends(Command::SetConvAlerts { conv, alerts })),
                )
        });
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_follows_the_general_settings_until_it_differs() {
        let follows = ConvAlerts::default();
        for general in [true, false] {
            let turned = everyone_turned(follows, general);
            assert_eq!(turned.everyone, Some(!general));
            assert_eq!(everyone_turned(turned, general), follows);
        }
        // chosen here, then the general settings became the same
        let own = ConvAlerts {
            everyone: Some(true),
            messages: Some(Tell::Mentions),
        };
        let turned = everyone_turned(own, true);
        assert_eq!(
            (turned.everyone, turned.messages),
            (Some(false), own.messages)
        );
    }

    #[test]
    fn only_a_group_offers_mentions() {
        assert_eq!(levels(&ConvId::Group([0; 16])).count(), 3);
        assert!(levels(&ConvId::Direct([0; 32])).all(|t| t != Tell::Mentions));
    }
}
