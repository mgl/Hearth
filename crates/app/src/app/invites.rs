//! Links that bring someone to us, and the page shown to who knows nobody
//! yet.

use super::*;

impl ClosApp {
    /// The link a friend pastes to add us and, if they have no relay yet, to
    /// join ours.
    pub(super) fn invite_link(&self) -> String {
        Invite {
            id: self.me,
            name: self.display_name.clone(),
            relay: self.relay.clone().map(Relay::portable),
        }
        .link()
    }

    /// The link to a group of ours, if it has one.
    pub(super) fn group_link(&self, group: &GroupView) -> Option<String> {
        let invite = GroupInvite {
            group: group.id,
            link: group.link?,
            name: group.name.clone(),
            admins: group.admins.clone(),
            relay: self.relay.clone().map(Relay::portable),
        };
        Some(invite.link())
    }

    pub(super) fn copy_invite(&self, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.invite_link()));
        window.push_notification(
            match self.privacy.requests {
                true => Notification::success(t!("Invite link copied: send it to a friend.")),
                false => Notification::warning(t!(
                    "Invite link copied. You take no requests: add your friend too, or what they \
                     write does not reach you."
                )),
            },
            cx,
        );
    }

    pub(super) fn render_welcome(&self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("welcome")
            .size_full()
            .bg(p.bg)
            .items_center()
            .overflow_y_scrollbar()
            .p(px(if self.narrow { 16. } else { 32. }))
            .when(self.narrow, |d| {
                d.child(h_flex().flex_none().w_full().child(self.list_button(p, cx)))
            })
            .child(
                v_flex()
                    .flex_none()
                    .my_auto()
                    .w_full()
                    .max_w(px(480.))
                    .gap_5()
                    .child(
                        div()
                            .size(px(44.))
                            .rounded(px(12.))
                            .bg(p.muted)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(I::ShieldCheck, 22., p.fg)),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(p.fg).child(t!("Welcome to Clos")))
                            .child(div().text_sm().text_color(p.muted_fg).child(
                                t!("No account, no email: your identity is a key generated on this device. \
                                 Messages, channels and calls are end-to-end encrypted."),
                            )),
                    )
                    .when(!self.is_set_up(), |d| {
                        d.child(
                            h_flex().child(
                                Button::new("setup")
                                    .label(t!("Choose your name and relay"))
                                    .primary()
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.open_setup(None, window, cx)
                                    })),
                            ),
                        )
                    })
                    .when(self.is_set_up(), |d| d.child(self.first_steps(cx)))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .when(self.is_new(), |d| {
                                d.child(Button::new("restore-first").icon(I::ArchiveRestore).label(t!("Restore a backup")).outline().on_click(
                                    cx.listener(|this, _: &ClickEvent, window, cx| this.pick_backup(window, cx)),
                                ))
                                .map(|d| {
                                    #[cfg(not(target_arch = "wasm32"))]
                                    let d = d.child(Self::restore_online("restore-online-first", cx).icon(I::ArchiveRestore));
                                    d
                                })
                                .child(Button::new("join-first").icon(I::KeyRound).label(t!("Link to my other device")).outline().on_click(
                                    cx.listener(|this, _: &ClickEvent, window, cx| this.open_join(window, cx)),
                                ))
                            }),
                    )
                    .when(self.is_set_up(), |d| d.child(Self::tips(p, cx))),
            )
    }

    /// How to find people.
    fn first_steps(&self, cx: &mut Context<Self>) -> Div {
        let step = |id, what, label: Cow<'static, str>| Button::new(id).icon(what).label(label);
        let invite = step("invite-first", I::UserPlus, t!("Invite a friend")).primary();
        let invite = invite
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_invite(window, cx)));
        let add = step("add-first", I::Link, t!("I have an invite link")).outline();
        let add =
            add.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_add_contact(None, window, cx)
            }));
        let group = step("group-first", I::Users, t!("Create group")).outline();
        let group = group.on_click(
            cx.listener(|this, _: &ClickEvent, window, cx| this.open_new_group(window, cx)),
        );
        let steps = h_flex().gap_2().flex_wrap();
        steps.children([invite, add, group])
    }

    /// What no button shows.
    fn tips(p: Pal, cx: &App) -> Div {
        let search = shortcuts::keys(Shortcut::Search, cx);
        let search = search.map(|keys| {
            t!(
                "%{keys} finds a person, a channel or a message.",
                keys = keys
            )
        });
        let tips = [
            t!("A right click on a message, a person or a group shows what you can do with it."),
            t!("A click on a face or a name shows who it is, to write to them or call them."),
        ];
        let tips = tips.into_iter().chain(search).map(|tip| {
            h_flex()
                .gap_2()
                .items_start()
                .child(icon(I::Lightbulb, 14., p.muted_fg).flex_none().mt(px(2.)))
                .child(small(tip, p).flex_1().min_w_0())
        });
        field(t!("Good to know"), v_flex().gap_2().children(tips), p)
    }
}
