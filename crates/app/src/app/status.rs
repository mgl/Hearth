//! Who is online, what people say of themselves, and the menu where we
//! choose what we let them know.

use super::*;
use gpui::Anchor;
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};

/// Faces of those online in the header of a group.
const FACES: usize = 5;

impl HearthApp {
    /// Whether we let anyone know when we are online, and so see others.
    pub(super) fn shares(&self) -> bool {
        self.sharing.with != Audience::Nobody
    }

    /// As far as we know; nobody is while we are offline ourselves.
    pub(super) fn presence_of(&self, id: &IdentityKey) -> Presence {
        if !matches!(self.conn, ConnState::Connected { .. }) || !self.shares() {
            return Presence::Offline;
        }
        match *id == self.me {
            false => self.online.get(id).copied().unwrap_or_default(),
            true if self.sharing.invisible => Presence::Offline,
            true if self.alerts.do_not_disturb => Presence::Busy,
            true => Presence::Online,
        }
    }

    /// What someone says of themselves: their word to us, or to a group.
    pub(super) fn status_of(&self, id: &IdentityKey) -> Option<&str> {
        let status = match *id == self.me {
            true => self.saying.as_ref(),
            false if self.blocked.contains_key(id) => None,
            false => match self.contacts.get(id) {
                Some(c) => c.status.as_ref(),
                None => {
                    let mut people = self.groups.values().flat_map(|g| &g.people);
                    people.find_map(|(p, who)| who.status.as_ref().filter(|_| p == id))
                }
            },
        };
        status.map(|s| s.text.as_str())
    }

    /// The others who are online in a group.
    pub(super) fn online_in(&self, group: &GroupView) -> Vec<IdentityKey> {
        let there = |m: &&IdentityKey| **m != self.me && self.presence_of(m) != Presence::Offline;
        group.members.iter().filter(there).copied().collect()
    }

    /// Someone's face, with a mark while they are online. `around` is the
    /// color behind it.
    pub(super) fn present_face(&self, id: &IdentityKey, size: f32, around: Hsla, p: Pal) -> Div {
        let mark = mark(self.presence_of(id), (size * 0.32).max(9.), p);
        let mark = mark.map(|mark| {
            let ring = div().rounded_full().border_2().border_color(around);
            let ring = appear(format!("here-{}", hex(id)), ring.child(mark));
            div().absolute().bottom(px(-3.)).right(px(-3.)).child(ring)
        });
        div()
            .relative()
            .flex_none()
            .child(self.face(id, size))
            .children(mark)
    }

    /// Those online in the open group, seen without opening anything.
    pub(super) fn online_faces(&self, group: &GroupView, p: Pal, cx: &mut Context<Self>) -> Div {
        let online = self.online_in(group);
        let conv = ConvId::Group(group.id);
        let faces = online.iter().take(FACES).enumerate().map(|(i, id)| {
            let tip = self.name_and_status(id);
            div()
                .id(("online", i))
                .when(i > 0, |d| d.ml(px(-4.)))
                .child(self.present_face(id, 26., p.bg, p))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        });
        let more = online.len().saturating_sub(FACES);
        h_flex().flex_none().when(!online.is_empty(), |d| {
            d.child(
                h_flex()
                    .id("online-faces")
                    .cursor_pointer()
                    .gap_1()
                    .children(faces)
                    .when(more > 0, |d| d.child(small(format!("+{more}"), p)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_info(conv, window, cx)
                    })),
            )
        })
    }

    fn name_and_status(&self, id: &IdentityKey) -> SharedString {
        let name = self.name_of(id);
        match self.status_of(id) {
            Some(status) => format!("{name} · {status}").into(),
            None => name.into(),
        }
    }

    /// Our face and name, which open the menu of our status.
    pub(super) fn status_button(
        &self,
        face: impl IntoElement,
        about: String,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let names = v_flex()
            .flex_1()
            .min_w_0()
            .items_start()
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.side_fg)
                    .child(self.name_of(&self.me)),
            )
            .child(small(about, p).w_full().truncate());
        let button = Button::new("my-status")
            .ghost()
            .w_full()
            .h(px(48.))
            .px_1()
            .accessibility_label("Status")
            .child(h_flex().w_full().gap_2().child(face).child(names));
        button.dropdown_menu_with_anchor(Anchor::BottomLeft, self.status_menu(cx))
    }

    fn status_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let (view, client) = (cx.entity(), self.client.clone());
        let (alerts, sharing) = (self.alerts, self.sharing);
        let (shares, saying) = (self.shares(), self.saying.is_some());
        move |menu, _, _| {
            let app = |item: PopupMenuItem,
                       open: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                let view = view.clone();
                item.on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| open(this, window, cx))
                })
            };
            let edit = PopupMenuItem::new(match saying {
                true => "Change status…",
                false => "Set a status…",
            });
            let menu = menu.item(app(edit.icon(Icon::new(I::Pencil)), Self::open_status));
            let clear = client.clone();
            let menu = match saying {
                true => menu.item(
                    PopupMenuItem::new("Clear status")
                        .icon(Icon::new(I::X))
                        .on_click(move |_, _, _| clear.send(Command::SetStatus(None))),
                ),
                false => menu,
            };
            let menu = menu.separator();
            if !shares {
                let share = PopupMenuItem::new("Show when I am online…");
                return menu.item(app(share.icon(Icon::new(I::Eye)), Self::open_privacy));
            }
            // whether we are there, and whether we want to be disturbed
            let choices = [
                ("Online", false, Some(false)),
                ("Do not disturb", false, Some(true)),
                ("Invisible", true, None),
            ];
            choices
                .into_iter()
                .fold(menu, |menu, (label, invisible, quiet)| {
                    let quiet = quiet.unwrap_or(alerts.do_not_disturb);
                    let now = sharing.invisible == invisible && alerts.do_not_disturb == quiet;
                    let client = client.clone();
                    let item = PopupMenuItem::new(label).checked(now);
                    menu.item(item.on_click(move |_, _, _| {
                        client.send(Command::SetSharing(Sharing {
                            invisible,
                            ..sharing
                        }));
                        client.send(Command::SetAlerts(AlertSettings {
                            do_not_disturb: quiet,
                            ..alerts
                        }));
                    }))
                })
        }
    }

    /// What our own panel says under our name, while connected.
    pub(super) fn own_state(&self) -> Option<String> {
        if !matches!(self.conn, ConnState::Connected { .. }) || self.removed {
            return None;
        }
        let hidden = self.shares() && self.sharing.invisible;
        let hidden = hidden.then_some("Invisible");
        hidden
            .or_else(|| self.status_of(&self.me))
            .map(str::to_string)
    }
}

/// Green for online, red with a bar for those not to be disturbed: the color
/// is not all that tells them apart.
fn mark(presence: Presence, size: f32, p: Pal) -> Option<Div> {
    match presence {
        Presence::Offline => None,
        Presence::Online => Some(dot(p.success, size)),
        Presence::Busy => Some(
            dot(p.danger, size)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(size * 0.55)).h(px(2.)).bg(p.bg)),
        ),
    }
}

/// In words, for the header of a conversation.
pub(super) fn presence_name(presence: Presence) -> Option<&'static str> {
    match presence {
        Presence::Offline => None,
        Presence::Busy => Some("Do not disturb"),
        Presence::Online => Some("Online"),
    }
}
