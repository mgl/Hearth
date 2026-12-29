//! Dialogs about people: add one, who a contact is.

use super::*;

/// The link or the ID of someone, or the link of a group.
pub(in crate::app) struct AddContactDialog {
    pub(super) id: Entity<InputState>,
    name: Entity<InputState>,
    error: Option<SharedString>,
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
            id: Self::text_input(t!("hearth://add/… or 7Hq3…"), link, window, cx),
            name: Self::text_input(t!("Display name"), name, window, cx),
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
                d.error = Some(t!("That is your own ID.").into());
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
                d.error = Some(t!("This is neither an invite link nor an ID.").into());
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
        let help = t!(
            "Paste the link or the ID your contact sent you. A link to a group asks its \
                    administrators to let you in."
        );
        dialog
            .title(t!("Add a contact or join a group"))
            .body(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(field(t!("Invite link or ID"), Input::new(&d.id), p))
                    .child(field(t!("Name (only you see it)"), Input::new(&d.name), p))
                    .children(refusal(d.error.clone(), p)),
            )
            .footer(self.footer(Some(t!("Add")), cx))
    }

    pub(super) fn contact_dialog(
        &self,
        dialog: Dialog,
        id: IdentityKey,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let conv = ConvId::Direct(id);
        let status = self.status_of(&id).map(str::to_string);
        let status = status
            .map(|s| messages::with_emojis(small(s, p).font_weight(FontWeight::NORMAL).truncate()));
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
        let block = Button::new("block-contact").label(t!("Block")).icon(I::Ban);
        let block = part(block.outline(), Command::Block(id));
        let remove = Button::new("remove-contact")
            .label(t!("Remove contact"))
            .icon(I::Trash);
        let remove = part(remove.danger(), Command::RemoveContact(id));
        dialog
            .title(
                h_flex()
                    .gap_3()
                    .child(self.present_face(&id, 32., p.popover, p))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.name_of(&id)),
                            )
                            .children(status),
                    ),
            )
            .body(
                v_flex()
                    .gap_4()
                    .children(
                        announced
                            .map(|n| note(t!("Introduces themselves as “%{name}”", name = n), p)),
                    )
                    .child(field(t!("ID"), mono_box(identity_to_string(&id), p), p))
                    .when(!self.is_request(conv), |d| {
                        d.child(self.lifetime_field(conv, true, p))
                    })
                    .child(field(
                        t!("Safety number"),
                        div()
                            .p_3()
                            .rounded(p.radius)
                            .border_1()
                            .border_color(p.border)
                            .bg(p.muted.opacity(0.5))
                            .font_family(crate::theme::MONO)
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
                            .child(div().flex_1().min_w_0().child(t!(
                                "Compare this number with your contact, out loud or in person. If \
                                 it matches on both sides, nobody is in the middle."
                            ))),
                    )
                    .child(div().h_px().bg(p.border))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(self.clear_button(conv, cx))
                            .child(block)
                            .child(remove),
                    ),
            )
            .footer(self.footer(None, cx))
    }
}
