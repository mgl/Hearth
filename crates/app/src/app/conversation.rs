//! The open conversation: which one, its header, its messages and the
//! composer.

use super::dialogs::{Picker, note};
use super::menus::item;
use super::*;
use gpui::Anchor;
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};

/// Longer lines are hard to read: on a wide window, the messages stay in a
/// column.
pub(super) const COLUMN_W: f32 = 960.;

/// The usual height of a message: the scroll bar counts on it for those not
/// drawn yet.
pub(super) const MESSAGE_H: Pixels = px(44.);

impl HearthApp {
    pub(super) fn remeasure(&mut self, id: MsgId) {
        if let Some(ix) = self.visible.iter().rposition(|m| m.id == id) {
            self.list.remeasure_items(ix..ix + 1);
        }
    }

    fn is_pinned(&self, conv: &ConvId) -> bool {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p).is_some_and(|c| c.pinned),
            ConvId::Group(g) => self.groups.get(g).is_some_and(|g| g.pinned),
        }
    }

    /// What can be done with a conversation: the menu of its row and of its
    /// header.
    pub(super) fn conversation_menu(
        &self,
        conv: ConvId,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let (view, client) = (cx.entity(), self.client.clone());
        let (alerts, pinned) = (self.alerts_menu(conv), self.is_pinned(&conv));
        // to call, or to go to the voice channel
        let call = match conv {
            ConvId::Direct(who) => {
                let call = self.can_call(&who).then_some(Command::StartCall(who));
                call.map(|c| (I::Phone, t!("Voice call"), c))
            }
            ConvId::Group(g) => {
                let join = self.call.is_none().then(|| self.joins_voice(g)).flatten();
                join.map(|c| (I::Headphones, t!("Join voice"), c))
            }
        };
        let read = self.read_item(conv, None);
        let first = match conv {
            ConvId::Group(g) => self.groups.get(&g).and_then(GroupView::first_channel),
            ConvId::Direct(_) => None,
        };
        move |menu, window, cx| {
            let sends = |item: PopupMenuItem, command: Command| {
                let client = client.clone();
                item.on_click(move |_, _, _| client.send(command.clone()))
            };
            let pin = match pinned {
                false => item(I::Pin, t!("Pin to the top")),
                true => item(I::PinOff, t!("Unpin")),
            };
            let menu = match call.clone() {
                Some((icon, label, call)) => menu.item(sends(item(icon, label), call)).separator(),
                None => menu,
            };
            let rename = match conv {
                ConvId::Direct(who) => {
                    let (view, item) = (view.clone(), item(I::Pencil, t!("Rename…")));
                    Some(item.on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| this.open_rename_contact(who, window, cx))
                    }))
                }
                ConvId::Group(_) => None,
            };
            let (view, details) = match conv {
                ConvId::Direct(_) => (view.clone(), item(I::User, t!("Profile"))),
                ConvId::Group(_) => (view.clone(), item(I::Users, t!("Members and settings"))),
            };
            let menu = match read.clone() {
                Some(read) => menu.item(read(&view)),
                None => menu,
            };
            let kept = {
                let (view, first) = (view.clone(), first.clone());
                item(I::FolderOpen, t!("Media, files and pins")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        if this.current != Some(conv) {
                            this.select(Some(conv), first.clone(), window, cx);
                        }
                        this.open_kept(KeptPart::Media, window, cx)
                    })
                })
            };
            let menu = menu
                .item(kept)
                .item(sends(
                    pin,
                    Command::PinConv {
                        conv,
                        pinned: !pinned,
                    },
                ))
                .submenu_with_icon(
                    Some(menus::submenu_icon(I::Bell)),
                    t!("Notifications"),
                    window,
                    cx,
                    alerts.clone(),
                )
                .separator();
            let menu = rename.into_iter().fold(menu, PopupMenu::item);
            menu.item(details.on_click(move |_, window, cx| {
                view.update(cx, |this, cx| this.open_info(conv, window, cx))
            }))
        }
    }

    pub(super) fn lifetime_of(&self, conv: &ConvId) -> Option<u32> {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p)?.lifetime,
            ConvId::Group(g) => self.groups.get(g)?.lifetime,
        }
    }

    pub(super) fn open_messages(&self) -> Vec<MessageView> {
        let all = self.current.and_then(|c| self.history.get(&c));
        let here = |m: &&MessageView| m.channel.is_none() || m.channel == self.channel;
        all.into_iter().flatten().filter(here).cloned().collect()
    }

    pub(super) fn rebuild_visible(&mut self) {
        self.visible = self.open_messages();
        self.list
            .reset_with_uniform_height(self.visible.len(), MESSAGE_H);
        self.list.scroll_to_end();
    }

    /// Go to a conversation.
    pub(super) fn select(
        &mut self,
        conv: Option<ConvId>,
        channel: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_settings(window, cx);
        self.kept_unread = None;
        self.listing = false;
        self.nav.reveal();
        self.show(conv, channel, window, cx);
    }

    /// Have `conv` be the open conversation, on screen or not.
    pub(super) fn show(
        &mut self,
        conv: Option<ConvId>,
        channel: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_draft((conv, &channel), window, cx);
        if self.current != conv || self.channel != channel {
            (self.fresh, self.kept_unread) = (None, None);
            self.stop_media(cx);
        }
        self.current = conv;
        self.channel = channel;
        self.marked = None;
        // they were about the messages that leave
        self.reacting = None;
        self.close_picker(window, cx);
        self.close_viewer(window, cx);
        if let Some(ConvId::Group(g)) = conv {
            self.collapsed.remove(&g);
        }
        self.rebuild_visible();
        if self.visible.is_empty() {
            self.load_older();
        }
        let placeholder = self.composer_hint();
        let writable = conv.is_some_and(|c| self.writes_in(c)) && self.reads();
        self.composer.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
            if writable {
                s.focus(window, cx);
            }
        });
        if !writable && self.settings.is_none() && self.start.shown {
            window.focus(&self.focus, cx);
        }
        if conv.is_some() {
            tracing::debug!("ui: conversation open");
            self.look(window, cx);
        }
        cx.notify();
    }

    /// Whether we may write in the channel of `conv` that is open, or was
    /// asked for.
    pub(super) fn writes_in(&self, conv: ConvId) -> bool {
        let ConvId::Group(g) = conv else {
            return !self.is_request(conv);
        };
        let group = self.groups.get(&g).filter(|g| g.accepted);
        let channel = group.zip(self.channel.as_ref());
        channel.is_some_and(|(g, name)| g.channel(name).is_some_and(|c| c.writable))
    }

    /// To enter the voice room where the others are.
    fn joins_voice(&self, group: GroupId) -> Option<Command> {
        let room = self.groups.get(&group)?.busiest_room()?;
        Some(Command::JoinRoom {
            group,
            room: room.name.clone(),
        })
    }

    /// What the composer says while it is empty.
    fn composer_hint(&self) -> Cow<'static, str> {
        match (&self.current, &self.channel) {
            (Some(ConvId::Direct(p)), _) => t!("Message %{name}", name = self.name_of(p)),
            (Some(ConvId::Group(_)), Some(ch)) => t!("Message #%{channel}", channel = ch),
            _ => t!("Select a conversation"),
        }
    }

    /// The fields that stay write their hints again.
    pub(super) fn language_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hint = self.composer_hint();
        self.composer
            .update(cx, |s, cx| s.set_placeholder(hint, window, cx));
        self.search
            .update(cx, |s, cx| s.set_placeholder(t!("Search"), window, cx));
        window.refresh();
    }

    /// What a stranger's conversation has in place of the composer.
    fn render_request(&self, conv: ConvId, p: Pal) -> Div {
        let (from, text, refuse) = match conv {
            ConvId::Direct(id) => (
                id,
                t!(
                    "%{name} is not one of your contacts. Accept to answer, and to let them call you.",
                    name = self.name_of(&id)
                ),
                Command::RemoveContact(id),
            ),
            ConvId::Group(g) => {
                let by = self.groups.get(&g).map_or([0; 32], |g| g.by);
                let name = self.name_of(&by);
                let known = self.contacts.get(&by).is_some_and(|c| c.accepted);
                (
                    by,
                    match (known, self.privacy.groups) {
                        (true, Inviters::Ask) => {
                            t!("%{name} invites you to this group.", name = name)
                        }
                        (true, _) => t!(
                            "%{name} added you to many groups: accept this one to enter it.",
                            name = name
                        ),
                        (false, _) => t!(
                            "%{name}, who is not one of your contacts, invites you to this group.",
                            name = name
                        ),
                    },
                    Command::LeaveGroup(g),
                )
            }
        };
        let kept = self.history.get(&conv).map_or(0, Vec::len);
        let full = (kept >= HISTORY_OF_REQUEST).then(|| {
            let text = t!(
                "Only the last %{max} messages are kept until you accept.",
                max = HISTORY_OF_REQUEST
            );
            div().text_xs().text_color(p.muted_fg).child(text)
        });
        let answer = |b: Button, c: Command| b.on_click(self.sends(c));
        let text = v_flex().min_w_0().text_sm().text_color(p.fg).child(text);
        let links = self.visible.iter().any(|m| m.body.contains("://"));
        let links = links.then(|| {
            let text = t!("Links open once you accept.");
            div().text_xs().text_color(p.muted_fg).child(text)
        });
        let text = text.children(full).children(links);
        let answers = h_flex()
            .justify_end()
            .gap_2()
            .child(answer(
                Button::new("block").label(t!("Block")).ghost(),
                Command::Block(from),
            ))
            .child(answer(
                Button::new("refuse").label(t!("Refuse")).outline(),
                refuse,
            ))
            .child(answer(
                Button::new("accept").label(t!("Accept")).primary(),
                Command::Accept(conv),
            ));
        if self.narrow {
            v_flex()
                .flex_1()
                .min_w_0()
                .py_2()
                .gap_2()
                .child(text)
                .child(answers)
        } else {
            h_flex()
                .flex_1()
                .min_w_0()
                .py_2()
                .gap_2()
                .child(text.flex_1())
                .child(answers.flex_none())
        }
    }

    /// A contact we never heard of may take no requests: nothing tells us, so
    /// that they do not have to.
    fn render_unanswered(&self, conv: ConvId, p: Pal) -> Option<Div> {
        let ConvId::Direct(id) = conv else {
            return None;
        };
        let contact = self.contacts.get(&id).filter(|c| c.accepted)?;
        let mut messages = self.visible.iter();
        let heard = contact.announced_name.is_some() || messages.any(|m| !m.outgoing);
        (!heard).then(|| {
            let text = t!(
                "%{name} has not answered yet. If they take no requests, your messages do not \
                 reach them: ask them to add you too.",
                name = contact.name
            );
            h_flex()
                .gap_2()
                .items_start()
                .px_5()
                .pb_2()
                .child(icon(I::Info, 14., p.muted_fg))
                .child(small(text, p).flex_1().min_w_0())
        })
    }

    pub(super) fn render_conversation(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(conv) = self.current else {
            return self.render_welcome(p, cx).into_any_element();
        };
        let offline = !matches!(self.conn, ConnState::Connected { .. });
        let drop_bg = p.primary.opacity(0.06);
        // the pictures of the messages drawn from here on show at this turn
        self.next_turn(cx);
        v_flex()
            .id("conversation")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(p.bg)
            .drag_over::<gpui::ExternalPaths>(move |s, _, _, _| s.bg(drop_bg))
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    #[cfg(not(target_arch = "wasm32"))]
                    this.send_chosen(
                        sending::Chosen::Paths(paths.paths().to_vec()),
                        false,
                        window,
                        cx,
                    );
                    #[cfg(target_arch = "wasm32")]
                    let _ = (this, paths, window, cx);
                }),
            )
            .child(
                h_flex()
                    .h(scaled(56.))
                    .flex_none()
                    .px(px(if self.narrow { 12. } else { 20. }))
                    .border_b_1()
                    .border_color(p.border)
                    .child(self.render_header(conv, p, cx).flex_1()),
            )
            .when(offline, |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .px_5()
                        .py_1p5()
                        .bg(p.warning.opacity(0.12))
                        .border_b_1()
                        .border_color(p.border)
                        .text_xs()
                        .text_color(p.fg)
                        .child(icon(I::WifiOff, 13., p.warning))
                        .child(t!(
                            "Offline: your messages will be sent when you reconnect."
                        )),
                )
            })
            .when(self.visible.is_empty() && !self.is_request(conv), |d| {
                d.child(self.render_empty(conv, p))
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_messages(cx))
                    .vertical_scrollbar(&self.list),
            )
            .map(|d| self.mention_keys(d, cx))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.composing.is_some() {
                    this.stop_composing(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                if this.edit_last(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .children(self.render_left_out(conv, p))
            .children(self.render_unanswered(conv, p))
            .children(self.render_waits(conv, p))
            .children(self.render_composing(p, cx))
            .children(self.render_mentions(p, cx))
            .child(self.render_composer(conv, p, cx))
            .into_any_element()
    }

    fn render_messages(&self, cx: &mut Context<Self>) -> Div {
        let (all, width) = (self.list.clone(), self.list_width.clone());
        let messages = list(
            self.list.clone(),
            cx.processor(|this, ix: usize, _w, cx| this.render_message(ix, cx)),
        );
        div()
            .size_full()
            // at another width, the list forgets the heights of those it does
            // not draw: the scroll bar, drawn next, would jump
            .on_children_prepainted(move |bounds, _, _| {
                let now = bounds.first().map(|b| b.size.width);
                if width.replace(now) != now {
                    all.clone().with_uniform_item_height(MESSAGE_H);
                }
            })
            .child(messages.size_full().pb_3())
    }

    /// How much of a conversation was dropped, until the user has seen it.
    fn render_left_out(&self, conv: ConvId, p: Pal) -> Option<Div> {
        let count = match &conv {
            ConvId::Direct(id) => self.contacts.get(id)?.left_out,
            ConvId::Group(g) => self.groups.get(g)?.left_out,
        };
        let text = counted(
            "1 message or change was left out: too many came at once.",
            "%{count} messages or changes were left out: too many came at once.",
            count.into(),
        );
        (count > 0).then(|| {
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .px_4()
                .py_1()
                .text_xs()
                .text_color(p.muted_fg)
                .child(icon(I::Info, 13., p.muted_fg))
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    Button::new("left-out")
                        .icon(I::X)
                        .ghost()
                        .xsmall()
                        .tooltip(t!("Close"))
                        .on_click(self.sends(Command::LeftOutSeen(conv))),
                )
        })
    }

    /// In place of the messages, until there is one.
    fn render_empty(&self, conv: ConvId, p: Pal) -> Div {
        let (face, text) = match conv {
            ConvId::Direct(peer) => (
                self.face(&peer, 72.).into_any_element(),
                t!(
                    "This is the start of your conversation with %{name}.",
                    name = self.name_of(&peer)
                ),
            ),
            ConvId::Group(_) => (
                icon(I::Hash, 40., p.muted_fg).into_any_element(),
                t!(
                    "This is the start of #%{channel}.",
                    channel = self.channel.clone().unwrap_or_default()
                ),
            ),
        };
        v_flex()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .gap_4()
            .px_6()
            .child(face)
            .child(
                div()
                    .text_center()
                    .text_sm()
                    .text_color(p.muted_fg)
                    .child(text),
            )
    }

    /// The bar above the messages: who or where, and what can be done there.
    fn render_header(&self, conv: ConvId, p: Pal, cx: &mut Context<Self>) -> Div {
        let request = self.is_request(conv);
        let lifetime = self.lifetime_of(&conv);
        let lifetime = lifetime
            .map(|s| t!("messages disappear after %{time}", time = fmt_lifetime(s)).to_string());
        // under the name: who is there, then what they say
        let (face, title, about) = match conv {
            ConvId::Direct(peer) => {
                let there = status::presence_name(self.presence_of(&peer));
                let about = match request {
                    true => vec![Some(t!("Contact request").to_string())],
                    false => vec![
                        there.map(|t| t.to_string()),
                        self.status_of(&peer).map(str::to_string),
                        lifetime,
                    ],
                };
                let face = self.present_face(&peer, 36., p.bg, p);
                let face = self.person_beside("header-face", peer, face, cx);
                (face.into_any_element(), self.name_of(&peer), about)
            }
            ConvId::Group(g) => {
                let count = self.groups.get(&g).map_or(0, |g| self.online_in(g).len());
                let about = vec![
                    Some(self.conv_title(&conv)),
                    (count > 0).then(|| status::count_online(count).to_string()),
                    lifetime,
                ];
                let face = icon(I::Hash, 20., p.muted_fg).into_any_element();
                (face, self.channel.clone().unwrap_or_default(), about)
            }
        };
        let about: Vec<_> = about.into_iter().flatten().collect();
        let about = match about.is_empty() {
            true => t!("End-to-end encrypted").to_string(),
            false => about.join(" · "),
        };
        let typing = self.who_types(conv, self.channel.as_ref());
        let about = typing.unwrap_or(about);
        let faces = match conv {
            ConvId::Group(g) if !self.narrow => self.groups.get(&g),
            _ => None,
        };
        let faces = faces.map(|g| self.online_faces(g, p, cx));
        h_flex()
            .min_w_0()
            .gap_3()
            .when(self.narrow, |d| d.child(self.list_button(p, cx)))
            // the title starts where the text of the messages does
            .child(h_flex().flex_none().w(px(40.)).justify_center().child(face))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .line_height(scaled(20.))
                            .child(
                                div()
                                    .id("title")
                                    .pressable(Role::Button, title.clone(), p)
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .child(title)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.open_info(conv, window, cx)
                                        },
                                    )),
                            )
                            .child(match conv {
                                ConvId::Direct(peer) if self.is_verified(&peer) => {
                                    dialogs::verified_mark(14., p).into_any_element()
                                }
                                _ => div()
                                    .id("encrypted")
                                    .role(Role::Image)
                                    .aria_label(t!("End-to-end encrypted"))
                                    .flex_none()
                                    .child(icon(I::Lock, 12., p.muted_fg))
                                    .tooltip(|window, cx| {
                                        Tooltip::new(SharedString::from(t!("End-to-end encrypted")))
                                            .build(window, cx)
                                    })
                                    .into_any_element(),
                            }),
                    )
                    .child(small(about, p).truncate().line_height(scaled(16.))),
            )
            .children(faces)
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .when(!request && !self.narrow, |d| {
                        d.child(self.kept_button(p, cx))
                    })
                    .children(self.call_button(conv, request, p, cx))
                    .child(self.info_button(conv, p, cx))
                    .when(!request, |d| {
                        d.child(
                            Button::new("conversation-menu")
                                .icon(I::EllipsisVertical)
                                .quiet(p)
                                .tooltip(t!("More"))
                                .dropdown_menu_with_anchor(
                                    Anchor::TopRight,
                                    self.conversation_menu(conv, cx),
                                ),
                        )
                    }),
            )
    }

    /// Back to the conversations, in a narrow window.
    pub(super) fn list_button(&self, p: Pal, cx: &mut Context<Self>) -> Button {
        Button::new("conversations")
            .icon(I::ArrowLeft)
            .quiet(p)
            .tooltip(t!("Conversations"))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.list_again(window, cx)))
    }

    pub(super) fn list_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.listing = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Call them, or join the voice channel of the group.
    fn call_button(
        &self,
        conv: ConvId,
        request: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        match conv {
            // a bot takes no calls
            ConvId::Direct(peer) if self.is_bot(&conv, &peer) => None,
            ConvId::Direct(peer) => {
                let call = Button::new("call").icon(I::Phone);
                let call = match self.narrow {
                    true => call.quiet(p).tooltip(t!("Voice call")),
                    false => call.label(t!("Voice call")).outline(),
                };
                let with_them = self.call.as_ref().is_some_and(|c| c.conv == conv);
                Some(
                    call.disabled(request || with_them)
                        .on_click(self.enters(Command::StartCall(peer), cx)),
                )
            }
            ConvId::Group(g) => {
                let in_voice = self.call.as_ref().is_some_and(|c| c.conv == conv);
                let enter = self.joins_voice(g).filter(|_| !in_voice && !request);
                enter.map(|enter| {
                    let join = Button::new("join-voice").icon(I::Headphones);
                    let join = match self.narrow {
                        true => join.quiet(p).tooltip(t!("Join voice")),
                        false => join.label(t!("Join voice")).outline(),
                    };
                    join.on_click(self.enters(enter, cx))
                })
            }
        }
    }

    fn info_button(&self, conv: ConvId, p: Pal, cx: &mut Context<Self>) -> Button {
        let (id, icon, tip) = match conv {
            ConvId::Direct(_) => ("info", I::Info, t!("Details and verification")),
            ConvId::Group(_) => ("group-info", I::Users, t!("Members and settings")),
        };
        Button::new(id)
            .icon(icon)
            .quiet(p)
            .tooltip_with_action(tip, &ConversationInfo, Some("HearthApp"))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_info(conv, window, cx)
                }),
            )
    }

    pub(super) fn open_info(&mut self, conv: ConvId, window: &mut Window, cx: &mut Context<Self>) {
        let modal = match conv {
            ConvId::Direct(id) => Modal::ContactInfo(id),
            ConvId::Group(g) => Modal::GroupInfo(g, Picker::new(window, cx)),
        };
        self.open_modal(modal, window, cx);
    }

    /// The composer, or what takes its place: the length of the voice message
    /// being recorded, the answers to a stranger, or why we do not write.
    fn render_composer(&self, conv: ConvId, p: Pal, cx: &mut Context<Self>) -> Div {
        let row = h_flex()
            .items_center()
            .gap_1()
            .px(px(9.))
            .min_h(px(48.))
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.card);
        let row = if self.is_request(conv) {
            row.child(self.render_request(conv, p).pl_2())
        } else if !self.writes_in(conv) {
            row.pl_3()
                .gap_2()
                .child(icon(I::Lock, 14., p.muted_fg).flex_none())
                .child(note(t!("Only some members write in this channel."), p).flex_1())
        } else if let Some(r) = self.recording.filter(|r| r.conv == conv) {
            row.child(self.render_recorder(r.ms, p).pl_2())
        } else {
            let view = cx.entity();
            // nothing to send yet
            let empty = markup::shows_nothing(&self.composer.read(cx).value()) && !self.editing();
            let send = Button::new("send").icon(I::SendHorizontal);
            let send = match empty {
                true => send.quiet(p),
                false => send.primary(),
            };
            // beside the last line of a long message
            row.items_end()
                .py(px(9.))
                .child(
                    Button::new("attach")
                        .icon(I::Paperclip)
                        .quiet(p)
                        .tooltip(self.attach_tip())
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| this.attach(window, cx)),
                        ),
                )
                // what is written lines up with the messages
                .child(div().flex_1().min_w_0().ml(px(-4.)).my(px(-2.)).child(
                    Textarea::new(&self.composer).appearance(false).on_paste(
                        move |item, window, cx| {
                            view.update(cx, |this, cx| this.paste(item, window, cx))
                        },
                    ),
                ))
                .when(!self.narrow, |d| d.child(self.form_button(p, cx)))
                .child(self.emoji_button(cx))
                .child(self.record_button(conv, p))
                .child(
                    send.tooltip(t!("Send (Enter) · new line: Shift+Enter"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.send_composer(window, cx)
                        })),
                )
        };
        let pad = px(if self.narrow { 12. } else { 20. });
        div()
            .flex_none()
            .w_full()
            .max_w(px(COLUMN_W))
            .mx_auto()
            .px(pad)
            .pb(pad)
            .child(row)
    }
}
