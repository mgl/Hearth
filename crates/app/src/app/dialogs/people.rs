//! Dialogs about people: add one, who a contact is, everyone blocked.

use super::*;

/// The link or the ID of someone, or the link of a group.
pub(in crate::app) struct AddContactDialog {
    pub(super) id: Entity<InputState>,
    name: Entity<InputState>,
    error: Option<&'static str>,
}

impl HearthApp {
    /// Add a contact or join a group, perhaps from a link.
    pub(in crate::app) fn open_add_contact(
        &mut self,
        link: Option<Link>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (link, name) = match link {
            Some(Link::Contact(i)) => (Some(i.link()), Some(i.name)),
            Some(Link::Group(i)) => (Some(i.link()), None),
            None => (None, None),
        };
        let dialog = AddContactDialog {
            id: Self::text_input("hearth://add/… or 7Hq3…", link, window, cx),
            name: Self::text_input("Display name", name, window, cx),
            error: None,
        };
        self.open_modal(Modal::AddContact(dialog), window, cx);
    }

    pub(super) fn apply_add_contact(
        &mut self,
        d: &mut AddContactDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match Link::parse(&d.id.read(cx).value()) {
            Some(Link::Group(invite)) => {
                let conv = ConvId::Group(invite.group);
                let known = self.groups.get(&invite.group);
                let channel = known.and_then(|g| g.channels.first().cloned());
                self.client.send(Command::JoinGroup(invite));
                if channel.is_some() {
                    self.select(Some(conv), channel, window, cx);
                }
            }
            Some(Link::Contact(invite)) if invite.id == self.me => {
                d.error = Some("That is your own ID.");
                return false;
            }
            Some(Link::Contact(mut invite)) => {
                let name = typed(&d.name, cx);
                if !name.is_empty() {
                    invite.name = name;
                }
                let conv = ConvId::Direct(invite.id);
                self.client.send(Command::AcceptInvite(invite));
                self.select(Some(conv), None, window, cx);
            }
            None => {
                d.error = Some("This is neither an invite link nor an ID.");
                return false;
            }
        }
        true
    }

    pub(super) fn add_contact_dialog(
        &self,
        dialog: Dialog,
        d: &AddContactDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let help = "Paste the link or the ID your contact sent you. A link to a group asks its \
                    administrators to let you in.";
        dialog
            .title("Add a contact or join a group")
            .child(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(field("Invite link or ID", Input::new(&d.id), p))
                    .child(field("Name (only you see it)", Input::new(&d.name), p))
                    .children(refusal(d.error, p)),
            )
            .footer(self.footer(Some("Add"), cx))
    }

    pub(super) fn contact_dialog(
        &self,
        dialog: Dialog,
        id: IdentityKey,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let conv = ConvId::Direct(id);
        let announced = self.contacts.get(&id);
        let announced = announced.and_then(|c| c.announced_name.as_ref());
        let safety = safety_number(&self.me, &id);
        let blocks = safety.split_whitespace().map(str::to_string);
        let blocks = blocks.map(|b| div().text_center().child(b));
        // leaves the conversation, and so the dialog
        let part = |b: Button, command: Command| {
            b.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.client.send(command.clone());
                this.close_modal(window, cx);
            }))
        };
        let block = Button::new("block-contact").label("Block").icon(I::Ban);
        let block = part(block.outline(), Command::Block(id));
        let remove = Button::new("remove-contact")
            .label("Remove contact")
            .icon(I::Trash);
        let remove = part(remove.danger(), Command::RemoveContact(id));
        dialog
            .title(
                h_flex().gap_3().child(self.face(&id, 32.)).child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.name_of(&id)),
                ),
            )
            .child(
                v_flex()
                    .gap_4()
                    .children(announced.map(|n| note(format!("Introduces themselves as “{n}”"), p)))
                    .child(field("ID", mono_box(identity_to_string(&id), p), p))
                    .when(!self.is_request(conv), |d| {
                        d.child(self.lifetime_field(conv, true, p))
                    })
                    .child(field(
                        "Safety number",
                        div()
                            .p_3()
                            .rounded(p.radius)
                            .border_1()
                            .border_color(p.border)
                            .bg(p.muted.opacity(0.5))
                            .font_family("monospace")
                            .text_color(p.fg)
                            .grid()
                            .grid_cols(4)
                            .gap_x_4()
                            .gap_y_1()
                            .children(blocks),
                        p,
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .text_xs()
                            .text_color(p.muted_fg)
                            .child(icon(I::ShieldCheck, 14., p.muted_fg))
                            .child(div().flex_1().min_w_0().child(
                                "Compare this number with your contact, out loud or in person. If \
                                 it matches on both sides, nobody is in the middle.",
                            )),
                    ),
            )
            .footer(
                self.footer(None, cx)
                    .child(self.clear_button(conv, cx))
                    .child(block)
                    .child(remove),
            )
    }

    pub(super) fn blocked_dialog(&self, dialog: Dialog, p: Pal, cx: &mut Context<Self>) -> Dialog {
        let help = "You receive nothing from them, in your groups either. They are not told.";
        let row = |(i, (id, name)): (usize, (&IdentityKey, &String))| {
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
                        .label("Unblock")
                        .outline()
                        .small()
                        .on_click(self.sends(Command::Unblock(*id))),
                )
        };
        dialog
            .title("Blocked")
            .child(
                v_flex()
                    .gap_2()
                    .child(note(help, p))
                    .when(self.blocked.is_empty(), |d| {
                        d.child(div().text_sm().text_color(p.fg).child("Nobody."))
                    })
                    .child(
                        v_flex()
                            .id("blocked")
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .gap_1()
                            .children(self.blocked.iter().enumerate().map(row)),
                    ),
            )
            .footer(self.footer(None, cx))
    }
}
