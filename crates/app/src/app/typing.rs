//! Who is typing, and telling that we are.

use super::*;
use std::time::Duration;

/// A pause that long saves what is being written.
const PAUSE: Duration = Duration::from_secs(1);

impl HearthApp {
    /// The composer changed: say that we type, and keep it soon.
    pub(super) fn writing(&mut self, cx: &mut Context<Self>) {
        let Some(conv) = self.current.filter(|_| !self.editing()) else {
            return;
        };
        let channel = self.channel.clone();
        if self.shares_typing && !self.composer.read(cx).value().trim().is_empty() {
            let channel = channel.clone();
            self.client.send(Command::Typing { conv, channel });
        }
        self.saves_draft = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let _ = this.update(cx, |this, cx| {
                if this.current == Some(conv) && this.channel == channel && !this.editing() {
                    let text = this.composer.read(cx).value();
                    this.save_draft(conv, channel, &text);
                }
            });
        }));
    }

    /// What is being written there is that, for the next start.
    pub(super) fn save_draft(&self, conv: ConvId, channel: Option<String>, text: &str) {
        let text = match text.trim().is_empty() {
            true => String::new(),
            false => text.to_string(),
        };
        self.client.send(Command::SetDraft {
            conv,
            channel,
            text,
        });
    }

    pub(super) fn on_typing(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        who: Vec<IdentityKey>,
    ) {
        match who.is_empty() {
            true => self.typing.remove(&(conv, channel)),
            false => self.typing.insert((conv, channel), who),
        };
    }

    /// Who types there, in words.
    pub(super) fn who_types(&self, conv: ConvId, channel: Option<&String>) -> Option<String> {
        let who = self.typing.get(&(conv, channel.cloned()))?;
        Some(match (&who[..], conv) {
            ([_], ConvId::Direct(_)) => t!("typing…").into(),
            ([one], _) => t!("%{name} is typing…", name = self.name_of(one)).into(),
            ([one, two], _) => t!(
                "%{name} and %{other} are typing…",
                name = self.name_of(one),
                other = self.name_of(two)
            )
            .into(),
            _ => t!("Several people are typing…").into(),
        })
    }
}
