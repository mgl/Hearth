//! The open conversation: which one, its header, its messages and the
//! composer.

use super::*;

impl HearthApp {
    pub(super) fn remeasure(&mut self, id: MsgId) {
        if let Some(ix) = self.visible.iter().rposition(|m| m.id == id) {
            self.list.remeasure_items(ix..ix + 1);
        }
    }

    fn is_muted(&self, conv: &ConvId) -> bool {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p).is_some_and(|c| c.muted),
            ConvId::Group(g) => self.groups.get(g).is_some_and(|g| g.muted),
        }
    }

    fn mute_button(&self, conv: ConvId) -> Button {
        let muted = self.is_muted(&conv);
        let (icon, tip) = match muted {
            false => (I::Bell, "Mute this conversation"),
            true => (I::BellOff, "Unmute this conversation"),
        };
        Button::new("mute-conv")
            .icon(icon)
            .ghost()
            .tooltip(tip)
            .on_click(self.sends(Command::MuteConv {
                conv,
                muted: !muted,
            }))
    }

    fn is_pinned(&self, conv: &ConvId) -> bool {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p).is_some_and(|c| c.pinned),
            ConvId::Group(g) => self.groups.get(g).is_some_and(|g| g.pinned),
        }
    }

    fn pin_button(&self, conv: ConvId) -> Button {
        let pinned = self.is_pinned(&conv);
        let (icon, tip) = match pinned {
            false => (I::Pin, "Keep this conversation first"),
            true => (I::PinOff, "Unpin this conversation"),
        };
        Button::new("pin-conv")
            .icon(icon)
            .ghost()
            .tooltip(tip)
            .on_click(self.sends(Command::PinConv {
                conv,
                pinned: !pinned,
            }))
    }

    pub(super) fn lifetime_of(&self, conv: &ConvId) -> Option<u32> {
        match conv {
            ConvId::Direct(p) => self.contacts.get(p)?.lifetime,
            ConvId::Group(g) => self.groups.get(g)?.lifetime,
        }
    }

    /// What the header says of a conversation under its name.
    fn secrecy(&self, conv: &ConvId, start: String) -> String {
        match self.lifetime_of(conv) {
            Some(s) => format!("{start} · messages disappear after {}", fmt_lifetime(s)),
            None => start,
        }
    }

    pub(super) fn open_messages(&self) -> Vec<MessageView> {
        let all = self.current.and_then(|c| self.history.get(&c));
        let here = |m: &&MessageView| m.channel.is_none() || m.channel == self.channel;
        all.into_iter().flatten().filter(here).cloned().collect()
    }

    pub(super) fn rebuild_visible(&mut self) {
        self.visible = self.open_messages();
        self.list.reset(self.visible.len());
        self.list.scroll_to_end();
    }

    pub(super) fn select(
        &mut self,
        conv: Option<ConvId>,
        channel: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_draft((conv, &channel), window, cx);
        self.current = conv;
        self.channel = channel;
        self.marked = None;
        if let Some(ConvId::Group(g)) = conv {
            self.collapsed.remove(&g);
        }
        self.rebuild_visible();
        if self.visible.is_empty() {
            self.load_older();
        }
        let placeholder = match (&conv, &self.channel) {
            (Some(ConvId::Direct(p)), _) => format!("Message {}", self.name_of(p)),
            (Some(ConvId::Group(_)), Some(ch)) => format!("Message #{ch}"),
            _ => "Select a conversation".into(),
        };
        let writable = conv.is_some_and(|c| !self.is_request(c));
        self.composer.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
            if writable {
                s.focus(window, cx);
            }
        });
        if !writable {
            window.focus(&self.focus, cx);
        }
        if conv.is_some() {
            tracing::debug!("ui: conversation open");
            self.mark_read(window, cx);
        }
        cx.notify();
    }

    /// What a stranger's conversation has in place of the composer.
    fn render_request(&self, conv: ConvId, p: Pal) -> Div {
        let (from, text, refuse) = match conv {
            ConvId::Direct(id) => (
                id,
                format!(
                    "{} is not one of your contacts. Accept to answer, and to let them call you.",
                    self.name_of(&id)
                ),
                Command::RemoveContact(id),
            ),
            ConvId::Group(g) => {
                let by = self.groups.get(&g).map_or([0; 32], |g| g.by);
                (
                    by,
                    format!(
                        "{}, who is not one of your contacts, invites you to this group.",
                        self.name_of(&by)
                    ),
                    Command::LeaveGroup(g),
                )
            }
        };
        let answer = |b: Button, c: Command| b.small().on_click(self.sends(c));
        h_flex()
            .flex_1()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(p.fg)
                    .child(text),
            )
            .child(answer(
                Button::new("block").label("Block").ghost(),
                Command::Block(from),
            ))
            .child(answer(
                Button::new("refuse").label("Refuse").outline(),
                refuse,
            ))
            .child(answer(
                Button::new("accept").label("Accept").primary(),
                Command::Accept(conv),
            ))
    }

    pub(super) fn render_conversation(&self, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(conv) = self.current else {
            return self.render_welcome(p, cx).into_any_element();
        };
        let offline = !matches!(self.conn, ConnState::Connected { .. });
        let drop_bg = p.primary.opacity(0.06);
        v_flex()
            .id("conversation")
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(p.bg)
            .drag_over::<gpui::ExternalPaths>(move |s, _, _, _| s.bg(drop_bg))
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    #[cfg(not(target_arch = "wasm32"))]
                    this.send_paths(paths.paths().to_vec(), window, cx);
                    #[cfg(target_arch = "wasm32")]
                    let _ = (this, paths, window, cx);
                }),
            )
            .child(
                h_flex()
                    .h(px(56.))
                    .flex_none()
                    .px_5()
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
                        .child("Offline: your messages will be sent when you reconnect."),
                )
            })
            .child(
                list(
                    self.list.clone(),
                    cx.processor(|this, ix: usize, _w, cx| this.render_message(ix, cx)),
                )
                .flex_1()
                .w_full()
                .pb_3(),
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
            .children(self.render_composing(p, cx))
            .children(self.render_mentions(p, cx))
            .child(self.render_composer(conv, p, cx))
            .into_any_element()
    }

    /// The bar above the messages: who or where, and what can be done there.
    fn render_header(&self, conv: ConvId, p: Pal, cx: &mut Context<Self>) -> Div {
        let request = self.is_request(conv);
        let (face, title, about) = match conv {
            ConvId::Direct(peer) => (
                self.face(&peer, 28.).into_any_element(),
                self.name_of(&peer),
                match request {
                    true => "Contact request".to_string(),
                    false => self.secrecy(&conv, "End-to-end encrypted".into()),
                },
            ),
            ConvId::Group(_) => (
                icon(I::Hash, 20., p.muted_fg).into_any_element(),
                self.channel.clone().unwrap_or_default(),
                self.secrecy(
                    &conv,
                    format!("{} · end-to-end encrypted", self.conv_title(&conv)),
                ),
            ),
        };
        h_flex()
            .gap_3()
            .child(face)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(p.muted_fg)
                            .child(icon(I::Lock, 11., p.muted_fg))
                            .child(about),
                    ),
            )
            .children(self.call_button(conv, request))
            .when(!request, |d| {
                d.child(self.pin_button(conv)).child(self.mute_button(conv))
            })
            .child(self.info_button(conv, cx))
    }

    /// Call them, or join the voice channel of the group.
    fn call_button(&self, conv: ConvId, request: bool) -> Option<Button> {
        let busy = self.call.is_some();
        match conv {
            ConvId::Direct(peer) => Some(
                Button::new("call")
                    .icon(I::Phone)
                    .ghost()
                    .tooltip("Voice call")
                    .disabled(request || busy)
                    .on_click(self.sends(Command::StartCall(peer))),
            ),
            ConvId::Group(g) => {
                let in_voice = self.call.as_ref().is_some_and(|c| c.conv == conv);
                (!in_voice && !request).then(|| {
                    Button::new("join-voice")
                        .icon(I::Headphones)
                        .label("Join voice")
                        .ghost()
                        .small()
                        .disabled(busy)
                        .on_click(self.sends(Command::JoinVoice(g)))
                })
            }
        }
    }

    fn info_button(&self, conv: ConvId, cx: &mut Context<Self>) -> Button {
        let (id, icon, tip) = match conv {
            ConvId::Direct(_) => ("info", I::Info, "Details and verification"),
            ConvId::Group(_) => ("group-info", I::Users, "Members and settings"),
        };
        Button::new(id)
            .icon(icon)
            .ghost()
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
            ConvId::Group(g) => Modal::GroupInfo(g),
        };
        self.open_modal(modal, window, cx);
    }

    /// The composer, or what takes its place: the length of the voice message
    /// being recorded, or the answers to a stranger.
    fn render_composer(&self, conv: ConvId, p: Pal, cx: &mut Context<Self>) -> Div {
        let row = h_flex()
            .items_center()
            .gap_2()
            .pl_3()
            .pr_2()
            .py_1()
            .min_h(px(48.))
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.bg)
            .shadow_sm();
        let row = if self.is_request(conv) {
            row.child(self.render_request(conv, p))
        } else if let Some(r) = self.recording.filter(|r| r.conv == conv) {
            row.child(self.render_recorder(r.ms, p))
        } else {
            let view = cx.entity();
            row.child(
                Button::new("attach")
                    .icon(I::Paperclip)
                    .ghost()
                    .small()
                    .tooltip(self.attach_tip())
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.attach(window, cx)),
                    ),
            )
            .child(div().flex_1().min_w_0().py_0p5().child(
                Textarea::new(&self.composer).appearance(false).on_paste(
                    move |item, window, cx| {
                        view.update(cx, |this, cx| this.paste(item, window, cx))
                    },
                ),
            ))
            .child(self.emoji_button(cx))
            .child(self.record_button(conv))
            .child(
                Button::new("send")
                    .icon(I::SendHorizontal)
                    .primary()
                    .small()
                    .tooltip("Send (Enter) · new line: Shift+Enter")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.send_composer(window, cx)
                    })),
            )
        };
        div().flex_none().px_5().pb_5().child(row)
    }
}
