//! Voice messages: recorded in the composer, played in the conversation.

use super::*;

impl HearthApp {
    /// A voice message: play or stop, how far it is, and its length.
    pub(super) fn render_voice(&self, m: &MessageView, total: u32, p: Pal) -> AnyElement {
        let playing = self.playing.filter(|v| v.id == m.id);
        let (ms, total) = match playing {
            Some(v) if v.total_ms > 0 => (v.ms, v.total_ms),
            _ => (0, total),
        };
        let done = (ms as f32 / total.max(1) as f32).clamp(0., 1.);
        let failed = match self.files.get(&m.id) {
            Some(FileSlot::Failed(r)) => Some(crate::i18n::say(r)),
            _ => None,
        };
        let label = match (&failed, playing) {
            (Some(r), _) => r.clone(),
            (None, Some(_)) => format!("{} / {}", fmt_ms(ms), fmt_ms(total)).into(),
            (None, None) => fmt_ms(total).into(),
        };
        h_flex()
            .w(px(300.))
            .max_w_full()
            .gap_3()
            .pl_1()
            .pr_3()
            .py_1()
            .rounded(px(10.))
            .border_1()
            .border_color(p.border)
            .bg(p.muted.opacity(0.3))
            .child(
                Button::new(SharedString::from(format!("voice-{}", hex(&m.id))))
                    .icon(if playing.is_some() {
                        I::Square
                    } else {
                        I::Play
                    })
                    .ghost()
                    .tooltip(if playing.is_some() {
                        t!("Stop")
                    } else {
                        t!("Play")
                    })
                    .disabled(m.status == MessageStatus::Failed)
                    .on_click(self.sends(match playing {
                        Some(_) => Command::StopVoice,
                        None => Command::PlayVoice {
                            conv: m.conv,
                            id: m.id,
                        },
                    })),
            )
            .child(
                div().flex_1().h(px(4.)).rounded_full().bg(p.muted).child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(p.primary)
                        .w(gpui::relative(done)),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(if failed.is_some() {
                        p.danger
                    } else {
                        p.muted_fg
                    })
                    .child(label),
            )
            .into_any_element()
    }

    /// Record a voice message, outside a call.
    pub(super) fn record_button(&self, conv: ConvId, p: Pal) -> Button {
        let busy = self.call.is_some() || self.recording.is_some();
        Button::new("record")
            .icon(I::Mic)
            .quiet(p)
            .tooltip(if self.call.is_some() {
                t!("No voice messages during a call")
            } else {
                t!("Record a voice message")
            })
            .disabled(busy)
            .on_click(self.sends(Command::RecordVoice {
                conv,
                channel: self.channel.clone(),
            }))
    }

    /// The composer while a voice message is recorded: its length, drop it,
    /// or send it.
    pub(super) fn render_recorder(&self, ms: u32, p: Pal) -> Div {
        h_flex()
            .flex_1()
            .gap_2()
            .child(icon(I::Mic, 16., p.danger))
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(p.fg)
                    .child(t!("Recording %{time}", time = fmt_ms(ms))),
            )
            .child(
                Button::new("voice-drop")
                    .icon(I::Trash)
                    .ghost()
                    .tooltip(t!("Drop"))
                    .on_click(self.sends(Command::StopRecording { send: false })),
            )
            .child(
                Button::new("voice-send")
                    .icon(I::SendHorizontal)
                    .primary()
                    .tooltip(t!("Send the voice message"))
                    .on_click(self.sends(Command::StopRecording { send: true })),
            )
    }
}
