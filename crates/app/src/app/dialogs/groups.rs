//! Dialogs about groups: make one, choose its members, its channels, who
//! administers it and its link. And what is chosen for any conversation.

use super::*;
use crate::app::status::two_lines;
use gpui_component::checkbox::Checkbox;

/// How long messages may be asked to live.
const LIFETIMES: [Option<u32>; 5] = [None, Some(3600), Some(DAY), Some(7 * DAY), Some(30 * DAY)];
const DAY: u32 = 24 * 3600;

/// Another version of Hearth may offer others.
pub(in crate::app) fn fmt_lifetime(secs: u32) -> SharedString {
    match secs % DAY {
        0 => counted("1 day", "%{count} days", (secs / DAY).into()),
        _ => counted("1 hour", "%{count} hours", (secs / 3600).into()),
    }
}

pub(in crate::app) struct NewGroupDialog {
    pub(super) name: Entity<InputState>,
    pub(super) selected: BTreeSet<IdentityKey>,
}

/// Whether `me` may change what `id` is in a group with these
/// administrators: not themselves, nor those named before them.
fn overrules(admins: &[IdentityKey], me: &IdentityKey, id: &IdentityKey) -> bool {
    let rank = |id| admins.iter().position(|a| a == id);
    me != id && rank(me).is_some_and(|mine| rank(id).is_none_or(|r| r > mine))
}

impl HearthApp {
    pub(in crate::app) fn open_new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = NewGroupDialog {
            name: Self::text_input(t!("Group name"), None, window, cx),
            selected: BTreeSet::new(),
        };
        self.open_modal(Modal::CreateGroup(dialog), window, cx);
    }

    fn open_new_channel(&mut self, group: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        let name = Self::text_input(t!("new-channel"), None, window, cx);
        self.open_modal(Modal::AddChannel { group, name }, window, cx);
    }

    fn open_rename_group(&mut self, group: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.groups.get(&group).map(|g| g.name.clone());
        let name = Self::text_input(t!("Group name"), name, window, cx);
        self.open_modal(Modal::RenameGroup { group, name }, window, cx);
    }

    pub(super) fn new_group_dialog(
        &self,
        dialog: Dialog,
        d: &NewGroupDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let picker = self.contact_picker(&d.selected, &[], p, cx);
        dialog
            .title(t!("New group"))
            .body(
                v_flex()
                    .gap_4()
                    .child(field(t!("Name"), Input::new(&d.name), p))
                    .child(field(t!("Members"), picker, p)),
            )
            .footer(self.footer(Some(t!("Create")), cx))
    }

    pub(super) fn add_members_dialog(
        &self,
        dialog: Dialog,
        group: &GroupId,
        selected: &BTreeSet<IdentityKey>,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let members = self.groups.get(group).map_or(&[][..], |g| &g.members);
        dialog
            .title(t!("Add members"))
            .body(self.contact_picker(selected, members, p, cx))
            .footer(self.footer(Some(t!("Add")), cx))
    }

    /// Our contacts to choose from, but `exclude`.
    fn contact_picker(
        &self,
        selected: &BTreeSet<IdentityKey>,
        exclude: &[IdentityKey],
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let contacts = self.contacts.values();
        let mut contacts = contacts
            .filter(|c| c.accepted && !exclude.contains(&c.id))
            .peekable();
        v_flex()
            .id("picker")
            .max_h(px(260.))
            .overflow_y_scroll()
            .gap_1()
            .when(contacts.peek().is_none(), |d| {
                d.child(note(t!("No contacts available."), p))
            })
            .children(contacts.map(|c| {
                let id = c.id;
                h_flex()
                    .gap_3()
                    .py_1()
                    .child(
                        Checkbox::new(format!("pick-{}", hex(&id)))
                            .checked(selected.contains(&id))
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(selected) =
                                    this.modal.as_mut().and_then(Modal::selected)
                                {
                                    if *checked {
                                        selected.insert(id);
                                    } else {
                                        selected.remove(&id);
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(self.face(&id, 24.))
                    .child(div().text_sm().child(c.name.clone()))
            }))
    }

    pub(super) fn group_dialog(
        &self,
        dialog: Dialog,
        g: GroupId,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let Some(group) = self.groups.get(&g) else {
            return dialog.title(t!("Group"));
        };
        let conv = ConvId::Group(g);
        let admin = group.admins.contains(&self.me);
        let link = self.group_link(group);
        // a title, and what can be added under it
        let titled = |title: SharedString, add: Option<Button>| {
            h_flex()
                .min_h(px(32.))
                .gap_2()
                .child(section_title(&title, p).flex_1().min_w_0())
                .children(add)
        };
        let new_channel = admin.then(|| {
            Button::new("add-channel")
                .label(t!("New channel"))
                .icon(I::Plus)
                .ghost()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_new_channel(g, window, cx)
                }))
        });
        let add_members = admin.then(|| {
            Button::new("add-members")
                .label(t!("Add"))
                .icon(I::UserPlus)
                .ghost()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let selected = BTreeSet::new();
                    let modal = Modal::AddMembers { group: g, selected };
                    this.open_modal(modal, window, cx)
                }))
        });
        let rename = admin.then(|| {
            Button::new("rename-group")
                .label(t!("Rename"))
                .icon(I::Pencil)
                .outline()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_rename_group(g, window, cx)
                }))
        });
        let leave = Button::new("leave-group")
            .label(t!("Leave the group"))
            .icon(I::LogOut)
            .danger()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.client.send(Command::LeaveGroup(g));
                this.close_modal(window, cx);
            }));
        let members = counted("1 member", "%{count} members", group.members.len() as u64);
        // we are in the list too
        let there = |m: &&IdentityKey| self.presence_of(m) != Presence::Offline;
        let members = match group.members.iter().filter(there).count() {
            0 => members,
            count => format!("{members} · {}", crate::app::status::count_online(count)).into(),
        };
        dialog
            .title(
                h_flex()
                    .pb_2()
                    .gap_3()
                    .child(self.group_face(&g, 40., p))
                    .child(div().min_w_0().truncate().child(group.name.clone())),
            )
            .body(
                v_flex()
                    .gap_4()
                    .when(admin, |d| {
                        d.child(
                            h_flex()
                                .flex_wrap()
                                .gap_2()
                                .child(self.picture_buttons(Some(g), cx))
                                .children(rename),
                        )
                    })
                    .when(admin || link.is_some(), |d| {
                        d.child(self.link_field(g, link, admin, p, cx))
                    })
                    .child(
                        v_flex()
                            .child(titled(members, add_members))
                            .child(self.member_list(group, p, cx)),
                    )
                    .child(
                        v_flex()
                            .child(titled(t!("Channels").into(), new_channel))
                            .child(self.channel_list(group, admin, p, cx)),
                    )
                    .child(self.lifetime_field(conv, admin, p))
                    .child(div().h_px().bg(p.border))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(self.clear_button(conv, cx))
                            .child(leave),
                    ),
            )
            .footer(self.footer(None, cx))
    }

    fn channel_list(
        &self,
        group: &GroupView,
        admin: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let g = group.id;
        // a group keeps one
        let removable = admin && group.channels.len() > 1;
        v_flex()
            .id("channels")
            .children(group.channels.iter().enumerate().map(|(i, c)| {
                let name = c.clone();
                h_flex()
                    .gap_2()
                    .h(px(34.))
                    .text_sm()
                    .child(icon(I::Hash, 14., p.muted_fg))
                    .child(div().flex_1().min_w_0().truncate().child(c.clone()))
                    .when(removable, |d| {
                        d.child(
                            Button::new(("remove-channel", i))
                                .icon(I::Trash)
                                .quiet(p)
                                .tooltip(t!("Remove this channel"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    let modal = Modal::RemoveChannel(g, name.clone());
                                    this.open_modal(modal, window, cx)
                                })),
                        )
                    })
            }))
    }

    /// The members, and what we may do with each.
    fn member_list(&self, group: &GroupView, p: Pal, cx: &mut Context<Self>) -> Stateful<Div> {
        // those online first
        let mut members = group.members.clone();
        members.sort_by_key(|m| std::cmp::Reverse(self.presence_of(m)));
        v_flex()
            .id("members")
            .gap_0p5()
            .children(members.into_iter().enumerate().map(|(i, m)| {
                let status = self.status_of(&m).map(str::to_string);
                let name = div().child(self.name_of(&m));
                let who = h_flex()
                    .gap_3()
                    .child(self.present_face(&m, 32., p.popover, p))
                    .child(messages::with_emojis(two_lines(name, status, p)));
                let admin = group.admins.contains(&m);
                h_flex()
                    .gap_3()
                    .h(px(44.))
                    .child(self.person(("member", i), m, who, cx).flex_1().min_w_0())
                    .when(admin, |d| d.child(small(t!("Admin"), p).pr_2()))
                    .when(m != self.me, |d| d.child(self.block_button(i, m, p)))
                    .when(overrules(&group.admins, &self.me, &m), |d| {
                        let promote = Button::new(("promote", i)).icon(I::Crown);
                        let promote = match admin {
                            true => promote.primary().tooltip(t!("No longer admin")),
                            false => promote.quiet(p).tooltip(t!("Make admin")),
                        };
                        d.child(promote.on_click(self.sends(Command::SetGroupAdmin {
                            group: group.id,
                            member: m,
                            admin: !admin,
                        })))
                        .child(
                            Button::new(("kick", i))
                                .icon(I::UserMinus)
                                .quiet(p)
                                .tooltip(t!("Remove from group"))
                                .on_click(self.sends(Command::RemoveGroupMember {
                                    group: group.id,
                                    member: m,
                                })),
                        )
                    })
            }))
    }

    fn block_button(&self, i: usize, id: IdentityKey, p: Pal) -> Button {
        let b = Button::new(("block", i)).icon(I::Ban);
        if self.blocked.contains_key(&id) {
            let unblock = self.sends(Command::Unblock(id));
            b.danger().tooltip(t!("Unblock")).on_click(unblock)
        } else {
            let block = self.sends(Command::Block(id));
            b.quiet(p).tooltip(t!("Block")).on_click(block)
        }
    }

    /// The invite link of a group: anyone in it may pass it on, its
    /// administrators make it, change it or take it back.
    fn link_field(
        &self,
        g: GroupId,
        link: Option<String>,
        is_admin: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let set = |b: Button, on: bool| {
            b.outline()
                .on_click(self.sends(Command::SetGroupLink { group: g, on }))
        };
        let Some(link) = link else {
            let make = Button::new("link-make")
                .label(t!("Create a link"))
                .icon(I::Link);
            return field(t!("Invite link"), h_flex().child(set(make, true)), p);
        };
        let copied = link.clone();
        let row = h_flex()
            .gap_2()
            .child(mono_box(link, p).flex_1().min_w_0().truncate())
            .child(
                Button::new("link-copy")
                    .icon(I::Copy)
                    .outline()
                    .tooltip(t!("Copy the link"))
                    .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        window.push_notification(Notification::success(t!("Link copied.")), cx);
                    })),
            )
            .when(is_admin, |d| {
                let new = Button::new("link-new").icon(I::RefreshCw);
                let off = Button::new("link-off").icon(I::Trash);
                d.child(set(
                    new.tooltip(t!("New link: this one stops working")),
                    true,
                ))
                .child(set(off.tooltip(t!("Remove the link")), false))
            });
        let help = t!(
            "Whoever has this link can join, once an admin is online. Removing someone \
                    from the group changes it."
        );
        field(
            t!("Invite link"),
            v_flex().gap_1().child(row).child(small(help, p)),
            p,
        )
    }

    /// How long the messages of a conversation live, to choose if we may.
    pub(super) fn lifetime_field(&self, conv: ConvId, ours: bool, p: Pal) -> Div {
        let now = self.lifetime_of(&conv);
        let choices = LIFETIMES.map(|secs| {
            let label = secs.map_or_else(|| t!("Never").into(), fmt_lifetime);
            let b = Button::new(("lifetime", secs.unwrap_or(0) as usize)).label(label);
            let b = if secs == now {
                b.primary()
            } else {
                b.outline()
            };
            b.disabled(!ours && secs != now)
                .on_click(self.sends(Command::SetLifetime { conv, secs }))
        });
        let choices = h_flex().flex_wrap().gap_1().children(choices);
        field(t!("New messages disappear after"), choices, p)
    }

    pub(super) fn clear_button(&self, conv: ConvId, cx: &mut Context<Self>) -> Button {
        Button::new("clear-history")
            .icon(I::Eraser)
            .label(t!("Clear the conversation"))
            .outline()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_modal(Modal::ClearHistory(conv), window, cx)
            }))
    }
}
