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
        let presence = self.presence_of(id);
        marked(self.face(id, size), size, around, |width| {
            let mark = mark(presence, width, p)?;
            Some(appear(format!("here-{}", hex(id)), mark))
        })
    }

    /// Those online in the open group, seen without opening anything.
    pub(super) fn online_faces(&self, group: &GroupView, p: Pal, cx: &mut Context<Self>) -> Div {
        let online = self.online_in(group);
        let conv = ConvId::Group(group.id);
        let faces: Vec<_> = online
            .iter()
            .take(FACES)
            .enumerate()
            .map(|(i, id)| {
                let tip = self.name_and_status(id);
                self.person(("online", i), *id, self.present_face(id, 28., p.bg, p), cx)
                    .ringed(p)
                    .rounded_full()
                    // it would go over the menu
                    .when(self.menu.is_none(), |d| {
                        d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
            })
            .collect();
        let more = online.len().saturating_sub(FACES);
        h_flex().flex_none().when(!online.is_empty(), |d| {
            d.child(
                h_flex()
                    .id("online-faces")
                    .cursor_pointer()
                    .gap_2()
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
        connection: String,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let name = div()
            .text_color(p.side_fg)
            .font_weight(FontWeight::MEDIUM)
            .child(self.name_of(&self.me));
        let names = two_lines(name, Some(about), p);
        let button = Button::new("my-status")
            .ghost()
            .w_full()
            .h(scaled(48.))
            .px_1p5()
            .accessibility_label(t!("Status"))
            .tooltip(connection)
            .child(h_flex().w_full().gap(px(10.)).child(face).child(names));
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
            let edit = match saying {
                true => t!("Change status…"),
                false => t!("Set a status…"),
            };
            let menu = menu.min_w(px(200.));
            let menu = menu.item(app(menus::item(I::Pencil, edit), Self::open_status));
            let clear = client.clone();
            let menu = match saying {
                true => menu.item(
                    menus::item(I::X, t!("Clear status"))
                        .on_click(move |_, _, _| clear.send(Command::SetStatus(None))),
                ),
                false => menu,
            };
            let menu = menu.separator();
            // the others see nothing of it until we choose to show it
            let menu = match shares {
                true => menu,
                false => {
                    let share = menus::item(I::Eye, t!("Show when I am online…"));
                    menu.item(app(share, Self::open_privacy))
                }
            };
            // whether we are there, and whether we want to be disturbed
            let choices = [
                (Presence::Online, t!("Online"), false, Some(false)),
                (Presence::Busy, t!("Do not disturb"), false, Some(true)),
                (Presence::Offline, t!("Invisible"), true, None),
            ];
            choices
                .into_iter()
                .fold(menu, |menu, (presence, label, invisible, quiet)| {
                    let quiet = quiet.unwrap_or(alerts.do_not_disturb);
                    let now = sharing.invisible == invisible && alerts.do_not_disturb == quiet;
                    // unseen, only being disturbed or not is left: one switch
                    let busy = presence == Presence::Busy;
                    let (now, quiet) = match shares {
                        true => (now, quiet),
                        false => (busy && alerts.do_not_disturb, !alerts.do_not_disturb),
                    };
                    let client = client.clone();
                    let shown = label.clone();
                    let item = PopupMenuItem::element(move |_, cx| {
                        let p = Pal::of(cx);
                        // a ring for who does not show
                        let ring = div().size(px(10.)).rounded_full().border_2();
                        let ring = ring.border_color(p.muted_fg);
                        let mark = mark(presence, 10., p).unwrap_or(ring);
                        h_flex()
                            .h(scaled(30.))
                            .gap_2()
                            .child(mark)
                            .child(shown.clone())
                    });
                    let item = item.accessibility_label(label).checked(now);
                    let item = item.disabled(!shares && !busy);
                    menu.item(item.on_click(move |_, _, _| {
                        if shares {
                            client.send(Command::SetSharing(Sharing {
                                invisible,
                                ..sharing
                            }));
                        }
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
        let hidden = hidden.then(|| t!("Invisible").to_string());
        hidden.or_else(|| self.status_of(&self.me).map(str::to_string))
    }
}

/// `face`, `size` wide, with a round mark centered on its edge, at the bottom
/// right. A ring of the color `around` sets it apart.
pub(super) fn marked<M: IntoElement>(
    face: impl IntoElement,
    size: f32,
    around: Hsla,
    mark: impl FnOnce(f32) -> Option<M>,
) -> Div {
    const RING: f32 = 2.;
    let width = if size < 40. { 10. } else { 12. };
    let whole = width + 2. * RING;
    // where the circle crosses its diagonal, from the corner
    let edge = size * (1. - std::f32::consts::FRAC_1_SQRT_2) / 2.;
    let out = px((edge - whole / 2.).round());
    let mark = mark(width).map(|mark| {
        dot(around, whole)
            .absolute()
            .bottom(out)
            .right(out)
            .flex()
            .items_center()
            .justify_center()
            .child(mark)
    });
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(face)
        .children(mark)
}

/// A name, and below it what there is to say, if anything. Both stay close,
/// so that rows with one line and with two are as high.
pub(super) fn two_lines(name: Div, below: Option<String>, p: Pal) -> Div {
    let below = below.map(|b| {
        small(b, p)
            .font_weight(FontWeight::NORMAL)
            .w_full()
            .truncate()
            .line_height(scaled(16.))
    });
    v_flex()
        .flex_1()
        .min_w_0()
        .items_start()
        .child(name.w_full().truncate().text_sm().line_height(scaled(20.)))
        .children(below)
}

/// Green for online, red with a bar for those not to be disturbed: the color
/// is not all that tells them apart.
fn mark(presence: Presence, width: f32, p: Pal) -> Option<Div> {
    match presence {
        Presence::Offline => None,
        Presence::Online => Some(dot(p.success, width)),
        Presence::Busy => Some(
            dot(p.danger, width)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(6.)).h(px(2.)).rounded_full().bg(p.bg)),
        ),
    }
}

/// In words, for the header of a conversation.
pub(super) fn presence_name(presence: Presence) -> Option<Cow<'static, str>> {
    match presence {
        Presence::Offline => None,
        Presence::Busy => Some(t!("Do not disturb")),
        Presence::Online => Some(t!("Online")),
    }
}

pub(super) fn count_online(n: usize) -> SharedString {
    counted("1 online", "%{count} online", n as u64)
}
