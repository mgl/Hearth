//! Dialogs about people: add one, who a contact is.

use super::*;
use crate::app::{menus, names, status};
use gpui_component::switch::Switch;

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
            id: Self::text_input(
                t!("%{link}, or an ID", link = hearth_client::page("invite/#…")),
                link,
                window,
                cx,
            ),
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
        let link = Link::parse(&d.id.read(cx).value());
        // nobody there is reached from here
        if let Some(mut link) = link.clone().filter(|l| self.is_elsewhere(l)) {
            let name = typed(&d.name, cx);
            if let (Link::Contact(i), false) = (&mut link, name.is_empty()) {
                i.name = name;
            }
            cx.emit(Asked::Follow(link));
            return true;
        }
        match link {
            Some(Link::Group(invite)) => {
                let conv = ConvId::Group(invite.group);
                let known = self.groups.get(&invite.group);
                let channel = known.and_then(|g| g.first_channel());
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
                if !fits(&name, MAX_PERSON_NAME, window, cx) {
                    return false;
                }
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
            .titled(t!("Add a contact or join a group"))
            .body(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(entry(t!("Invite link or ID"), Input::new(&d.id), p))
                    .child(entry(t!("Name (only you see it)"), Input::new(&d.name), p))
                    .children(refusal(d.error.clone(), p)),
            )
            .footer(self.footer(Some(t!("Add")), cx))
    }

    /// Who someone is: ourselves are in the settings.
    pub(in crate::app) fn open_profile(
        &mut self,
        who: IdentityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if who == self.me {
            self.close_modal(window, cx);
            self.open_settings(window, cx);
        } else {
            self.open_modal(Modal::ContactInfo(who), window, cx);
        }
    }

    pub(in crate::app) fn open_rename_contact(
        &mut self,
        id: IdentityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // without the doubt that comes with a name we did not give
        let announced = self.contacts.get(&id);
        let announced = announced.and_then(|c| c.announced_name.clone());
        let name = match (self.name_of(&id), announced) {
            (now, Some(own)) if now == names::doubted(&own) => own,
            (now, _) => now,
        };
        let name = Self::text_input(t!("Display name"), Some(name), window, cx);
        self.open_modal(Modal::RenameContact { id, name }, window, cx);
    }

    /// Go to the conversation with someone, who becomes a contact if they
    /// were none.
    pub(in crate::app) fn write_to(
        &mut self,
        id: IdentityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.contacts.contains_key(&id) {
            let name = self.own_name(&id).unwrap_or_else(|| short(&id));
            self.client.send(Command::AddContact { id, name });
        }
        self.close_modal(window, cx);
        self.select(Some(ConvId::Direct(id)), None, window, cx);
    }

    /// Whether we can call them now. A bot takes no calls.
    pub(in crate::app) fn can_call(&self, id: &IdentityKey) -> bool {
        let contact = self.contacts.get(id);
        let known = contact.is_some_and(|c| c.accepted && c.bot.is_none());
        known && self.call.is_none() && !self.blocked.contains_key(id)
    }

    /// Someone's face and name, and what one does most with them.
    fn profile_card(&self, id: IdentityKey, p: Pal, cx: &mut Context<Self>) -> Div {
        let status = self.status_of(&id).map(str::to_string);
        let there = status::presence_name(self.presence_of(&id));
        let blocked = self.blocked.contains_key(&id);
        let contact = self.contacts.get(&id);
        let about = match contact {
            _ if blocked => Some(t!("Blocked")),
            Some(c) if !c.accepted => Some(t!("Contact request")),
            None => Some(t!("Not one of your contacts")),
            Some(_) => there,
        };
        let write = Button::new("write").icon(I::MessageCircle).primary();
        let write = write.label(t!("Send a message")).on_click(
            cx.listener(move |this, _: &ClickEvent, window, cx| this.write_to(id, window, cx)),
        );
        let call = Button::new("call-contact").icon(I::Phone).outline();
        let call = call
            .label(t!("Voice call"))
            .disabled(!self.can_call(&id))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.client.send(Command::StartCall(id));
                this.close_modal(window, cx);
            }));
        let bot = contact.is_some_and(|c| c.bot.is_some())
            || self.groups.values().any(|g| g.bot(&id).is_some());
        let rename = Button::new("rename-contact").icon(I::Pencil).quiet(p);
        let rename = rename.small().tooltip(t!("Rename…")).on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| this.open_rename_contact(id, window, cx),
        ));
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_4()
                    .child(self.present_face(&id, 72., p.popover, p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_lg()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(self.name_of(&id)),
                                    )
                                    .children(self.is_verified(&id).then(|| verified_mark(18., p)))
                                    .when(bot, |d| d.child(bots::badge(p)))
                                    .children(contact.is_some().then_some(rename)),
                            )
                            .children(about.map(|a| small(a, p)))
                            .children(
                                status.map(|s| {
                                    messages::with_emojis(div().text_sm().pt_1().child(s))
                                }),
                            ),
                    ),
            )
            .when(!blocked, |d| {
                let known = contact.is_some();
                let buttons = h_flex().flex_wrap().gap_2().child(write);
                d.child(buttons.children(known.then_some(call)))
            })
    }

    pub(in crate::app) fn is_verified(&self, id: &IdentityKey) -> bool {
        self.contacts.get(id).is_some_and(|c| c.verified)
    }

    /// Whether the user compared their safety number with a contact.
    fn verified_field(&self, id: IdentityKey, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let c = self.contacts.get(&id).filter(|c| c.accepted)?;
        let label = t!("We compared it, and it matches");
        let switch = Switch::new("verified")
            .checked(c.verified)
            .accessibility_label(label.clone())
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                if let Some(c) = this.contacts.get_mut(&id) {
                    c.verified = *on;
                }
                this.client.send(Command::SetVerified { id, on: *on });
                cx.notify();
            }));
        let label = div()
            .flex_1()
            .min_w_0()
            .text_sm()
            .text_color(p.fg)
            .child(said(label));
        Some(h_flex().gap_4().child(label).child(switch))
    }

    /// The groups we share with someone; a click goes there.
    fn common_groups(&self, id: IdentityKey, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let groups = self.groups.values();
        let mut common = groups
            .filter(|g| g.accepted && g.members.contains(&id))
            .peekable();
        common.peek()?;
        let rows = common.map(|g| {
            let (conv, channel) = (ConvId::Group(g.id), g.first_channel());
            nav_row(format!("common-{}", hex(&g.id)), g.name.clone(), false, p)
                .role(Role::Button)
                .child(self.group_face(&g.id, 24., p))
                .child(div().flex_1().min_w_0().truncate().child(g.name.clone()))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.close_modal(window, cx);
                    this.select(Some(conv), channel.clone(), window, cx);
                }))
        });
        let rows = v_flex()
            .id("common-groups")
            .max_h(px(160.))
            .overflow_y_scrollbar()
            .mx(px(-8.))
            .children(rows);
        Some(field(t!("Groups in common"), rows, p))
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
        let announced = announced.and_then(|c| {
            let name = c.announced_name.as_ref()?;
            (*name != c.name && names::doubted(name) != c.name).then_some(name)
        });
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
        let block = Button::new("block-contact").icon(I::Ban).outline();
        let block = match self.blocked.contains_key(&id) {
            true => part(block.label(t!("Unblock")), Command::Unblock(id)),
            false => part(block.label(t!("Block")), Command::Block(id)),
        };
        let remove = Button::new("remove-contact")
            .label(t!("Remove contact"))
            .icon(I::Trash);
        let remove = part(remove.danger(), Command::RemoveContact(id));
        let known = self.contacts.contains_key(&id);
        let own_id = identity_to_string(&id);
        let copied = own_id.clone();
        let copy_id = Button::new("copy-their-id")
            .icon(I::Copy)
            .outline()
            .tooltip(t!("Copy the ID"))
            .on_click(move |_, window, cx| {
                menus::copy(copied.clone(), cx);
                window.push_notification(Notification::success(t!("ID copied.")), cx);
            });
        dialog
            .titled(t!("Profile"))
            .body(
                v_flex()
                    .gap_4()
                    .child(self.profile_card(id, p, cx))
                    .children(
                        announced
                            .map(|n| note(t!("Introduces themselves as “%{name}”", name = n), p)),
                    )
                    .children(self.common_groups(id, p, cx))
                    .child(field(
                        t!("ID"),
                        h_flex()
                            .gap_2()
                            .child(mono_box(own_id, p).flex_1().min_w_0())
                            .child(copy_id),
                        p,
                    ))
                    .when(known && !self.is_request(conv), |d| {
                        d.child(self.lifetime_field(conv, true, p))
                            .children(self.may_call(id, p, cx))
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
                    .children(self.verified_field(id, p, cx))
                    .child(div().h_px().bg(p.border))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .when(known, |d| d.child(self.clear_button(conv, cx)))
                            .child(block)
                            .when(known, |d| d.child(remove)),
                    ),
            )
            .footer(self.footer(None, cx))
    }
}

/// Beside the name of who the user verified.
pub(in crate::app) fn verified_mark(size: f32, p: Pal) -> impl IntoElement {
    div()
        .id("is-verified")
        .role(Role::Image)
        .aria_label(t!("Verified: you compared your safety numbers."))
        .flex_none()
        .child(icon(I::ShieldCheck, size, p.primary))
        .tooltip(|window, cx| {
            let text = t!("Verified: you compared your safety numbers.");
            Tooltip::new(SharedString::from(text)).build(window, cx)
        })
}
