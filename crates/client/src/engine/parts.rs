//! What people do with the messages of a bot: it is told, alone, and answers
//! the one who did it.
//!
//! None of it is kept: something pressed while the bot was off is not done an
//! hour later, and an answer that comes to another start of the app is lost.

use super::*;
use crate::parts::{Act, ActOn, Answer, Form, Parts};
use std::collections::VecDeque;

/// What is remembered of what was done or asked, at most: the oldest goes.
const REMEMBERED: usize = 1000;
/// Answers to one thing done, at most, besides that the bot got it.
const ANSWERS: u8 = 5;
/// After that, it answers something else.
const ANSWERED_WITHIN: Duration = Duration::from_mins(15);

/// What we did, for the answer to it.
pub(super) struct Did {
    on: ActOn,
    bot: IdentityKey,
    conv: ConvId,
    channel: Option<String>,
    pub(super) until: Instant,
    answers: u8,
    /// Asked in answer.
    pub(super) form: Option<Form>,
}

/// What someone did, for a bot.
struct Heard {
    on: ActOn,
    from: IdentityKey,
    conv: ConvId,
    channel: Option<String>,
    form: Option<Form>,
}

#[derive(Default)]
pub(super) struct Acts {
    pub(super) did: VecDeque<Did>,
    heard: VecDeque<Heard>,
}

fn remember<T>(all: &mut VecDeque<T>, one: T) {
    if all.len() == REMEMBERED {
        all.pop_front();
    }
    all.push_back(one);
}

pub(super) fn clean(parts: Parts) -> Option<Arc<Parts>> {
    parts.clean().map(Arc::new)
}

impl Engine {
    /// Whether `who` is a bot, here.
    pub(super) fn is_bot_in(&self, conv: &ConvId, who: &IdentityKey) -> bool {
        if *who == self.me() {
            return self.st.bot.is_some();
        }
        match conv {
            ConvId::Direct(_) => self.st.bots.contains_key(who),
            ConvId::Group(g) => {
                let group = self.st.groups.get(g);
                group.is_some_and(|gr| gr.state.bot(who).is_some())
            }
        }
    }

    pub(super) fn send_parts(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        body: &str,
        reply: Option<Reply>,
        parts: Parts,
    ) {
        // the others would not show them
        let parts = parts.clean().filter(|_| self.is_bot_in(&conv, &self.me()));
        self.send_text(conv, channel, body, reply, parts);
    }

    /// Do this with the parts of a message, or with the form asked for since.
    pub(super) fn act(&mut self, conv: ConvId, on: ActOn, act: Act) {
        let Some(m) = self.message(&conv, &on.message) else {
            return;
        };
        let (bot, channel) = (m.from, m.channel.clone());
        let offered = m.parts.as_ref().is_some_and(|p| p.allow(&act));
        let asked = |d: &Did| d.on == on && d.form.as_ref().is_some_and(|f| fills(f, &act));
        let i = self.acts.did.iter().position(asked);
        if bot == self.me() || !(offered || i.is_some()) || !self.may_send(conv, 1.0) {
            return;
        }
        if let Some(i) = i {
            self.acts.did.remove(i);
        }
        let did = Did {
            on,
            bot,
            conv,
            channel,
            until: Instant::now() + ANSWERED_WITHIN,
            answers: 0,
            form: None,
        };
        remember(&mut self.acts.did, did);
        let group = match conv {
            ConvId::Group(g) => Some(g),
            ConvId::Direct(_) => None,
        };
        self.send_direct(bot, DirectContent::Act { group, on, act }, None);
    }

    /// `from` did this with a message of ours.
    pub(super) fn peer_acts(
        &mut self,
        from: IdentityKey,
        group: Option<GroupId>,
        on: ActOn,
        act: Act,
    ) {
        let me = self.me();
        let conv = group.map_or(ConvId::Direct(from), ConvId::Group);
        if self.st.bot.is_none() || !self.takes(conv, from, 1.0, now_millis()) {
            return;
        }
        let asked = |h: &Heard| {
            let form = h.form.as_ref();
            (h.on, h.from, h.conv) == (on, from, conv) && form.is_some_and(|f| fills(f, &act))
        };
        let channel = match self.acts.heard.iter().position(asked) {
            Some(i) => self.acts.heard.remove(i).and_then(|h| h.channel),
            // each is done once
            None if self.acts.heard.iter().any(|h| h.on == on) => return,
            None => {
                let m = self.message(&conv, &on.message).filter(|m| m.from == me);
                let m = m.filter(|m| m.parts.as_ref().is_some_and(|p| p.allow(&act)));
                let Some(m) = m else { return };
                m.channel.clone()
            }
        };
        if let Some(g) = group {
            let state = self.st.groups.get(&g).map(|gr| &gr.state);
            let there = channel.as_ref().zip(state);
            if !there.is_some_and(|(c, s)| s.hears(&from, c)) {
                return;
            }
        }
        let heard = Heard {
            on,
            from,
            conv,
            channel: channel.clone(),
            form: None,
        };
        remember(&mut self.acts.heard, heard);
        self.send_direct(from, DirectContent::Answer { on, answer: None }, None);
        self.emit(Event::Acted {
            conv,
            channel,
            from,
            on,
            act,
        });
    }

    /// Answer what `to` did.
    pub(super) fn answer_act(&mut self, to: IdentityKey, on: ActOn, answer: Answer) {
        let heard = self.acts.heard.iter_mut();
        let mut heard = heard.filter(|h| h.on == on && h.from == to);
        let (Some(heard), Some(answer)) = (heard.next_back(), clean_answer(answer)) else {
            self.error(text!("Nothing to answer, or an empty answer."));
            return;
        };
        if let Answer::Ask(form) = &answer {
            heard.form = Some(form.clone());
        }
        let answer = Some(answer);
        self.send_direct(to, DirectContent::Answer { on, answer }, None);
    }

    /// `bot` got what we did, or answers it.
    pub(super) fn bot_answers(&mut self, bot: IdentityKey, on: ActOn, answer: Option<Answer>) {
        let did = self.acts.did.iter_mut();
        let mut did = did.filter(|d| (d.on, d.bot) == (on, bot));
        let Some(did) = did.next_back() else { return };
        if did
            .until
            .saturating_duration_since(Instant::now())
            .is_zero()
        {
            return;
        }
        let answer = match answer {
            None => None,
            // nobody asked for more
            Some(_) if did.answers == ANSWERS => return,
            Some(answer) => {
                let Some(answer) = clean_answer(answer) else {
                    return;
                };
                did.answers += 1;
                if let Answer::Ask(form) = &answer {
                    did.form = Some(form.clone());
                }
                Some(answer)
            }
        };
        let (conv, channel) = (did.conv, did.channel.clone());
        self.emit(Event::Answered {
            conv,
            channel,
            bot,
            on,
            answer,
        });
    }
}

/// Whether `act` gives all that `form` asks.
fn fills(form: &Form, act: &Act) -> bool {
    match act {
        Act::Fill { key, answers } => {
            *key == form.key && form.fill(answers).is_some_and(|whole| whole == *act)
        }
        _ => false,
    }
}

fn clean_answer(answer: Answer) -> Option<Answer> {
    match answer {
        Answer::Aside(text) => {
            let text = crate::clean::clean(&text, MAX_MESSAGE, true);
            (!text.is_empty()).then_some(Answer::Aside(text))
        }
        Answer::Ask(form) => form.clean().map(Answer::Ask),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_is_forgotten() {
        let mut all = VecDeque::new();
        (0..=REMEMBERED).for_each(|n| remember(&mut all, n));
        assert!(all.into_iter().eq(1..=REMEMBERED));
    }
}
