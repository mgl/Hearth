//! Dialogs about groups: make one, choose its members, its channels, who
//! administers it and its link. And what is chosen for any conversation.

use super::rights::{access_line, role_chip, room_line};
use super::*;
use crate::app::status::two_lines;
use gpui_component::checkbox::Checkbox;
use gpui_component::menu::PopupMenuItem;
use gpui_component::switch::Switch;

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
    among: Picker,
}

/// The title of a list to choose from.
fn members_title(selected: &BTreeSet<IdentityKey>) -> SharedString {
    match selected.len() {
        0 => t!("Members").into(),
        n => t!("Members · %{n} chosen", n = n).into(),
    }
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
            among: Picker::new(window, cx),
        };
        self.open_modal(Modal::CreateGroup(dialog), window, cx);
    }

    fn open_new_channel(&mut self, group: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        let name = Self::text_input(t!("new-channel"), None, window, cx);
        let voice = false;
        self.open_modal(Modal::AddChannel { group, name, voice }, window, cx);
    }

    pub(super) fn new_channel_dialog(
        &self,
        dialog: Dialog,
        name: &Entity<InputState>,
        voice: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let kinds = [
            ("text", I::Hash, t!("Text"), false),
            ("voice", I::AudioLines, t!("Voice"), true),
        ];
        let kinds = kinds.map(|(id, icon, label, kind)| {
            let b = Button::new(id).icon(icon).label(label);
            let b = if kind == voice {
                b.primary()
            } else {
                b.outline()
            };
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(Modal::AddChannel { voice, .. }) = &mut this.modal {
                    *voice = kind;
                }
                cx.notify();
            }))
        });
        dialog
            .titled(t!("New channel"))
            .body(
                v_flex()
                    .gap_4()
                    .child(h_flex().gap_2().children(kinds))
                    .child(entry(t!("Channel name"), Input::new(name), p)),
            )
            .footer(self.footer(Some(t!("Create")), cx))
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
        let picker = self.contact_picker(&d.selected, &d.among, &[], p, cx);
        dialog
            .titled(t!("New group"))
            .body(
                v_flex()
                    .gap_4()
                    .child(entry(t!("Name"), Input::new(&d.name), p))
                    .child(field(members_title(&d.selected), picker, p)),
            )
            .footer(self.footer(Some(t!("Create")), cx))
    }

    pub(super) fn add_members_dialog(
        &self,
        dialog: Dialog,
        group: &GroupId,
        selected: &BTreeSet<IdentityKey>,
        among: &Picker,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let members = self.groups.get(group).map_or(&[][..], |g| &g.members);
        dialog
            .titled(t!("Add members"))
            .body(field(
                members_title(selected),
                self.contact_picker(selected, among, members, p, cx),
                p,
            ))
            .footer(self.footer(Some(t!("Add")), cx))
    }

    /// Our contacts to choose from, but `exclude`.
    fn contact_picker(
        &self,
        selected: &BTreeSet<IdentityKey>,
        among: &Picker,
        exclude: &[IdentityKey],
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let contacts = self.contacts.values().filter(|c| c.accepted);
        let contacts = contacts.filter(|c| !exclude.contains(&c.id));
        let contacts: Vec<_> = contacts.map(|c| (c.id, c.name.clone())).collect();
        if contacts.is_empty() {
            return note(t!("No contacts available."), p);
        }
        let total = contacts.len();
        let shown = among.among(contacts, cx);
        let selected = selected.clone();
        among.list(shown, total, 36., p, cx, move |this, id, cx| {
            let choose = cx.listener(move |this, checked: &bool, _, cx| {
                if let Some(selected) = this.modal.as_mut().and_then(Modal::selected) {
                    if *checked {
                        selected.insert(id);
                    } else {
                        selected.remove(&id);
                    }
                }
                cx.notify();
            });
            h_flex()
                .h_full()
                .gap_3()
                .child(
                    Checkbox::new(format!("pick-{}", hex(&id)))
                        .checked(selected.contains(&id))
                        .on_click(choose),
                )
                .child(this.face(&id, 24.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(this.name_of(&id)),
                )
        })
    }

    pub(super) fn group_dialog(
        &self,
        dialog: Dialog,
        g: GroupId,
        among: &Picker,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let Some(group) = self.groups.get(&g) else {
            return dialog.titled(t!("Group"));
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
                    let modal = Modal::AddMembers {
                        group: g,
                        selected,
                        among: Picker::new(window, cx),
                    };
                    this.open_modal(modal, window, cx)
                }))
        });
        let new_role = admin.then(|| {
            Button::new("add-role")
                .label(t!("New role"))
                .icon(I::Plus)
                .ghost()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_role(g, None, window, cx)
                }))
        });
        let past = Switch::new("past")
            .label(SharedString::from(t!(
                "Give the last messages to new members"
            )))
            .checked(group.past)
            .disabled(!admin)
            .on_click({
                let client = self.client.clone();
                move |on: &bool, _, _| client.send(Command::GivePast { group: g, on: *on })
            });
        let past_help = t!(
            "Who joins gets the last %{n} messages of the channels they read, and the pinned \
             ones, from whoever lets them in.",
            n = PAST_MESSAGES
        );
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
                    .child(div().min_w_0().truncate().child(said(group.name.clone()))),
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
                            .child(self.member_list(group, among, p, cx)),
                    )
                    .child(
                        v_flex()
                            .child(titled(t!("Channels").into(), new_channel))
                            .child(self.channel_list(group, admin, p, cx)),
                    )
                    .when(admin || !group.roles.is_empty(), |d| {
                        d.child(
                            v_flex()
                                .child(titled(t!("Roles").into(), new_role))
                                .when(group.roles.is_empty(), |d| {
                                    d.child(small(
                                        t!("A role gives its members a color, a place in \
                                             channels that not everyone reads, or the right to \
                                             moderate."),
                                        p,
                                    ))
                                })
                                .child(self.role_list(group, admin, p, cx)),
                        )
                    })
                    .when(admin && !group.banned.is_empty(), |d| {
                        d.child(
                            v_flex()
                                .child(titled(t!("Banned").into(), None))
                                .child(self.banned_list(group)),
                        )
                    })
                    .child(v_flex().gap_1().child(past).child(small(past_help, p)))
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
        // a group keeps one of each kind
        let (channel_goes, room_goes) = (group.channels.len() > 1, group.rooms.len() > 1);
        let line = |what: I, name: &str, about: Option<String>| {
            let name = div().truncate().child(name.to_string());
            h_flex()
                .gap_2()
                .min_h(scaled(34.))
                .text_sm()
                .child(icon(what, 14., p.muted_fg).flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(name)
                        .children(about.map(|a| small(a, p).truncate())),
                )
        };
        let settings = |id: (&'static str, usize)| {
            let b = Button::new(id).icon(I::Settings).quiet(p);
            b.tooltip(t!("Who it is for"))
        };
        let remove = |id: (&'static str, usize)| {
            let b = Button::new(id).icon(I::Trash).quiet(p);
            b.tooltip(t!("Remove this channel"))
        };
        let channels = group.channels.iter().enumerate().map(|(i, c)| {
            let (name, channel) = (c.name.clone(), c.clone());
            line(I::Hash, &c.name, access_line(c, &group.roles))
                .when(admin, |d| {
                    d.child(settings(("channel-access", i)).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.open_channel_access(g, &channel, window, cx)
                        },
                    )))
                })
                .when(admin && channel_goes, |d| {
                    d.child(remove(("remove-channel", i)).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            let modal = Modal::RemoveChannel(g, name.clone());
                            this.open_modal(modal, window, cx)
                        },
                    )))
                })
        });
        let channels: Vec<_> = channels.collect();
        let rooms = group.rooms.iter().enumerate().map(|(i, r)| {
            let (name, room) = (r.name.clone(), r.clone());
            line(I::AudioLines, &r.name, room_line(r, &group.roles))
                .when(admin, |d| {
                    d.child(settings(("room-access", i)).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.open_room_access(g, &room, window, cx)
                        },
                    )))
                })
                .when(admin && room_goes, |d| {
                    d.child(remove(("remove-room", i)).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            let modal = Modal::RemoveRoom(g, name.clone());
                            this.open_modal(modal, window, cx)
                        },
                    )))
                })
        });
        v_flex().id("channels").children(channels).children(rooms)
    }

    /// The members, those online first, and what we may do with each.
    fn member_list(
        &self,
        group: &GroupView,
        among: &Picker,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut shown = among.among(self.members_by_name(group), cx);
        shown.sort_by_key(|m| std::cmp::Reverse(self.presence_of(m)));
        let g = group.id;
        among.list(
            shown,
            group.members.len(),
            46.,
            p,
            cx,
            move |this, m, cx| {
                let group = this.groups.get(&g);
                div().children(group.map(|g| this.render_member(g, m, p, cx)))
            },
        )
    }

    /// The members, as [`Self::name_of`] calls them, which looks for each in
    /// all the groups.
    fn members_by_name(&self, group: &GroupView) -> Vec<(IdentityKey, String)> {
        let say: HashMap<_, _> = group.people.iter().map(|(id, who)| (id, who)).collect();
        let name = |m: &IdentityKey| match say.get(m) {
            Some(who) if !self.knows(m) && !who.name.is_empty() => who.name.clone(),
            _ => self.name_of(m),
        };
        group.members.iter().map(|m| (*m, name(m))).collect()
    }

    fn render_member(
        &self,
        group: &GroupView,
        m: IdentityKey,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let bot = group.bot(&m);
        // what a bot reads matters more than what it says of itself
        let status = match bot {
            Some(bot) => Some(bots::access(bot).into_owned()),
            None => self.status_of(&m).map(str::to_string),
        };
        let name = div().child(self.name_of(&m));
        let who = h_flex()
            .gap_3()
            .child(self.present_face(&m, 32., p.popover, p))
            .child(messages::with_emojis(two_lines(name, status, p)));
        let id = format!("member-{}", hex(&m));
        let g = group.id;
        h_flex()
            .gap_3()
            .h(scaled(44.))
            .child(self.person(id, m, who, cx).flex_1().min_w_0())
            .when(self.blocked.contains_key(&m), |d| {
                d.child(small(t!("Blocked"), p).text_color(p.danger))
            })
            .when(group.admins.contains(&m), |d| {
                d.child(small(t!("Admin"), p))
            })
            .when(bot.is_some(), |d| d.child(bots::badge(p)))
            // the first says enough: the menu shows them all
            .children(group.roles_of(&m).next().map(|r| role_chip(r, p)))
            .when(m != self.me || self.gives_roles(group), |d| {
                let name = self.name_of(&m);
                d.child(
                    Button::new(format!("member-menu-{}", hex(&m)))
                        .icon(I::EllipsisVertical)
                        .quiet(p)
                        .tooltip(t!("More"))
                        .accessibility_label(t!("Manage “%{name}”", name = name))
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            this.open_member_menu(g, m, e.position(), window, cx)
                        })),
                )
            })
    }

    fn gives_roles(&self, group: &GroupView) -> bool {
        group.admins.contains(&self.me) && !group.roles.is_empty()
    }

    /// What we may do of someone's place in a group: name them administrator,
    /// or not any more, give them roles, choose what a bot reads, and remove them.
    pub(in crate::app) fn about_member(
        &self,
        g: GroupId,
        m: IdentityKey,
        cx: &mut Context<Self>,
    ) -> Vec<PopupMenuItem> {
        let group = self.groups.get(&g);
        let Some(group) = group.filter(|g| g.members.contains(&m)) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if self.gives_roles(group) {
            items.push(Self::acts(
                menus::item(I::Tag, t!("Roles…")),
                move |this, window, cx| this.open_modal(Modal::MemberRoles(g, m), window, cx),
                cx,
            ));
        }
        let admin = !group.admins.contains(&m);
        let label = match admin {
            true => t!("Make admin"),
            false => t!("No longer admin"),
        };
        let command = Command::SetGroupAdmin {
            group: g,
            member: m,
            admin,
        };
        let bot = group.bot(&m);
        if let Some(bot) = bot.filter(|_| group.admins.contains(&self.me)) {
            items.push(self.access_item(g, bot));
        }
        // a bot is no administrator
        if bot.is_none() && overrules(&group.admins, &self.me, &m) {
            items.push(menus::item(I::Crown, label).on_click(self.sends(command)));
        }
        if group.under_us.contains(&m) {
            items.push(Self::acts(
                menus::danger(I::UserMinus, t!("Remove from group…"), Pal::of(cx)),
                move |this, window, cx| this.open_put_out(g, m, window, cx),
                cx,
            ));
        }
        items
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
