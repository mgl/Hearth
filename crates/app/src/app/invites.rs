//! Links that bring someone to us, and the page shown to who knows nobody
//! yet.

use super::*;

impl HearthApp {
    /// Our relay, for a link. The browser leaves its pins out: they are the
    /// short-lived certificate hashes of the page, not the relay's own.
    fn shared_relay(&self) -> Option<Relay> {
        let mut relay = self.relay.clone()?;
        if cfg!(target_arch = "wasm32") {
            relay.pins.clear();
        }
        Some(relay)
    }

    /// The link a friend pastes to add us and, if they have no relay yet, to
    /// join ours.
    fn invite_link(&self) -> String {
        Invite {
            id: self.me,
            name: self.display_name.clone(),
            relay: self.shared_relay(),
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
            relay: self.shared_relay(),
        };
        Some(invite.link())
    }

    pub(super) fn copy_invite(&self, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.invite_link()));
        window.push_notification(
            Notification::success(t!("Invite link copied: send it to a friend.")),
            cx,
        );
    }

    pub(super) fn render_welcome(&self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("welcome")
            .size_full()
            .bg(p.bg)
            .items_center()
            .overflow_y_scroll()
            .p(px(if self.narrow { 16. } else { 32. }))
            .when(self.narrow, |d| {
                d.child(h_flex().flex_none().w_full().child(self.list_button(cx)))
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
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(p.fg).child(t!("Welcome to Hearth")))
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
                                        this.open_setup(window, cx)
                                    })),
                            ),
                        )
                    })
                    .child(field(
                        t!("Invite a friend"),
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(mono_box(self.invite_link(), p).flex_1().min_w_0().truncate())
                                    .child(
                                        Button::new("copy-me")
                                            .icon(I::Copy)
                                            .outline()
                                            .tooltip(t!("Copy my invite link"))
                                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.copy_invite(window, cx))),
                                    ),
                            )
                            .child(div().text_xs().text_color(p.muted_fg).child(
                                t!("Send this link to a friend. Pasted in Hearth, it adds you as a contact and, \
                                 on their first launch, joins your relay."),
                            )),
                        p,
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(Button::new("add-first").icon(I::UserPlus).label(t!("Add contact")).primary().on_click(
                                cx.listener(|this, _: &ClickEvent, window, cx| this.open_add_contact(None, window, cx)),
                            ))
                            .child(Button::new("group-first").icon(I::Users).label(t!("Create group")).outline().on_click(
                                cx.listener(|this, _: &ClickEvent, window, cx| this.open_new_group(window, cx)),
                            ))
                            .when(self.is_new(), |d| {
                                d.child(Button::new("restore-first").icon(I::ArchiveRestore).label(t!("Restore a backup")).outline().on_click(
                                    cx.listener(|this, _: &ClickEvent, window, cx| this.pick_backup(window, cx)),
                                ))
                                .child(Button::new("join-first").icon(I::KeyRound).label(t!("Link to my other device")).outline().on_click(
                                    cx.listener(|this, _: &ClickEvent, window, cx| this.open_join(window, cx)),
                                ))
                            }),
                    ),
            )
    }
}
