//! Calls: the one that rings, and the controls of the one in progress.

use super::*;
use gpui_component::button::ButtonVariant;
use gpui_component::slider::{Slider, SliderEvent};

pub(super) const SPEAKING: f32 = 0.08;

/// How good the link is; the details under the pointer.
fn render_quality(q: CallQuality, p: Pal) -> Stateful<Div> {
    let (signal, color, label) = match q.grade() {
        QualityGrade::Good => (I::SignalHigh, p.success, t!("Good quality")),
        QualityGrade::Fair => (I::SignalMedium, p.warning, t!("Fair quality")),
        QualityGrade::Poor => (I::SignalLow, p.danger, t!("Poor quality")),
    };
    div()
        .id("call-quality")
        .role(Role::Image)
        .aria_label(label.clone())
        .child(icon(signal, 14., color))
        .tooltip(move |window, cx| {
            let lines = quality_details(&q, &label);
            Tooltip::element(move |_, _| v_flex().gap_0p5().children(lines.clone()))
                .build(window, cx)
        })
}

/// Tooltip of the call quality indicator.
fn quality_details(q: &CallQuality, label: &str) -> Vec<SharedString> {
    let mut lines = vec![
        label.to_string().into(),
        t!(
            "Sending: %{rate} kb/s, %{ms} ms packets",
            rate = q.bitrate / 1000,
            ms = q.packet_ms
        )
        .into(),
    ];
    if let Some(rtt) = q.rtt_ms {
        lines.push(t!("Round trip: %{ms} ms", ms = rtt).into());
    }
    let loss = t!(
        "Received loss: %{loss} %, concealed audio: %{concealed} %",
        loss = q.loss_pct,
        concealed = q.concealed_pct
    );
    lines.push(loss.into());
    if q.downlink_queue_ms >= 50 {
        let late = q.downlink_queue_ms;
        lines.push(t!("Congested downlink: %{ms} ms queued", ms = late).into());
    }
    if q.video_bps > 0 {
        lines.push(t!("Video: %{rate} kb/s", rate = q.video_bps / 1000).into());
    }
    if q.capped {
        lines.push("Bitrate lowered for a participant on a slow connection".into());
    }
    lines
}

/// Tells a call from another on screen.
fn call_number(call: &CallId) -> u64 {
    call.iter().take(8).fold(0, |n, b| n << 8 | u64::from(*b))
}

/// Whether we hear someone in the call.
fn heard(call: &CallView) -> bool {
    call.participants.len() > call.connecting.len()
}

fn call_status(call: &CallView, p: Pal) -> (Cow<'static, str>, Hsla) {
    match call.phase {
        CallPhase::Outgoing => (t!("Calling…"), p.warning),
        CallPhase::Active if call.participants.is_empty() => (t!("Waiting"), p.warning),
        CallPhase::Active if !heard(call) => (t!("Connecting…"), p.warning),
        CallPhase::Active => (t!("Connected"), p.success),
    }
}

/// What is cut in a call, in words: a red icon does not say which side.
fn cut_off(call: &CallView) -> Option<Cow<'static, str>> {
    match (call.deafened, call.muted) {
        (true, true) => Some(t!("You hear nobody, and nobody hears you")),
        (true, false) => Some(t!("You hear nobody, but they hear you")),
        (false, true) => Some(t!("Microphone off: nobody hears you")),
        (false, false) if call.unheard => {
            Some(t!("Too many people talk at once: nobody hears you"))
        }
        (false, false) => None,
    }
}

/// From nothing to twice as loud.
pub(super) fn volume_slider(percent: u8, cx: &mut App) -> Entity<SliderState> {
    cx.new(|_| {
        SliderState::new()
            .max(MAX_VOLUME.into())
            .step(5.)
            .default_value(f32::from(percent))
    })
}

impl ClosApp {
    /// Enter a call; from another one, once the user agrees to leave it.
    pub(super) fn enters(
        &self,
        next: Command,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _: &ClickEvent, window, cx| {
            let already = match (&this.call, &next) {
                // from one room of a group to another
                (Some(c), Command::JoinVoice(group) | Command::JoinRoom { group, .. }) => {
                    c.conv == ConvId::Group(*group)
                }
                _ => false,
            };
            if this.call.is_some() && !already {
                this.open_modal(Modal::LeaveCall(next.clone()), window, cx);
            } else {
                this.client.send(next.clone());
            }
        })
    }

    /// Answer or decline a call that rings; one that no longer does is left.
    pub(super) fn answer(&mut self, call: CallId, yes: bool, cx: &mut Context<Self>) {
        if self.incoming.iter().any(|(c, _)| *c == call) {
            self.client.send(if yes {
                Command::AcceptCall(call)
            } else {
                Command::DeclineCall(call)
            });
            self.call_answered(call, cx);
            if yes {
                cx.emit(Asked::Show);
            }
            cx.notify();
        }
    }

    pub(super) fn call_answered(&mut self, call: CallId, cx: &App) {
        self.incoming.retain(|(c, _)| *c != call);
        self.notices.dismiss(|a| *a == About::Call(call), cx);
    }

    pub(super) fn level_of(&self, id: &IdentityKey) -> f32 {
        if *id == self.me {
            self.levels.get(&None)
        } else {
            self.levels.get(&Some(*id))
        }
        .copied()
        .unwrap_or(0.0)
    }

    /// The call in progress: who is in it, how it goes, and its controls.
    pub(super) fn render_call_panel(&self, call: &CallView, p: Pal, cx: &mut Context<Self>) -> Div {
        let title = self.conv_title(&call.conv);
        let title = match &call.conv {
            ConvId::Group(_) => {
                let n = call.participants.len() + 1;
                let room = call.room.as_deref().unwrap_or_default();
                format!("{room} · {n} · {title}")
            }
            ConvId::Direct(_) => title,
        };
        let alone = call.participants.is_empty();
        let (status, color) = call_status(call, p);
        let connected = call.phase == CallPhase::Active && heard(call);
        let quality = self.quality.filter(|_| connected);
        v_flex()
            .flex_none()
            .mx_2()
            .mb_2()
            .p_3()
            .gap_2()
            .rounded(p.radius)
            .border_1()
            .border_color(p.side_border)
            .bg(p.card)
            .child(
                h_flex()
                    .gap_2()
                    .child(dot(color, 8.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.fg)
                                    .child(status),
                            )
                            .child(small(title, p).truncate()),
                    )
                    .children(quality.map(|q| render_quality(q, p)))
                    .child(icon(I::Lock, 13., p.muted_fg)),
            )
            .when(!alone, |d| {
                let people = call.participants.iter();
                let people = people.map(|m| self.render_participant(*m, call.connected(m), p, cx));
                // three lines of them and a part of the next, and it scrolls
                d.child(
                    div()
                        .id("in-call")
                        .max_h(px(134.))
                        .overflow_y_scrollbar()
                        .child(h_flex().flex_wrap().gap_1().children(people)),
                )
            })
            .children(cut_off(call).map(|cut| small(cut, p).text_color(p.danger)))
            .when(self.push_to_talk.on && cut_off(call).is_none(), |d| {
                d.child(match self.talking.any() {
                    true => small(t!("You are heard"), p).text_color(p.success),
                    false => {
                        let key = key_name(&self.push_to_talk.key);
                        small(t!("Hold %{key} to talk", key = key), p)
                    }
                })
            })
            .child(self.call_controls(call, cx))
    }

    /// The call in progress, above what takes the place of the sidebar.
    pub(super) fn render_call_bar(
        &self,
        call: &CallView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (status, color) = call_status(call, p);
        let status = cut_off(call).unwrap_or(status);
        let bar = h_flex()
            .flex_none()
            .w_full()
            .px_3()
            .py_2()
            .gap_2()
            .bg(p.card)
            .border_b_1()
            .border_color(p.border)
            .child(dot(color, 8.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(self.conv_title(&call.conv)),
                    )
                    .child(small(status, p).truncate()),
            )
            .child(self.call_controls(call, cx).flex_none().w(px(216.)));
        appear("call-bar", bar)
    }

    fn call_controls(&self, call: &CallView, cx: &mut Context<Self>) -> Div {
        let context = Some("ClosApp");
        let button = |id, icon| Button::new(id).icon(icon).flex_1();
        // in red while others do not hear us, or we do not hear them
        let cut = |b: Button, off: bool| {
            b.with_variant(match off {
                true => ButtonVariant::Danger,
                false => ButtonVariant::Secondary,
            })
        };
        let (icon, tip) = match call.muted {
            true => (I::MicOff, t!("Unmute")),
            false => (I::Mic, t!("Mute")),
        };
        let mute = cut(button("mute", icon), call.muted)
            .tooltip_with_action(tip, &ToggleMute, context)
            .on_click(self.sends(Command::SetMuted(!call.muted)));
        let (icon, tip) = match call.deafened {
            true => (I::HeadphoneOff, t!("Undeafen")),
            false => (I::Headphones, t!("Deafen")),
        };
        let deafen = cut(button("deafen", icon), call.deafened)
            .tooltip_with_action(tip, &ToggleDeafen, context)
            .on_click(self.sends(Command::SetDeafened(!call.deafened)));
        let (icon, tip) = match call.camera {
            true => (I::Video, t!("Turn the camera off")),
            false => (I::VideoOff, t!("Turn the camera on")),
        };
        // lit while others see it
        let shown = |b: Button, on: bool| {
            b.with_variant(match on {
                true => ButtonVariant::Primary,
                false => ButtonVariant::Secondary,
            })
        };
        let camera = shown(button("camera", icon), call.camera)
            .tooltip_with_action(tip, &ToggleCamera, context)
            .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.toggle_camera()));
        let (icon, tip) = match call.screen {
            true => (I::ScreenShareOff, t!("Stop sharing the screen")),
            false => (I::ScreenShare, t!("Share the screen")),
        };
        let screen = shown(button("share-screen", icon), call.screen)
            .tooltip(tip)
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.toggle_screen(window, cx)),
            );
        let hangup = button("hangup", I::PhoneOff)
            .danger()
            .tooltip(t!("Hang up"))
            .on_click(self.sends(Command::LeaveCall));
        h_flex()
            .gap_1()
            .children([mute, deafen, camera])
            .when(crate::shares_screen(), |d| d.child(screen))
            .child(hangup)
    }

    /// Someone in the call; a click shows their volume. Who is not `connected`
    /// yet may hear us already, so they are shown too.
    fn render_participant(
        &self,
        id: IdentityKey,
        connected: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Popover {
        let name = self.name_of(&id);
        let tip = match connected {
            true => name.clone(),
            false => t!("%{name}: connecting, can already hear you", name = name).into(),
        };
        let percent = self.volumes.get(&id).copied().unwrap_or(100);
        let slider = self.volume.as_ref().filter(|(of, _)| *of == id);
        let slider = slider.map(|(_, s)| s.clone());
        let avatar = self.voice_face(&id, 28., self.level_of(&id) > SPEAKING, p);
        Popover::new(format!("volume-{}", hex(&id)))
            .anchor(gpui::Anchor::BottomLeft)
            .open(slider.is_some())
            .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
                this.volume = open.then(|| (id, this.volume_slider(id, percent, cx)));
                cx.notify();
            }))
            .trigger(
                Button::new(format!("in-call-{}", hex(&id)))
                    .child(
                        self.person_menu(avatar, id, cx)
                            .when(percent == 0 || !connected, |d| d.opacity(0.4)),
                    )
                    .ghost()
                    .size(px(36.))
                    .p_0()
                    .tooltip(tip),
            )
            .content(move |_, _, _| {
                v_flex()
                    .w(px(180.))
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .text_sm()
                            .child(div().truncate().child(name.clone()))
                            .child(format!("{percent} %")),
                    )
                    .children(
                        slider
                            .as_ref()
                            .map(|s| Slider::new(s).accessibility_label(name.clone())),
                    )
            })
    }

    fn volume_slider(
        &mut self,
        id: IdentityKey,
        percent: u8,
        cx: &mut Context<Self>,
    ) -> Entity<SliderState> {
        let slider = volume_slider(percent, cx);
        cx.subscribe(&slider, move |this, _, e: &SliderEvent, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = e;
            let percent = v.end() as u8;
            if this.volumes.insert(id, percent) != Some(percent) {
                this.client.send(Command::SetVolume { id, percent });
            }
            cx.notify();
        })
        .detach();
        slider
    }

    pub(super) fn render_incoming(
        &mut self,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (call, from) = *self.incoming.last()?;
        let name = self.name_of(&from);
        let what = match self.incoming.len() - 1 {
            _ if self.call.is_some() => t!("Answering leaves the call you are in"),
            0 => t!("Incoming call"),
            n => t!("Incoming call · %{n} more waiting", n = n),
        };
        let banner = h_flex()
            .absolute()
            .top_4()
            .left_0()
            .w_full()
            .justify_center()
            .child(
                h_flex()
                    .w_full()
                    .max_w(px(400.))
                    .mx_3()
                    .p_3()
                    .gap_3()
                    .rounded(px(12.))
                    .bg(p.popover)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .child(self.voice_face(&from, 36., true, p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg)
                                    .truncate()
                                    .child(name),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(p.muted_fg)
                                    .child(icon(I::PhoneIncoming, 12., p.muted_fg))
                                    .child(what),
                            ),
                    )
                    .child(
                        Button::new("decline")
                            .icon(I::PhoneOff)
                            .danger()
                            .tooltip(t!("Decline"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.answer(call, false, cx)
                            })),
                    )
                    .child(
                        Button::new("accept")
                            .icon(I::Phone)
                            .success()
                            .tooltip(t!("Answer"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.answer(call, true, cx)
                            })),
                    ),
            );
        Some(appear(("incoming", call_number(&call)), banner))
    }
}
