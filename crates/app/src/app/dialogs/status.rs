//! The dialog where we say what we are up to.

use super::*;

/// How long a status stays.
#[derive(Clone, Copy, PartialEq)]
enum Lasts {
    Hours(u64),
    /// Until midnight.
    Today,
    Always,
}

const LASTS: [Lasts; 4] = [
    Lasts::Hours(1),
    Lasts::Hours(4),
    Lasts::Today,
    Lasts::Always,
];

impl Lasts {
    fn label(self) -> SharedString {
        match self {
            Self::Hours(h) => counted("1 hour", "%{count} hours", h),
            Self::Today => t!("Today").into(),
            Self::Always => t!("Until I change it").into(),
        }
    }
}

pub(in crate::app) struct StatusDialog {
    pub(super) text: Entity<InputState>,
    lasts: Lasts,
}

impl HearthApp {
    pub(in crate::app) fn open_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.saying.as_ref().map(|s| s.text.clone());
        let text = Self::text_input(t!("What are you up to?"), now, window, cx);
        let lasts = Lasts::Today;
        self.open_modal(Modal::Status(StatusDialog { text, lasts }), window, cx);
    }

    /// Whether it could be: a long one is not cut.
    pub(super) fn apply_status(&self, d: &StatusDialog, window: &mut Window, cx: &mut App) -> bool {
        let text = typed(&d.text, cx);
        if !fits(&text, MAX_STATUS, window, cx) {
            return false;
        }
        let now = jiff::Timestamp::now().as_millisecond() as u64;
        let until = match d.lasts {
            Lasts::Hours(h) => Some(now + h * 3_600_000),
            Lasts::Today => end_of_day(now),
            Lasts::Always => None,
        };
        let status = (!text.is_empty()).then_some(Status { text, until });
        self.client.send(Command::SetStatus(status));
        true
    }

    pub(super) fn status_dialog(
        &self,
        dialog: Dialog,
        d: &StatusDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let ideas = [
            format!("🎲 {}", t!("Playing")),
            format!("💼 {}", t!("In a meeting")),
            format!("🍽️ {}", t!("Eating")),
            format!("🌴 {}", t!("On holiday")),
        ];
        let ideas = ideas.into_iter().enumerate().map(|(i, idea)| {
            let text = d.text.clone();
            Button::new(("idea", i))
                .child(idea.clone())
                .outline()
                .small()
                .on_click(move |_, window, cx| {
                    text.update(cx, |s, cx| s.set_value(idea.clone(), window, cx))
                })
        });
        let lasts = LASTS.into_iter().enumerate().map(|(i, lasts)| {
            let b = Button::new(("lasts", i)).label(lasts.label());
            let b = match lasts == d.lasts {
                true => b.primary(),
                false => b.outline(),
            };
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(Modal::Status(d)) = &mut this.modal {
                    d.lasts = lasts;
                }
                cx.notify();
            }))
        });
        let help = t!(
            "Your contacts and the members of your groups see it, even if you do not show \
                    when you are online."
        );
        let content = v_flex()
            .pt_1()
            .gap_4()
            .child(Input::new(&d.text).cleanable(true))
            .child(h_flex().flex_wrap().gap_1().children(ideas))
            .child(field(
                t!("Clear after"),
                h_flex().flex_wrap().gap_1().children(lasts),
                p,
            ))
            .child(note(help, p));
        dialog
            .titled(t!("Status"))
            .body(messages::with_emojis(content))
            .footer(self.footer(Some(t!("Save")), cx))
    }
}
