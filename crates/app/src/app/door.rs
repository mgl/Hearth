//! A private relay: what shows in the place of the conversations while it
//! does not let us in, and who uses it, for those who run it.

use super::settings::card;
use super::*;

/// People shown in each part of the list: the others show as these leave it.
const SHOWN: usize = 100;

/// What we say of ourselves when we ask to join.
pub(super) struct Asking {
    name: Entity<InputState>,
    note: Entity<InputState>,
    _subs: [Subscription; 2],
}

impl ClosApp {
    pub(super) fn door_changed(
        &mut self,
        door: DoorView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = std::mem::replace(&mut self.door, door);
        match door.outside {
            Some(Outside::Unknown) if self.asking.is_none() => self.write_request(window, cx),
            Some(Outside::Unknown) => {}
            _ => self.asking = None,
        }
        if before.outside.is_some() && door.standing.is_some() {
            let text = t!("“%{relay}” let you in.", relay = self.relay_title());
            self.say_at_door(text, window, cx);
        }
        if door.standing != Some(Standing::Operator) {
            self.members.clear();
        } else if door.waiting != before.waiting || before.standing != door.standing {
            self.client.send(Command::ListMembers);
            // once for all those who come before we answer
            if before.waiting == 0 && door.waiting > 0 {
                let text = t!(
                    "Someone asks to join “%{relay}”: answer in the settings.",
                    relay = self.relay_title()
                );
                self.say_at_door(text, window, cx);
            }
        }
    }

    /// In the window, or from the system when nobody looks at it.
    fn say_at_door(
        &mut self,
        text: Cow<'static, str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.start.shown || !window.is_window_active() {
            let title = self.relay_title();
            self.notices.show(About::App, title, text, cx);
        } else {
            window.push_notification(Notification::info(text), cx);
        }
    }

    fn write_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = Some(self.display_name.clone());
        let name = Self::text_input(t!("Your name"), name, window, cx);
        let who = t!("For example: Zoé, from the chess club");
        let note = Self::text_input(who, None, window, cx);
        let subs = [&name, &note].map(|input| {
            cx.subscribe_in(input, window, |this, _, e, window, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.send_request(window, cx);
                }
            })
        });
        self.asking = Some(Asking {
            name,
            note,
            _subs: subs,
        });
    }

    /// The name was chosen after the relay said that it is private.
    pub(super) fn name_known_at_door(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(a) = self
            .asking
            .as_ref()
            .filter(|a| typed(&a.name, cx).is_empty())
        {
            let name = self.display_name.clone();
            a.name.update(cx, |s, cx| s.set_value(name, window, cx));
        }
    }

    fn send_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = &self.asking else { return };
        let (name, note) = (typed(&a.name, cx), typed(&a.note, cx));
        if !fits(&name, MAX_ASKER_NAME, window, cx) || !fits(&note, MAX_ASKER_NOTE, window, cx) {
            return;
        }
        self.client.send(Command::AskToJoin { name, note });
    }

    /// How we stand, in the place of the state of the connection.
    pub(super) fn outside_status(&self) -> Option<Cow<'static, str>> {
        Some(match self.door.outside? {
            Outside::Waiting => t!("Waiting to be let in"),
            Outside::Refused => t!("Not let in"),
            Outside::Unknown | Outside::Crowded => t!("Private relay"),
        })
    }

    /// This device, as the relay knows it.
    fn own_id(&self) -> IdentityKey {
        let this = self.own_devices.iter().find(|d| d.this);
        this.map_or(self.me, |d| d.key)
    }

    fn own_code(&self) -> String {
        short_code(&self.own_id())
    }

    /// In the place of the conversations.
    pub(super) fn render_door(
        &self,
        state: Outside,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let relay = self.relay_title();
        let (what, title, text) = match state {
            Outside::Unknown => (
                I::Lock,
                t!("“%{relay}” is a private relay", relay = relay),
                t!(
                    "Whoever runs it chooses who can use it. Say who you are: they see what you \
                     write here, and nothing else of you."
                ),
            ),
            Outside::Waiting => (
                I::Clock,
                t!("Your request is sent"),
                t!(
                    "Whoever runs “%{relay}” has to answer it. You can close Clos: you are let \
                     in as soon as they accept.",
                    relay = relay
                ),
            ),
            Outside::Refused => (
                I::Ban,
                t!("“%{relay}” does not let you in", relay = relay),
                t!(
                    "Whoever runs it refused your request, or removed you. What you have on this \
                     device stays. If you think it is a mistake, talk to them, or use another \
                     relay."
                ),
            ),
            Outside::Crowded => (
                I::Clock,
                t!("“%{relay}” takes no requests now", relay = relay),
                t!(
                    "It is a private relay, and too many people wait for an answer. Clos tries \
                     again by itself."
                ),
            ),
        };
        let form = self.asking.as_ref().filter(|_| state == Outside::Unknown);
        let form = form.map(|a| {
            let send = Button::new("ask-to-join")
                .label(t!("Ask to join"))
                .primary()
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.send_request(window, cx)),
                );
            v_flex()
                .gap_4()
                .child(entry(t!("Your name"), Input::new(&a.name), p))
                .child(entry(t!("How they know you"), Input::new(&a.note), p))
                .child(h_flex().child(send))
        });
        let code = matches!(state, Outside::Unknown | Outside::Waiting).then(|| {
            let help = t!("Tell it to whoever runs the relay, to be sure that it is you.");
            field(
                t!("Your code"),
                v_flex()
                    .gap_1()
                    .child(mono_box(self.own_code(), p))
                    .child(small(help, p)),
                p,
            )
        });
        let join = (self.is_new() && state != Outside::Refused).then(|| {
            let join = Button::new("join-at-door")
                .icon(I::KeyRound)
                .label(t!("Link to my other device"))
                .outline()
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.open_join(window, cx)),
                );
            let title = t!("Already in with another device?");
            field(title, h_flex().child(join), p)
        });
        v_flex()
            .id("door")
            .size_full()
            .bg(p.bg)
            .items_center()
            .overflow_y_scroll()
            .p(px(if self.narrow { 16. } else { 32. }))
            .when(self.narrow, |d| {
                d.child(h_flex().flex_none().w_full().child(self.list_button(p, cx)))
            })
            .child(
                v_flex()
                    .flex_none()
                    .my_auto()
                    .w_full()
                    .max_w(px(480.))
                    .gap_5()
                    .child(
                        h_flex()
                            .size(px(44.))
                            .rounded(px(12.))
                            .bg(p.muted)
                            .justify_center()
                            .child(icon(what, 22., p.fg)),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg)
                                    .child(title),
                            )
                            .child(div().text_sm().text_color(p.muted_fg).child(text)),
                    )
                    .children(form)
                    .children(code)
                    .children(join),
            )
    }

    /// Above an open conversation, while the relay does not let us in.
    pub(super) fn door_strip(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let status = self.outside_status()?;
        let more = Button::new("door-more")
            .label(t!("Details"))
            .link()
            .xsmall()
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.select(None, None, window, cx)),
            );
        let text = format!("{status} · {}", self.relay_title());
        Some(
            h_flex()
                .flex_none()
                .w_full()
                .gap_2()
                .px_5()
                .py_1p5()
                .bg(p.warning.opacity(0.12))
                .border_b_1()
                .border_color(p.border)
                .text_xs()
                .text_color(p.fg)
                .child(icon(I::Lock, 13., p.warning).flex_none())
                .child(div().flex_1().min_w_0().child(said(text)))
                .child(more),
        )
    }

    // ---- For those who run it ----

    pub(super) fn runs_relay(&self) -> bool {
        self.door.standing == Some(Standing::Operator)
    }

    pub(super) fn members_part(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let of = |standings: &[Standing]| {
            let mut some: Vec<_> = self.members.iter().collect();
            some.retain(|m| standings.contains(&m.standing));
            some
        };
        let mut waiting = of(&[Standing::Waiting]);
        waiting.sort_by_key(|m| m.since);
        let mut inside = of(&[Standing::Member, Standing::Operator]);
        inside.sort_by_key(|m| (m.standing != Standing::Operator, m.name.to_lowercase()));
        let mut refused = of(&[Standing::Refused]);
        refused.sort_by_key(|m| m.name.to_lowercase());
        let all = (waiting.len() > 1).then(|| {
            Button::new("refuse-all")
                .label(t!("Refuse all"))
                .outline()
                .small()
                .on_click(self.sends(Command::RefuseAll))
        });
        let none = waiting.is_empty().then(|| {
            let none = t!(
                "Nobody waits for an answer. People ask from their app, once they have \
                           the address of the relay."
            );
            card([small(none, p)], p)
        });
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .child(section_title(t!("Requests"), p).flex_1())
                    .children(all),
            )
            .children(none)
            .children(self.people(&waiting, p, cx))
            .child(section_title(t!("Members"), p))
            .children(self.people(&inside, p, cx))
            .when(!refused.is_empty(), |d| {
                d.child(section_title(t!("Refused or removed"), p))
                    .children(self.people(&refused, p, cx))
                    .child(small(t!("They can ask again after 30 days."), p))
            })
    }

    fn people(&self, some: &[&MemberInfo], p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let more = some.len().saturating_sub(SHOWN);
        let more = (more > 0).then(|| {
            let text = counted("and 1 other", "and %{count} others", more as u64);
            small(text, p).into_any_element()
        });
        let rows = some.iter().take(SHOWN);
        let rows = rows.map(|m| self.member_row(m, p, cx).into_any_element());
        let rows: Vec<_> = rows.chain(more).collect();
        (!rows.is_empty()).then(|| card(rows, p))
    }

    fn member_row(&self, m: &MemberInfo, p: Pal, _: &mut Context<Self>) -> Div {
        let code = short_code(&m.id);
        let id = |what: &str| ElementId::Name(format!("{what}-{}", hex(&m.id)).into());
        let button = |what: &str, label: Cow<'static, str>, decision| {
            let decide = self.sends(Command::Decide {
                who: m.id,
                what: decision,
            });
            Button::new(id(what))
                .label(label)
                .small()
                .on_click(move |e, window, cx| {
                    // the second of two clicks would fall on the next person
                    if e.click_count() < 2 {
                        decide(e, window, cx)
                    }
                })
        };
        // asked with any of our devices
        let ours = self.own_devices.iter().any(|d| d.key == m.id);
        // by the identity: the code is what people compare, not the app
        let own = ours || m.id == self.own_id();
        let buttons = match m.standing {
            _ if own => vec![],
            Standing::Waiting => vec![
                button("refuse", t!("Refuse"), Decision::Refuse).outline(),
                button("accept", t!("Accept"), Decision::Accept).primary(),
            ],
            Standing::Member => vec![
                button(
                    "operator",
                    t!("Let them answer requests"),
                    Decision::Operator,
                )
                .ghost(),
                button("remove", t!("Remove"), Decision::Refuse).outline(),
            ],
            Standing::Operator => vec![
                button("member", t!("Member only"), Decision::Accept).ghost(),
                button("remove", t!("Remove"), Decision::Refuse).outline(),
            ],
            Standing::Refused => vec![button("accept", t!("Let in"), Decision::Accept).outline()],
        };
        // those who were there before the relay was private gave no name
        let name = match (own, m.name.is_empty()) {
            (true, _) => t!("You").to_string(),
            (_, true) => t!("There before the relay was private").to_string(),
            _ => m.name.clone(),
        };
        let mut about = vec![code.clone()];
        if m.standing == Standing::Operator {
            about.push(t!("answers requests").into());
        }
        if m.standing == Standing::Waiting {
            about.push(fmt_when(m.since));
        }
        if m.devices > 0 {
            let devices = u64::from(m.devices) + 1;
            about.push(counted("1 device", "%{count} devices", devices).into());
        }
        h_flex()
            .flex_wrap()
            .gap_3()
            .child(avatar(&name, 28.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(160.))
                    .text_sm()
                    .child(div().text_color(p.fg).truncate().child(said(name)))
                    .when(!m.note.is_empty(), |d| {
                        d.child(div().text_color(p.fg).child(said(m.note.clone())))
                    })
                    .child(small(about.join(" · "), p)),
            )
            .child(h_flex().flex_none().gap_2().children(buttons))
    }
}
