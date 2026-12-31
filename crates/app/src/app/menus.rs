//! What a right click or a long press offers: on a message, on someone.

use super::picker::PickFor;
use super::*;
use crate::frame::ABOVE_DIALOGS;
use gpui::{
    HitboxBehavior, LongPressEvent, MouseButton, MouseDownEvent, Point, TouchPhase, anchored,
    canvas, deferred,
};
use gpui_base::TextSelection;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use hearth_client::markup::plain;
use std::rc::Rc;

/// The menu on screen.
pub(super) struct Opened {
    menu: Entity<PopupMenu>,
    at: Point<Pixels>,
    _closed: Subscription,
}

/// A row of a menu, as tall as is easy to aim at: those of the library are
/// lower than all the rest of the app.
pub(super) fn entry(label: impl Into<SharedString>) -> PopupMenuItem {
    written(label.into(), None)
}

fn written(label: SharedString, color: Option<Hsla>) -> PopupMenuItem {
    let shown = label.clone();
    let row = PopupMenuItem::element(move |_, _| {
        h_flex()
            .flex_1()
            .min_w_0()
            .h(scaled(ENTRY_H))
            .when_some(color, |d, color| d.text_color(color))
            .child(div().min_w_0().truncate().child(shown.clone()))
    });
    row.accessibility_label(label)
}

/// The height of a row.
const ENTRY_H: f32 = 30.;

pub(super) fn item(what: I, label: impl Into<SharedString>) -> PopupMenuItem {
    entry(label).icon(Icon::new(what).size(px(16.)))
}

/// An item that destroys something, or shuts someone out.
pub(super) fn danger(what: I, label: impl Into<SharedString>, p: Pal) -> PopupMenuItem {
    written(label.into(), Some(p.danger)).icon(icon(what, 16., p.danger))
}

/// The icon of an item that opens another menu: it makes the row as tall as
/// the others.
pub(super) fn submenu_icon(what: I) -> Icon {
    let around = scaled((ENTRY_H - 16.) / 2.);
    Icon::new(what).size(px(16.)).my(around)
}

fn copies(item: PopupMenuItem, text: impl Into<String>) -> PopupMenuItem {
    let text = text.into();
    item.on_click(move |_, _, cx| copy(text.clone(), cx))
}

pub(super) fn copy(text: String, cx: &mut App) {
    tracing::debug!("ui: copied");
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

/// Items one after the other, in groups set apart by a line.
type Groups = Vec<Vec<PopupMenuItem>>;

fn fill(menu: PopupMenu, groups: Groups) -> PopupMenu {
    let groups = groups.into_iter().filter(|g| !g.is_empty()).enumerate();
    groups.fold(menu.min_w(px(200.)), |menu, (i, group)| {
        let menu = if i > 0 { menu.separator() } else { menu };
        group.into_iter().fold(menu, PopupMenu::item)
    })
}

/// What opens a menu at a place: a right click, or a long press on a touch
/// screen.
pub(super) trait OnMenu: InteractiveElement + ParentElement + Sized {
    fn on_menu(self, open: impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static) -> Self {
        let open = Rc::new(open);
        let held = open.clone();
        // before what else is in it, which hears of the press first
        let press = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |e: &LongPressEvent, phase, window, cx| {
                    let starts = phase.bubble() && e.phase == TouchPhase::Started;
                    if starts && !window.default_prevented() && hitbox.is_hovered(window) {
                        window.prevent_default();
                        held(&e.start_position, window, cx);
                    }
                });
            },
        );
        self.on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
            open(&e.position, window, cx)
        })
        .child(press.absolute().inset_0())
    }
}

impl<E: InteractiveElement + ParentElement> OnMenu for E {}

impl HearthApp {
    /// An item that acts on the app.
    pub(super) fn acts(
        item: PopupMenuItem,
        act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> PopupMenuItem {
        let view = cx.entity();
        item.on_click(move |_, window, cx| view.update(cx, |this, cx| act(this, window, cx)))
    }

    fn sends_item(&self, item: PopupMenuItem, command: Command) -> PopupMenuItem {
        item.on_click(self.sends(command))
    }

    /// Show a menu at `at`, once the click is over: the menu takes the focus.
    fn open_menu(
        &mut self,
        at: Point<Pixels>,
        groups: Groups,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if groups.iter().all(Vec::is_empty) {
            return;
        }
        cx.defer_in(window, move |this, window, cx| {
            let back = window.focused(cx).unwrap_or(this.focus.clone());
            let menu = PopupMenu::build(window, cx, |menu, _, _| {
                fill(menu.action_context(back), groups)
            });
            window.focus(&gpui::Focusable::focus_handle(menu.read(cx), cx), cx);
            let closed = cx.subscribe(&menu, |this, menu, _: &gpui::DismissEvent, cx| {
                this.menu.take_if(|m| m.menu == menu);
                cx.notify();
            });
            this.menu = Some(Opened {
                menu,
                at,
                _closed: closed,
            });
            tracing::debug!("ui: menu");
            cx.notify();
        });
    }

    /// Over the dialogs too: it may be about someone in one.
    pub(super) fn render_menu(&self, window: &Window) -> Option<impl IntoElement + use<>> {
        let opened = self.menu.as_ref()?;
        // what is behind stays where it is
        let behind = div()
            .w(window.viewport_size().width)
            .h(window.viewport_size().height)
            .on_scroll(|_, _, cx| cx.stop_propagation());
        let menu = anchored()
            .position(opened.at)
            .snap_to_window_with_margin(px(8.))
            .child(opened.menu.clone());
        let behind = anchored().position(Point::default()).child(behind);
        Some(
            div()
                .child(deferred(behind).with_priority(ABOVE_DIALOGS - 2))
                .child(deferred(menu).with_priority(ABOVE_DIALOGS - 1)),
        )
    }

    /// Someone's face or name: a click shows who they are, a right click or a
    /// long press what can be done.
    pub(super) fn person(
        &self,
        id: impl Into<ElementId>,
        who: IdentityKey,
        shown: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.person_beside(id, who, shown, cx).pressable(
            Role::Button,
            self.name_of(&who),
            Pal::of(cx),
        )
    }

    /// The same for the pointer alone, beside a name that does it for all.
    pub(super) fn person_beside(
        &self,
        id: impl Into<ElementId>,
        who: IdentityKey,
        shown: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.person_menu(div().id(id).cursor_pointer().child(shown), who, cx)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.open_profile(who, window, cx);
            }))
    }

    /// `e` with the menu of someone.
    pub(super) fn person_menu<E: InteractiveElement + ParentElement>(
        &self,
        e: E,
        who: IdentityKey,
        cx: &mut Context<Self>,
    ) -> E {
        e.on_menu(cx.listener(move |this, at: &Point<Pixels>, window, cx| {
            cx.stop_propagation();
            let group = match this.current {
                Some(ConvId::Group(g)) => Some(g),
                _ => None,
            };
            let groups = this.about_person(who, group, cx);
            this.open_menu(*at, groups, window, cx);
        }))
    }

    fn about_person(
        &self,
        who: IdentityKey,
        group: Option<GroupId>,
        cx: &mut Context<Self>,
    ) -> Groups {
        let member = group.map_or(Vec::new(), |g| self.about_member(g, who, cx));
        let profile = Self::acts(
            item(I::User, t!("Profile")),
            move |this, window, cx| this.open_profile(who, window, cx),
            cx,
        );
        let id = identity_to_string(&who);
        if who == self.me {
            let id = copies(item(I::Copy, t!("Copy my ID")), id);
            return vec![vec![profile], vec![id], member];
        }
        let p = Pal::of(cx);
        let blocked = self.blocked.contains_key(&who);
        let mut first = vec![profile];
        if !blocked {
            first.push(Self::acts(
                item(I::MessageCircle, t!("Send a message")),
                move |this, window, cx| this.write_to(who, window, cx),
                cx,
            ));
        }
        if self.can_call(&who) {
            let call = item(I::Phone, t!("Voice call"));
            first.push(self.sends_item(call, Command::StartCall(who)));
        }
        if let Some(name) = self.mentioned_as(&who) {
            first.push(Self::acts(
                item(I::AtSign, t!("Mention")),
                move |this, window, cx| this.mention_name(&name, window, cx),
                cx,
            ));
        }
        let mut second = Vec::new();
        if self.contacts.contains_key(&who) {
            second.push(Self::acts(
                item(I::Pencil, t!("Rename…")),
                move |this, window, cx| this.open_rename_contact(who, window, cx),
                cx,
            ));
        }
        second.push(copies(item(I::Copy, t!("Copy the ID")), id));
        let block = match blocked {
            true => self.sends_item(item(I::Ban, t!("Unblock")), Command::Unblock(who)),
            false => self.sends_item(danger(I::Ban, t!("Block"), p), Command::Block(who)),
        };
        vec![first, second, member, vec![block]]
    }

    /// The menu of a member of a group: what concerns the group before what
    /// keeps them away from us.
    pub(super) fn open_member_menu(
        &mut self,
        group: GroupId,
        who: IdentityKey,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let groups = self.about_person(who, Some(group), cx);
        self.open_menu(at, groups, window, cx);
    }

    /// The menu of a message, at `at`.
    pub(super) fn open_message_menu(
        &mut self,
        id: MsgId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.visible.iter().rev().find(|m| m.id == id).cloned() else {
            return;
        };
        // seen on its own, a picture is only looked at, copied or saved
        let acts = !self.is_request(m.conv) && self.viewer.is_none();
        let answered = acts && m.call.is_none() && m.removed.is_none();
        let writes = self.writes_in(m.conv);
        // only if it was on a link: another was elsewhere
        let link = self.aimed.borrow_mut().take();
        let link = link.filter(|(was, _)| *was == at).map(|(_, link)| link);
        let mut links = Vec::new();
        if let Some(link) = link {
            let opened = link.clone();
            links.push(Self::acts(
                item(I::ExternalLink, t!("Open the link")),
                move |this, window, cx| this.open_link(&opened, window, cx),
                cx,
            ));
            links.push(copies(item(I::Link, t!("Copy the link")), link));
        }
        let mut file = Vec::new();
        if self.picture_of(&m.id).is_some() {
            if self.viewed().is_none() {
                file.push(Self::acts(
                    item(I::ZoomIn, t!("View")),
                    move |this, window, cx| this.open_viewer(id, window, cx),
                    cx,
                ));
            }
            // a browser takes no picture from us
            #[cfg(not(target_arch = "wasm32"))]
            if self.copies_picture(&id) {
                file.push(Self::acts(
                    item(I::Image, t!("Copy the picture")),
                    move |this, _, cx| this.copy_picture(&id, cx),
                    cx,
                ));
            }
        }
        if m.attachment.is_some() && m.status != MessageStatus::Failed {
            let saved = m.clone();
            file.push(Self::acts(
                item(I::Download, t!("Save as…")),
                move |this, window, cx| this.save(&saved, window, cx),
                cx,
            ));
        }
        let selected = TextSelection::selected_text(window, cx);
        let says = |some: &str| m.body.contains(some) || plain(&m.body).contains(some);
        // a passage of this message, or all of it
        let (quote, label) = match selected.trim() {
            some if !some.is_empty() && says(some) => (some.to_string(), t!("Quote the selection")),
            _ => (m.body.trim().to_string(), t!("Quote")),
        };
        let mut texts = Vec::new();
        if !selected.is_empty() {
            texts.push(copies(item(I::Copy, t!("Copy the selection")), selected));
        }
        let whole = m.text().into_owned();
        if !whole.is_empty() {
            texts.push(copies(item(I::Copy, t!("Copy the text")), whole));
        }
        let mut answers = Vec::new();
        if answered {
            if writes {
                answers.push(Self::acts(
                    item(I::Reply, t!("Reply")),
                    move |this, window, cx| this.compose(Composing::Reply(id.into()), window, cx),
                    cx,
                ));
            }
            if writes && !quote.is_empty() {
                answers.push(Self::acts(
                    item(I::Quote, label),
                    move |this, window, cx| this.quote(id, quote.clone(), window, cx),
                    cx,
                ));
            }
            let to = m.clone();
            answers.push(Self::acts(
                item(I::FaceSlightlySmilingPlus, t!("React")),
                move |this, window, cx| {
                    let what = PickFor::Reaction(Box::new(to.clone()));
                    this.open_picker(what, at, window, cx)
                },
                cx,
            ));
            if matches!(m.status, MessageStatus::Sent | MessageStatus::Received) {
                let what = m.clone();
                answers.push(Self::acts(
                    item(I::Forward, t!("Forward…")),
                    move |this, window, cx| this.open_forward(what.clone(), window, cx),
                    cx,
                ));
            }
            if m.outgoing && writes {
                answers.push(Self::acts(
                    item(I::Pencil, t!("Edit")),
                    move |this, window, cx| this.compose(Composing::Edit(id), window, cx),
                    cx,
                ));
            }
        }
        let mut keep = Vec::new();
        if answered && writes && matches!(m.status, MessageStatus::Sent | MessageStatus::Received) {
            let on = !m.pinned();
            let pin = match on {
                true => item(I::Pin, t!("Pin")),
                false => item(I::PinOff, t!("Unpin")),
            };
            let conv = m.conv;
            keep.push(self.sends_item(pin, Command::PinMessage { conv, id, on }));
        }
        if acts && m.is_news() {
            let (conv, channel) = (m.conv, m.channel.clone());
            keep.push(Self::acts(
                item(I::Mail, t!("Mark as unread from here")),
                move |this, _, cx| this.unread_again(conv, channel.clone(), Some(id), cx),
                cx,
            ));
        }
        let mut delete = Vec::new();
        if acts {
            let (conv, ours) = (m.conv, m.outgoing && answered);
            if !ours {
                let forget = Command::DeleteMessage { conv, id };
                let label = item(I::Eraser, t!("Delete for me"));
                delete.push(self.sends_item(label, forget));
            }
            if ours || self.removes(&m) {
                let label = match ours {
                    true => t!("Delete"),
                    false => t!("Delete for everyone…"),
                };
                delete.push(Self::acts(
                    danger(I::Trash, label, Pal::of(cx)),
                    move |this, window, cx| this.delete_message(&m, window, cx),
                    cx,
                ));
            }
        }
        let groups = vec![links, file, texts, answers, keep, delete];
        self.open_menu(at, groups, window, cx);
    }
}
