//! The questions of a bot.

use super::*;
use hearth_client::parts::{ActOn, Form, MAX_VALUE};

enum Answer {
    Line(Entity<InputState>),
    Lines(Entity<TextareaState>),
}

pub(in crate::app) struct FormDialog {
    conv: ConvId,
    on: ActOn,
    bot: IdentityKey,
    form: Form,
    answers: Vec<Answer>,
    /// Sent once with an answer missing.
    lacks: bool,
}

impl FormDialog {
    pub(in crate::app) fn new(
        conv: ConvId,
        on: ActOn,
        bot: IdentityKey,
        form: Form,
        window: &mut Window,
        cx: &mut Context<HearthApp>,
    ) -> Self {
        let answers = form.questions.iter().map(|q| {
            let (hint, value) = (q.hint.clone(), q.value.clone());
            match q.long {
                true => Answer::Lines(cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(3, 8)
                        .placeholder(hint)
                        .default_value(value)
                })),
                false => Answer::Line(HearthApp::text_input(hint, Some(value), window, cx)),
            }
        });
        Self {
            answers: answers.collect(),
            conv,
            on,
            bot,
            form,
            lacks: false,
        }
    }

    pub(super) fn first_field(&self) -> Option<&Entity<InputState>> {
        match self.answers.first()? {
            Answer::Line(field) => Some(field),
            Answer::Lines(_) => None,
        }
    }
}

impl HearthApp {
    pub(super) fn form_dialog(
        &self,
        dialog: Dialog,
        d: &FormDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let fields = d.form.questions.iter().zip(&d.answers).map(|(q, a)| {
            let label = match q.required {
                true => q.label.clone(),
                false => t!("%{question} (optional)", question = q.label).into(),
            };
            match a {
                Answer::Line(a) => entry(label, Input::new(a), p),
                Answer::Lines(a) => field(label, Textarea::new(a), p),
            }
        });
        let lacks = d.lacks.then(|| t!("Some answers are missing.").into());
        dialog
            .titled(match d.form.title.is_empty() {
                true => t!("The bot asks you something.").to_string(),
                false => d.form.title.clone(),
            })
            .body(
                v_flex()
                    .gap_4()
                    .children(fields)
                    .children(refusal(lacks, p))
                    // it may look like one of the app
                    .child(small(
                        t!(
                            "Your answers go to %{name}, a bot. Never give it a password.",
                            name = self.name_of(&d.bot)
                        ),
                        p,
                    )),
            )
            .footer(self.footer(Some(t!("Send")), cx))
    }

    pub(super) fn apply_form(
        &mut self,
        d: &mut FormDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let answers = d.answers.iter().map(|a| match a {
            Answer::Line(a) => a.read(cx).value().to_string(),
            Answer::Lines(a) => a.read(cx).value().to_string(),
        });
        let keys = d.form.questions.iter().map(|q| q.key.clone());
        let answers: Vec<_> = keys.zip(answers).collect();
        if !answers.iter().all(|(_, a)| fits(a, MAX_VALUE, window, cx)) {
            return false;
        }
        let Some(act) = d.form.fill(&answers) else {
            d.lacks = true;
            return false;
        };
        self.act(d.conv, d.on, d.form.key.clone(), act, cx);
        true
    }
}
