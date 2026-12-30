//! The part of the settings about privacy: who may reach us, who sees when we
//! are online, the passphrase and the lock.

use super::settings::{card, row, wide};
use super::*;
use gpui_component::switch::Switch;

/// Minutes without the user before the app locks, to choose from.
const LOCK_AFTER: [Option<u16>; 5] = [None, Some(1), Some(5), Some(15), Some(60)];

impl HearthApp {
    pub(super) fn privacy_part(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let button = |id, label| Button::new(id).label(label).outline();
        let passphrase = match self.passphrase {
            true => button("passphrase-open", t!("Change…")),
            false => button("passphrase-open", t!("Set…")),
        }
        .on_click(
            cx.listener(|this, _: &ClickEvent, window, cx| this.open_passphrase(false, window, cx)),
        );
        let backup = button("backup-open", t!("Back up…")).on_click(
            cx.listener(|this, _: &ClickEvent, window, cx| this.open_passphrase(true, window, cx)),
        );
        let restore = self.is_new().then(|| {
            let restore = button("restore-open", t!("Restore…")).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.pick_backup(window, cx)),
            );
            row(
                t!("Restore a backup"),
                t!("Its profile takes the place of this new one."),
                restore,
                p,
            )
            .into_any_element()
        });
        let mut rows = vec![
            row(
                t!("Passphrase"),
                match self.passphrase {
                    true => t!("Hearth asks for it at each start."),
                    false => t!(
                        "Without one, anyone who can read this device's files can open your \
                              profile."
                    ),
                },
                passphrase,
                p,
            )
            .into_any_element(),
            row(
                t!("Backup"),
                match self.client.together().several() {
                    true => t!(
                        "A file with your identities, contacts and messages on all your relays, \
                         in case you lose this device."
                    ),
                    false => t!(
                        "A file with your identity, contacts and messages, in case you lose this \
                         device."
                    ),
                },
                backup,
                p,
            )
            .into_any_element(),
        ];
        rows.extend(restore);
        // the rest is not the same on each relay
        let here = |title: Cow<'static, str>| match self.client.together().several() {
            true => section_title(format!("{title} · {}", self.relay_title()), p),
            false => section_title(title, p),
        };
        v_flex()
            .gap_4()
            .child(card(rows, p))
            .child(self.lock_card(p, cx))
            .child(here(t!("Who can reach me")))
            .child(self.reach_card(p, cx))
            .child(here(t!("Status")))
            .child(self.sharing_card(p, cx))
            .child(here(t!("Blocked people")))
            .child(self.blocked_people(p))
    }

    /// Who sees when we are online.
    fn sharing_card(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let choices = [
            (Audience::Nobody, t!("Nobody")),
            (Audience::Contacts, t!("Contacts")),
            (Audience::Groups, t!("Contacts and groups")),
        ];
        let who = wide(
            t!("Who sees when I am online"),
            t!(
                "It works both ways: with nobody, you do not see who is online either. The relay \
             cannot read it, but it sees a connection write to the same people every few minutes."
            ),
            self.choices(
                "sharing",
                choices.map(|(with, label)| (with, label.into())),
                self.sharing.with,
                |this, with, _, _| {
                    let sharing = Sharing {
                        with,
                        ..this.sharing
                    };
                    this.client.send(Command::SetSharing(sharing));
                },
                cx,
            ),
            p,
        );
        let invisible = self.shares().then(|| {
            let text = (
                t!("Invisible"),
                t!("Appear offline, and still see who is online."),
            );
            let set = |this: &mut Self, invisible| {
                this.sharing.invisible = invisible;
                this.client.send(Command::SetSharing(this.sharing));
            };
            self.option("invisible", text, self.sharing.invisible, set, p, cx)
                .into_any_element()
        });
        let text = (
            t!("Read receipts"),
            t!(
                "People see that you read their messages, and you see when they read yours. It \
                 works both ways. Not in groups of more than %{max} people.",
                max = RECEIPTS_MEMBERS
            ),
        );
        let set = |this: &mut Self, on| {
            this.receipts = on;
            this.client.send(Command::SetReceipts(on));
        };
        let receipts = self.option("receipts", text, self.receipts, set, p, cx);
        let rows = [who.into_any_element()].into_iter().chain(invisible);
        card(rows.chain([receipts.into_any_element()]), p)
    }

    /// Everyone blocked, to unblock.
    fn blocked_people(&self, p: Pal) -> Div {
        let help = t!("You receive nothing from them, in your groups either. They are not told.");
        let none = self.blocked.is_empty();
        let help = small(if none { t!("Nobody is blocked.") } else { help }, p);
        let people = self.blocked.iter().enumerate().map(|(i, (id, name))| {
            h_flex()
                .gap_3()
                .child(avatar(name, 28.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .child(div().truncate().child(name.clone()))
                        .child(small(identity_to_string(id), p).truncate()),
                )
                .child(
                    Button::new(("unblock", i))
                        .label(t!("Unblock"))
                        .outline()
                        .small()
                        .on_click(self.sends(Command::Unblock(*id))),
                )
                .into_any_element()
        });
        card([help.into_any_element()].into_iter().chain(people), p)
    }

    /// Who may write to us, add us to groups and call us.
    fn reach_card(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let now = self.privacy;
        let requests = [(true, t!("Everyone")), (false, t!("Nobody"))];
        let requests = wide(
            t!("Who can send me a request"),
            match now.requests {
                true => t!(
                    "What people you have not added write waits under Requests until you accept."
                ),
                false => t!(
                    "Only people you add can write to you. Your invite link is not enough: add \
                     your friend too. Nobody is told that you refuse."
                ),
            },
            self.choices(
                "requests",
                requests.map(|(value, label)| (value, label.into())),
                now.requests,
                |this, requests, _, _| {
                    let privacy = Privacy {
                        requests,
                        ..this.privacy
                    };
                    this.client.send(Command::SetPrivacy(privacy));
                },
                cx,
            ),
            p,
        );
        let groups = [
            (Inviters::Contacts, t!("My contacts")),
            (Inviters::Ask, t!("Ask me each time")),
            (Inviters::Nobody, t!("Nobody")),
        ];
        let groups = wide(
            t!("Who can add me to a group"),
            match now.groups {
                Inviters::Contacts => {
                    t!("You join at once when a contact adds you. Others wait under Requests.")
                }
                Inviters::Ask => t!("Every invitation waits under Requests, from contacts too."),
                Inviters::Nobody => {
                    t!("You only join with a link. A contact who tries to add you is told so.")
                }
            },
            self.choices(
                "inviters",
                groups.map(|(value, label)| (value, label.into())),
                now.groups,
                |this, groups, _, _| {
                    let privacy = Privacy {
                        groups,
                        ..this.privacy
                    };
                    this.client.send(Command::SetPrivacy(privacy));
                },
                cx,
            ),
            p,
        );
        let calls = [
            (Callers::Contacts, t!("My contacts")),
            (Callers::Chosen, t!("Only those I choose")),
        ];
        let calls = wide(
            t!("Who can call me"),
            match now.calls {
                Callers::Contacts => t!("Only your contacts can make Hearth ring."),
                Callers::Chosen => t!(
                    "The calls of others do not ring, and show as missed. They are not told why \
                     you do not answer."
                ),
            },
            self.choices(
                "callers",
                calls.map(|(value, label)| (value, label.into())),
                now.calls,
                |this, calls, _, _| {
                    let privacy = Privacy {
                        calls,
                        ..this.privacy
                    };
                    this.client.send(Command::SetPrivacy(privacy));
                },
                cx,
            ),
            p,
        );
        let away = (self.turned_away > 0).then(|| {
            small(
                counted(
                    "1 person was turned away since you chose this.",
                    "%{count} people were turned away since you chose this.",
                    self.turned_away.into(),
                ),
                p,
            )
            .into_any_element()
        });
        let callers = (now.calls == Callers::Chosen).then(|| self.callers(p, cx));
        let rows = [
            Some(requests.into_any_element()),
            Some(groups.into_any_element()),
            away,
            Some(calls.into_any_element()),
            callers.map(|c| c.into_any_element()),
        ];
        card(rows.into_iter().flatten(), p)
    }

    /// Our contacts, and whether each may call us.
    fn callers(&self, p: Pal, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut contacts: Vec<_> = self.contacts.values().filter(|c| c.accepted).collect();
        contacts.sort_by_key(|c| c.name.to_lowercase());
        v_flex()
            .id("callers-list")
            .max_h(px(260.))
            .overflow_y_scroll()
            .gap_2()
            .when(contacts.is_empty(), |d| {
                d.child(small(t!("No contacts available."), p))
            })
            .children(contacts.into_iter().enumerate().map(|(i, c)| {
                h_flex()
                    .flex_none()
                    .gap_3()
                    .child(self.face(&c.id, 28.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(c.name.clone()),
                    )
                    .child(self.call_switch(("caller", i), c, cx))
            }))
    }

    fn call_switch(
        &self,
        id: impl Into<ElementId>,
        c: &ContactView,
        cx: &mut Context<Self>,
    ) -> Switch {
        let who = c.id;
        Switch::new(id)
            .checked(c.calls)
            .accessibility_label(t!("%{name} can call me", name = c.name))
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                if let Some(c) = this.contacts.get_mut(&who) {
                    c.calls = *on;
                }
                this.client.send(Command::LetCall { id: who, on: *on });
                cx.notify();
            }))
    }

    /// In the details of a contact, whether they may call us, when only some
    /// do.
    pub(super) fn may_call(&self, id: IdentityKey, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let c = self.contacts.get(&id)?;
        (self.privacy.calls == Callers::Chosen).then(|| {
            h_flex()
                .gap_4()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(p.fg)
                        .child(t!("%{name} can call me", name = c.name)),
                )
                .child(self.call_switch("may-call", c, cx))
        })
    }

    /// When the app asks for the passphrase again.
    fn lock_card(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let title = t!("Lock when I am away");
        if !self.passphrase {
            let help = t!("Set a passphrase first: it is what opens Hearth again.");
            return card([row(title, help, div(), p).into_any_element()], p);
        }
        let choices = LOCK_AFTER.map(|after| {
            let label = match after {
                None => t!("Never").into(),
                Some(60) => counted("1 hour", "%{count} hours", 1),
                Some(n) => counted("1 minute", "%{count} minutes", n.into()),
            };
            (after, label)
        });
        let after = wide(
            title,
            t!(
                "Hearth asks for the passphrase again once you have not used it for that long, \
                 except during a call. Messages still arrive; notifications no longer say from \
                 whom."
            ),
            self.choices(
                "lock-after",
                choices,
                self.lock.after,
                |this, after, _, cx| {
                    this.lock.after = after;
                    this.client.send(Command::SetAutoLock(after));
                    cx.emit(Asked::LockChanged);
                    cx.notify();
                },
                cx,
            ),
            p,
        );
        let now = Button::new("lock-now")
            .icon(I::Lock)
            .label(t!("Lock"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.lock_now(window, cx)));
        let keys = match cfg!(target_os = "macos") {
            true => "⌘L",
            false => "Ctrl+L",
        };
        let now = row(t!("Lock now"), keys, now, p);
        card([after.into_any_element(), now.into_any_element()], p)
    }
}
