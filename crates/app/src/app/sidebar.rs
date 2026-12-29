//! The sidebar: requests, direct messages, groups with their channels, and
//! our own state.

use super::*;
use gpui_component::menu::ContextMenuExt;

pub(super) const SIDEBAR_W: f32 = 288.;
/// Height of a row with a face, for one line of text or two.
const FACE_ROW: f32 = 44.;

impl HearthApp {
    pub(super) fn render_sidebar(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        v_flex()
            .size_full()
            .bg(p.side)
            .border_r_1()
            .border_color(p.side_border)
            .child(match self.titled {
                true => div().h_3(),
                false => h_flex()
                    .h(px(56.))
                    .flex_none()
                    .px_4()
                    .gap_2()
                    .child(gpui::img(crate::assets::LOGO).size(px(24.)))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.side_fg)
                            .child("Hearth"),
                    ),
            })
            .child(self.render_search(cx))
            .child(
                v_flex()
                    .id("nav")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_2()
                    .map(|d| match self.render_found(p, cx) {
                        Some(found) => d.child(found),
                        None => d
                            .children(self.render_requests(p, cx))
                            .child(self.render_dm_section(p, cx))
                            .child(self.render_group_section(p, cx)),
                    }),
            )
            .children(self.call.as_ref().map(|c| self.render_call_panel(c, p, cx)))
            .child(self.render_user_panel(p, cx))
    }

    /// Strangers who wrote, and the groups they invite us to.
    fn render_requests(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let people = self.contacts.values().filter(|c| !c.accepted);
        let groups = self.groups.values().filter(|g| !g.accepted);
        let mut rows = people
            .map(|c| (ConvId::Direct(c.id), c.name.clone(), None, c.unread))
            .chain(groups.map(|g| {
                let channel = g.channels.first().cloned();
                (ConvId::Group(g.id), g.name.clone(), channel, g.unread)
            }))
            .peekable();
        rows.peek()?;
        Some(
            v_flex()
                .child(section(t!("Requests"), p))
                .children(rows.map(|(conv, name, channel, unread)| {
                    let id = match conv {
                        ConvId::Direct(id) => hex(&id),
                        ConvId::Group(id) => hex(&id),
                    };
                    nav_row(
                        ElementId::Name(format!("r-{id}").into()),
                        self.current == Some(conv),
                        p,
                    )
                    .h(px(FACE_ROW))
                    .gap_3()
                    .child(match conv {
                        ConvId::Direct(id) => self.face(&id, 32.).into_any_element(),
                        ConvId::Group(g) => self.group_face(&g, 32., p),
                    })
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when(unread > 0, |d| d.child(count_pill(unread, p)))
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.select(Some(conv), channel.clone(), window, cx);
                        },
                    ))
                })),
        )
    }

    fn render_dm_section(&self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let accepted = self.contacts.values().filter(|c| c.accepted);
        let mut contacts: Vec<&ContactView> = accepted.collect();
        let last = |c: &ContactView| {
            self.history
                .get(&ConvId::Direct(c.id))
                .and_then(|h| h.last())
                .map(|m| m.ts)
                .unwrap_or(0)
        };
        contacts.sort_by(|a, b| {
            (b.pinned, last(b))
                .cmp(&(a.pinned, last(a)))
                .then_with(|| a.name.cmp(&b.name))
        });
        let current = self.current;
        v_flex()
            .child(
                section(t!("Direct messages"), p).child(
                    Button::new("add-contact")
                        .icon(I::Plus)
                        .quiet(p)
                        .small()
                        .tooltip_with_action(t!("Add contact"), &AddContact, Some("HearthApp"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_add_contact(None, window, cx)
                        })),
                ),
            )
            .when(contacts.is_empty(), |d| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_sm()
                        .text_color(p.muted_fg)
                        .child(t!("No contacts yet.")),
                )
            })
            .children(contacts.into_iter().map(|c| {
                let id = c.id;
                let selected = current == Some(ConvId::Direct(id));
                let around = if selected { p.side_active } else { p.side };
                nav_row(
                    ElementId::Name(format!("c-{}", hex(&id)).into()),
                    selected,
                    p,
                )
                .h(px(FACE_ROW))
                .gap_3()
                .child(self.present_face(&id, 32., around, p))
                .child(status::two_lines(
                    div()
                        .when(c.unread > 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(c.name.clone()),
                    c.status.as_ref().map(|s| s.text.clone()),
                    p,
                ))
                .when(c.pinned, |d| d.child(icon(I::Pin, 14., p.muted_fg)))
                .when(c.muted, |d| d.child(icon(I::BellOff, 14., p.muted_fg)))
                .when(c.unread > 0, |d| d.child(count_pill(c.unread, p)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.select(Some(ConvId::Direct(id)), None, window, cx);
                }))
                .context_menu(self.conversation_menu(ConvId::Direct(id), cx))
            }))
    }

    fn render_group_section(&self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let accepted = self.groups.values().filter(|g| g.accepted);
        let mut groups: Vec<&GroupView> = accepted.collect();
        groups.sort_by_key(|g| !g.pinned);
        let mut col = v_flex().child(
            section(t!("Groups"), p).child(
                Button::new("add-group")
                    .icon(I::Plus)
                    .quiet(p)
                    .small()
                    .tooltip_with_action(t!("New group"), &NewGroup, Some("HearthApp"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_new_group(window, cx)
                    })),
            ),
        );
        if groups.is_empty() {
            col = col.child(
                div()
                    .px_2()
                    .py_1()
                    .text_sm()
                    .text_color(p.muted_fg)
                    .child(t!("No groups.")),
            );
        }
        for g in groups {
            col = col.child(self.render_group(g, p, cx));
        }
        col
    }

    fn render_group(&self, group: &GroupView, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let g = group.id;
        let open = !self.collapsed.contains(&g);
        let hover = p.side_active.opacity(0.6);
        let online = self.online_in(group).len();
        v_flex()
            .child(
                h_flex()
                    .id(ElementId::Name(format!("g-{}", hex(&g)).into()))
                    .gap_1p5()
                    .px_2()
                    .h(px(36.))
                    .rounded(p.radius)
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.side_fg)
                    .hover(move |s| s.bg(hover))
                    .child(icon(
                        if open {
                            I::ChevronDown
                        } else {
                            I::ChevronRight
                        },
                        14.,
                        p.muted_fg,
                    ))
                    .when(group.picture.is_some(), |d| {
                        d.child(self.group_face(&g, 20., p))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(group.name.clone()),
                    )
                    .when(online > 0, |d| {
                        let count = small(online.to_string(), p);
                        d.child(h_flex().gap_1().child(dot(p.success, 7.)).child(count))
                    })
                    .when(group.pinned, |d| d.child(icon(I::Pin, 14., p.muted_fg)))
                    .when(group.muted, |d| d.child(icon(I::BellOff, 14., p.muted_fg)))
                    .when(!open && group.unread > 0, |d| {
                        d.child(count_pill(group.unread, p))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if !this.collapsed.remove(&g) {
                            this.collapsed.insert(g);
                        }
                        cx.notify();
                    }))
                    .context_menu(self.conversation_menu(ConvId::Group(g), cx)),
            )
            .when(open, |d| d.child(self.render_channels(group, p, cx)))
    }

    /// The channels of a group, its voice channel, and who is in it.
    fn render_channels(&self, group: &GroupView, p: Pal, cx: &mut Context<Self>) -> Div {
        let g = group.id;
        let in_voice = self
            .call
            .as_ref()
            .is_some_and(|c| c.conv == ConvId::Group(g));
        let current_channel = (self.current == Some(ConvId::Group(g)))
            .then(|| self.channel.clone())
            .flatten();
        v_flex()
            .pl_3()
            .children(group.channels.iter().enumerate().map(|(i, ch)| {
                let selected = current_channel.as_ref() == Some(ch);
                let ch2 = ch.clone();
                nav_row(
                    ElementId::Name(format!("ch-{}-{i}", hex(&g)).into()),
                    selected,
                    p,
                )
                .h(px(34.))
                .child(icon(I::Hash, 16., p.muted_fg))
                .child(div().flex_1().min_w_0().truncate().child(ch.clone()))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.select(Some(ConvId::Group(g)), Some(ch2.clone()), window, cx);
                }))
            }))
            .child(
                nav_row(
                    ElementId::Name(format!("v-{}", hex(&g)).into()),
                    in_voice,
                    p,
                )
                .h(px(34.))
                .child(icon(
                    I::AudioLines,
                    16.,
                    if group.voice.is_empty() {
                        p.muted_fg
                    } else {
                        p.success
                    },
                ))
                .child(div().flex_1().child(t!("Voice")))
                .when(!group.voice.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(p.muted_fg)
                            .child(group.voice.len().to_string()),
                    )
                })
                .on_click(self.sends(Command::JoinVoice(g))),
            )
            .children(group.voice.iter().map(|m| {
                let speaking = self.level_of(m) > SPEAKING;
                let name = self.name_of(m);
                let hover = p.side_active.opacity(0.6);
                let who = h_flex()
                    .gap_2()
                    // the face lines up with the names of the channels
                    .pl(px(30.))
                    .h(px(30.))
                    .child(self.voice_face(m, 22., speaking, p))
                    .child(div().min_w_0().truncate().child(name));
                self.person(format!("in-voice-{}-{}", hex(&g), hex(m)), *m, who, cx)
                    .rounded(p.radius)
                    .hover(move |s| s.bg(hover))
                    .text_sm()
                    .text_color(if speaking { p.side_fg } else { p.muted_fg })
            }))
    }

    /// How the connection is, and its color.
    pub(super) fn status(&self, p: Pal) -> (Hsla, String) {
        match &self.conn {
            _ if self.removed => (p.danger, t!("Offline · removed").into()),
            ConnState::Connected { rtt_ms, tcp: false } => {
                (p.success, t!("Online · %{ms} ms", ms = rtt_ms).into())
            }
            // UDP blocked: it works, but say why calls may lag
            ConnState::Connected { rtt_ms, tcp: true } => {
                (p.success, t!("Online · %{ms} ms · TCP", ms = rtt_ms).into())
            }
            ConnState::Connecting { .. } if self.relay.is_none() => {
                (p.warning, t!("No relay set").into())
            }
            ConnState::Connecting { .. } => (p.warning, t!("Connecting…").into()),
            ConnState::Offline { retry_in_ms, .. } => (
                p.danger,
                match retry_in_ms {
                    Some(ms) => t!("Offline · retrying in %{n} s", n = ms.div_ceil(1000)).into(),
                    None => t!("In use on another device").into(),
                },
            ),
        }
    }

    /// Try again now, while offline.
    pub(super) fn reconnect_button(&self, p: Pal, cx: &mut Context<Self>) -> Option<Button> {
        let offline = matches!(self.conn, ConnState::Offline { .. }) && !self.removed;
        offline.then(|| {
            Button::new("reconnect")
                .icon(I::RefreshCw)
                .quiet(p)
                .tooltip(t!("Reconnect"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.client.reconnect_now()))
        })
    }

    fn render_user_panel(&self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let (color, status) = self.status(p);
        let speaking = self.level_of(&self.me) > SPEAKING;
        let face = self.face(&self.me, 32.);
        let face = status::marked(face, 32., p.card, |width| Some(dot(color, width)));
        let face = voice_ring(face, speaking, p);
        let about = self.own_state().unwrap_or(status);
        let me = self.status_button(face, about, p, cx);
        h_flex()
            .h(px(64.))
            .flex_none()
            .bg(p.card)
            // the face lines up with those above
            .pl_2()
            .pr(px(10.))
            .gap_1()
            .border_t_1()
            .border_color(p.side_border)
            .child(div().flex_1().min_w_0().child(me))
            .children(self.reconnect_button(p, cx))
            .child(
                Button::new("do-not-disturb")
                    .icon(if self.alerts.do_not_disturb {
                        I::BellOff
                    } else {
                        I::Bell
                    })
                    .quiet(p)
                    .tooltip(if self.alerts.do_not_disturb {
                        t!("Do not disturb is on: no notifications, calls do not ring")
                    } else {
                        t!("Do not disturb")
                    })
                    .on_click(self.sends(Command::SetAlerts(AlertSettings {
                        do_not_disturb: !self.alerts.do_not_disturb,
                        ..self.alerts
                    }))),
            )
            .child(
                Button::new("copy-id")
                    .icon(I::Copy)
                    .quiet(p)
                    .tooltip(t!("Copy my invite link"))
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.copy_invite(window, cx)
                        }),
                    ),
            )
            .child(
                Button::new("settings")
                    .icon(I::Settings)
                    .quiet(p)
                    .tooltip_with_action(t!("Settings"), &OpenSettings, Some("HearthApp"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_settings(window, cx)
                    })),
            )
    }
}
