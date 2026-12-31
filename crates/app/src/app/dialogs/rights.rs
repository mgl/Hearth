//! Dialogs about who may do what in a group: whom its channels and voice
//! rooms are for, its roles, and those who are put out of it.

use super::*;
use gpui_component::checkbox::Checkbox;
use gpui_component::switch::Switch;
use hearth_client::Role;

/// A channel or a voice room, to change whom it is for.
pub(in crate::app) struct AccessDialog {
    group: GroupId,
    name: String,
    /// Who reads it, or enters it.
    enter: Access,
    /// Of a text channel.
    write: Option<Access>,
}

/// A role to make or to change.
pub(in crate::app) struct RoleDialog {
    group: GroupId,
    id: Option<RoleId>,
    pub(super) name: Entity<InputState>,
    color: u8,
    moderates: bool,
    by_bots: bool,
}

/// Someone to remove from a group.
pub(in crate::app) struct PutOutDialog {
    group: GroupId,
    member: IdentityKey,
    ban: bool,
    messages: bool,
}

/// One of the colors of the roles, to be read on the background.
pub(in crate::app) fn color_of_role(color: u8, p: Pal) -> Hsla {
    const HUES: [f32; ROLE_COLORS as usize] = [25., 55., 95., 150., 200., 255., 300., 350.];
    let lightness = if p.bg.l < 0.5 { 0.77 } else { 0.5 };
    let hue = HUES[usize::from(color) % HUES.len()];
    gpui_component::oklch(lightness, 0.13, hue)
}

/// The name of a role in its color.
pub(super) fn role_chip(role: &Role, p: Pal) -> Div {
    let color = color_of_role(role.color, p);
    h_flex()
        .flex_none()
        .max_w(px(120.))
        .gap_1()
        .px_1p5()
        .rounded(px(6.))
        .bg(color.opacity(0.14))
        .text_xs()
        .text_color(color)
        .child(div().truncate().child(role.name.clone()))
}

/// `access` once `role` is let in or no longer is: it was for everyone, and
/// is for that role alone.
fn turned(access: &Access, role: RoleId) -> Access {
    let mut roles = match access {
        Access::Everyone => BTreeSet::new(),
        Access::Only(roles) => roles.clone(),
    };
    if !roles.remove(&role) {
        roles.insert(role);
    }
    Access::Only(roles)
}

/// Whom something is for, in words.
fn access_name(access: &Access, roles: &[Role]) -> String {
    let Access::Only(chosen) = access else {
        return t!("Everyone").into();
    };
    let named = roles.iter().filter(|r| chosen.contains(&r.id));
    let names = [t!("Admins").into()].into_iter();
    let names: Vec<String> = names.chain(named.map(|r| r.name.clone())).collect();
    names.join(", ")
}

/// What a channel is, under its name, unless everyone does all there.
pub(super) fn access_line(channel: &ChannelView, roles: &[Role]) -> Option<String> {
    let read = (channel.read != Access::Everyone)
        .then(|| t!("Read by: %{who}", who = access_name(&channel.read, roles)));
    let write = (channel.write != Access::Everyone).then(|| {
        t!(
            "Written by: %{who}",
            who = access_name(&channel.write, roles)
        )
    });
    let parts: Vec<_> = read.into_iter().chain(write).collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The same of a voice room.
pub(super) fn room_line(room: &RoomView, roles: &[Role]) -> Option<String> {
    (room.enter != Access::Everyone)
        .then(|| t!("For: %{who}", who = access_name(&room.enter, roles)).into())
}

impl HearthApp {
    /// The color of the first role of someone, where they speak.
    pub(in crate::app) fn role_color(
        &self,
        conv: &ConvId,
        who: &IdentityKey,
        p: Pal,
    ) -> Option<Hsla> {
        let ConvId::Group(g) = conv else {
            return None;
        };
        let role = self.groups.get(g)?.roles_of(who).next()?;
        Some(color_of_role(role.color, p))
    }

    pub(super) fn open_channel_access(
        &mut self,
        group: GroupId,
        channel: &ChannelView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = AccessDialog {
            group,
            name: channel.name.clone(),
            enter: channel.read.clone(),
            write: Some(channel.write.clone()),
        };
        self.open_modal(Modal::Access(dialog), window, cx);
    }

    pub(super) fn open_room_access(
        &mut self,
        group: GroupId,
        room: &RoomView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = AccessDialog {
            group,
            name: room.name.clone(),
            enter: room.enter.clone(),
            write: None,
        };
        self.open_modal(Modal::Access(dialog), window, cx);
    }

    pub(super) fn access_dialog(
        &self,
        dialog: Dialog,
        d: &AccessDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let group = self.groups.get(&d.group);
        let roles = group.map_or(&[][..], |g| &g.roles);
        let text = d.write.is_some();
        let title = match text {
            true => t!("Who #%{channel} is for", channel = d.name),
            false => t!("Who “%{room}” is for", room = d.name),
        };
        let enter = self.access_choices("enter", &d.enter, roles, cx, |d| &mut d.enter);
        let write = d.write.as_ref().map(|write| {
            let choices = self.access_choices("write", write, roles, cx, |d| {
                d.write.get_or_insert_default()
            });
            field(t!("Who writes, of those who read"), choices, p)
        });
        let help = match (text, roles.is_empty()) {
            (_, true) => Some(t!("Create roles in the group to choose who else.")),
            (true, false) => Some(t!(
                "Who may read it from now on sees only what is written from then on. The name of \
                 the channel is no secret within the group."
            )),
            (false, false) => None,
        };
        dialog
            .titled(title)
            .body(
                v_flex()
                    .gap_4()
                    .child(field(
                        if text {
                            t!("Who reads")
                        } else {
                            t!("Who enters")
                        },
                        enter,
                        p,
                    ))
                    .children(write)
                    .children(help.map(|h| small(h, p))),
            )
            .footer(self.footer(Some(t!("Save")), cx))
    }

    /// Everyone, or administrators and the roles chosen.
    fn access_choices(
        &self,
        what: &'static str,
        access: &Access,
        roles: &[Role],
        cx: &mut Context<Self>,
        field: fn(&mut AccessDialog) -> &mut Access,
    ) -> Div {
        let choice = |id: String, label: SharedString, on: bool, then: Access| {
            let b = Button::new(format!("{what}-{id}")).label(label);
            let b = if on { b.primary() } else { b.outline() };
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(Modal::Access(d)) = &mut this.modal {
                    *field(d) = then.clone();
                }
                cx.notify();
            }))
        };
        let only = matches!(access, Access::Only(_));
        let everyone = choice(
            "everyone".into(),
            t!("Everyone").into(),
            !only,
            Access::Everyone,
        );
        let administrators = choice(
            "administrators".into(),
            t!("Admins").into(),
            only,
            Access::Only(BTreeSet::new()),
        );
        let roles = roles.iter().map(|r| {
            let on = matches!(access, Access::Only(roles) if roles.contains(&r.id));
            choice(
                r.id.to_string(),
                r.name.clone().into(),
                on,
                turned(access, r.id),
            )
        });
        h_flex()
            .flex_wrap()
            .gap_1()
            .child(everyone)
            .child(administrators)
            .children(roles)
    }

    pub(super) fn apply_access(&self, d: &AccessDialog) {
        let (group, name) = (d.group, d.name.clone());
        self.client.send(match &d.write {
            Some(write) => Command::SetChannelAccess {
                group,
                name,
                read: d.enter.clone(),
                write: write.clone(),
            },
            None => Command::SetRoomAccess {
                group,
                name,
                enter: d.enter.clone(),
            },
        });
    }

    pub(super) fn open_role(
        &mut self,
        group: GroupId,
        role: Option<&Role>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let there = self.groups.get(&group).map_or(0, |g| g.roles.len());
        let name = role.map(|r| r.name.clone());
        let dialog = RoleDialog {
            group,
            id: role.map(|r| r.id),
            name: Self::text_input(t!("Role name"), name, window, cx),
            // not that of the one before
            color: role.map_or(there as u8 * 3 % ROLE_COLORS, |r| r.color),
            moderates: role.is_some_and(|r| r.moderates),
            by_bots: role.is_some_and(|r| r.by_bots),
        };
        self.open_modal(Modal::Role(dialog), window, cx);
    }

    pub(super) fn role_dialog(
        &self,
        dialog: Dialog,
        d: &RoleDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let colors = (0..ROLE_COLORS).map(|n| {
            let color = color_of_role(n, p);
            let chosen = d.color == n;
            div()
                .id(("color", usize::from(n)))
                .pressable(gpui::Role::Button, t!("Color %{n}", n = n + 1), p)
                .flex()
                .items_center()
                .justify_center()
                .size(px(30.))
                .rounded_full()
                .cursor_pointer()
                .border_2()
                .border_color(if chosen {
                    color
                } else {
                    gpui::transparent_black()
                })
                .child(div().size(px(20.)).rounded_full().bg(color))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(Modal::Role(d)) = &mut this.modal {
                        d.color = n;
                    }
                    cx.notify();
                }))
        });
        let moderates = Switch::new("moderates")
            .label(SharedString::from(t!("Can moderate")))
            .checked(d.moderates)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                if let Some(Modal::Role(d)) = &mut this.modal {
                    d.moderates = *on;
                }
                cx.notify();
            }));
        // a bot makes no moderator
        let by_bots = Switch::new("by-bots")
            .label(SharedString::from(t!("Bots may give it")))
            .checked(d.by_bots && !d.moderates)
            .disabled(d.moderates)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                if let Some(Modal::Role(d)) = &mut this.modal {
                    d.by_bots = *on;
                }
                cx.notify();
            }));
        let left = t!(
            "A bot of the group may then give this role and take it back: it chooses who enters \
             the channels and voice rooms that the role opens."
        );
        let help = t!(
            "Delete the messages of other members, remove them and ban them, except admins and \
             those who can moderate."
        );
        let remove = d.id.map(|id| {
            let group = d.group;
            Button::new("remove-role")
                .label(t!("Delete the role"))
                .icon(I::Trash)
                .ghost()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.client.send(Command::RemoveRole { group, id });
                    this.close_modal(window, cx);
                }))
        });
        let (title, accept) = match d.id {
            Some(_) => (t!("Change the role"), t!("Save")),
            None => (t!("New role"), t!("Create")),
        };
        dialog
            .titled(title)
            .body(
                v_flex()
                    .gap_4()
                    .child(entry(t!("Name"), Input::new(&d.name), p))
                    .child(field(
                        t!("Color"),
                        h_flex().flex_wrap().gap_1().children(colors),
                        p,
                    ))
                    .child(v_flex().gap_1().child(moderates).child(small(help, p)))
                    .child(v_flex().gap_1().child(by_bots).child(small(left, p))),
            )
            .footer(self.footer_after(remove, Some(accept), cx))
    }

    pub(super) fn apply_role(
        &self,
        d: &RoleDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.with_name(&d.name, MAX_ROLE_NAME, window, cx, |name| {
            Command::SetRole {
                group: d.group,
                id: d.id,
                name,
                color: d.color,
                moderates: d.moderates,
                by_bots: d.by_bots && !d.moderates,
            }
        })
    }

    /// The roles of a member, to give and to take back.
    pub(super) fn member_roles_dialog(
        &self,
        dialog: Dialog,
        g: GroupId,
        member: IdentityKey,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let group = self.groups.get(&g);
        let roles = group.map_or(&[][..], |g| &g.roles);
        let held = group.and_then(|g| g.holders.get(&member));
        let rows = roles.iter().map(|r| {
            let id = r.id;
            let give = move |on| Command::GiveRole {
                group: g,
                id,
                member,
                on,
            };
            let client = self.client.clone();
            h_flex()
                .h(scaled(34.))
                .gap_3()
                .child(
                    Checkbox::new(("role", id as usize))
                        .accessibility_label(r.name.clone())
                        .checked(held.is_some_and(|held| held.contains(&id)))
                        .on_click(move |on: &bool, _, _| client.send(give(*on))),
                )
                .child(role_chip(r, p).max_w(px(280.)).text_sm())
                .when(r.moderates, |d| d.child(small(t!("Can moderate"), p)))
        });
        dialog
            .titled(t!("Roles of %{name}", name = self.name_of(&member)))
            .body(v_flex().children(rows))
            .footer(self.footer(None, cx))
    }

    pub(in crate::app) fn open_put_out(
        &mut self,
        group: GroupId,
        member: IdentityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = PutOutDialog {
            group,
            member,
            ban: false,
            messages: false,
        };
        self.open_modal(Modal::PutOut(dialog), window, cx);
    }

    pub(super) fn put_out_dialog(
        &self,
        dialog: Dialog,
        d: &PutOutDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let choice = |id, label: Cow<'static, str>, on, set: fn(&mut PutOutDialog, bool)| {
            Checkbox::new(id)
                .label(SharedString::from(label))
                .checked(on)
                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                    if let Some(Modal::PutOut(d)) = &mut this.modal {
                        set(d, *on);
                    }
                    cx.notify();
                }))
        };
        let ban = choice("ban", t!("Ban them too"), d.ban, |d, on| {
            (d.ban, d.messages) = (on, on && d.messages);
        });
        let messages = choice(
            "their-messages",
            t!("Delete their last messages for everyone"),
            d.messages,
            |d, on| d.messages = on,
        );
        let help = t!(
            "Nobody can add this ID again, nor can it use an invite link, until the ban is \
             lifted. But anyone can make a new ID: change the invite link if they come back."
        );
        let name = self.name_of(&d.member);
        dialog
            .titled(t!(
                "Remove %{name} from %{group}?",
                name = name,
                group = self.conv_title(&ConvId::Group(d.group))
            ))
            .body(
                v_flex()
                    .gap_3()
                    .child(note(
                        t!(
                            "They receive nothing more from it, and keep what they have. The \
                             invite link changes: to come back, they need the new one."
                        ),
                        p,
                    ))
                    .child(v_flex().gap_1().child(ban).child(small(help, p).pl_6()))
                    .when(d.ban, |b| b.child(messages)),
            )
            .footer(self.danger_footer(if d.ban { t!("Ban") } else { t!("Remove") }, cx))
    }

    pub(super) fn apply_put_out(&self, d: &PutOutDialog) {
        let (group, member) = (d.group, d.member);
        self.client.send(match d.ban {
            true => Command::BanGroupMember {
                group,
                member,
                messages: d.messages,
            },
            false => Command::RemoveGroupMember { group, member },
        });
    }

    /// The roles of a group; its administrators change them.
    pub(super) fn role_list(
        &self,
        group: &GroupView,
        admin: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let g = group.id;
        v_flex().children(group.roles.iter().map(|r| {
            let holders = group.holders.values();
            let count = holders.filter(|held| held.contains(&r.id)).count();
            let role = r.clone();
            h_flex()
                .gap_2()
                .h(scaled(34.))
                .child(role_chip(r, p).max_w(px(200.)).text_sm())
                .child(small(
                    counted("1 member", "%{count} members", count as u64),
                    p,
                ))
                .when(r.moderates, |d| d.child(small(t!("Can moderate"), p)))
                .child(div().flex_1())
                .when(admin, |d| {
                    d.child(
                        Button::new(("role", r.id as usize))
                            .icon(I::Pencil)
                            .quiet(p)
                            .tooltip(t!("Change the role"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_role(g, Some(&role), window, cx)
                            })),
                    )
                })
        }))
    }

    /// Those who may not come back.
    pub(super) fn banned_list(&self, group: &GroupView) -> Stateful<Div> {
        let rows = group.banned.iter().map(|&member| {
            let lift = Command::UnbanGroupMember {
                group: group.id,
                member,
            };
            h_flex()
                .gap_3()
                .h(scaled(38.))
                .text_sm()
                .child(self.face(&member, 24.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(self.name_of(&member)),
                )
                .child(
                    Button::new(format!("unban-{}", hex(&member)))
                        .label(t!("Lift the ban"))
                        .ghost()
                        .on_click(self.sends(lift)),
                )
        });
        v_flex()
            .id("banned")
            .max_h(px(200.))
            .overflow_y_scroll()
            .children(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_is_let_in_then_no_longer() {
        let some = turned(&Access::Everyone, 2);
        assert_eq!(some, Access::Only([2].into()));
        assert_eq!(turned(&some, 1), Access::Only([1, 2].into()));
        assert_eq!(turned(&some, 2), Access::Only(BTreeSet::new()));
    }

    #[test]
    fn who_a_channel_is_for_is_told_unless_it_is_everyone() {
        let role = Role {
            id: 3,
            name: "Crew".into(),
            color: 0,
            moderates: false,
            by_bots: false,
        };
        let mut channel = ChannelView {
            name: "news".into(),
            read: Access::Everyone,
            write: Access::Everyone,
            writable: true,
        };
        assert_eq!(access_line(&channel, &[]), None);
        channel.write = Access::Only(BTreeSet::new());
        let roles = [role];
        let line = access_line(&channel, &roles);
        assert_eq!(line.as_deref(), Some("Written by: Admins"));
        channel.read = Access::Only([3, 9].into());
        let line = access_line(&channel, &roles);
        let expected = "Read by: Admins, Crew · Written by: Admins";
        assert_eq!(line.as_deref(), Some(expected));
    }
}
