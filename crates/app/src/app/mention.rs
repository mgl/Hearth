//! What completes a message while it is typed: the name of someone of a group
//! after an `@`, an emoji after a `:`, or a command of a bot after a `/`.

use super::picker::begun;
use super::*;
use emojis::Emoji;
use gpui_component::input::{Enter, IndentInline, MoveDown, MoveUp};
use hearth_client::mentions::{EVERYONE, mentions};
use std::ops::Range;

/// Names offered at once.
const OFFERED: usize = 6;

/// A message with more `@` than this names nobody: looking for each name at each
/// of them takes time.
const MENTIONS_MAX: usize = 100;

/// The `@` being typed at `cursor`, and what follows it.
fn typed(text: &str, cursor: usize) -> Option<Range<usize>> {
    let at = text[..cursor].rfind('@')?;
    let inside = text[..at].ends_with(char::is_alphanumeric);
    (!inside && !text[at..cursor].contains('\n')).then_some(at..cursor)
}

/// The `:` of an emoji being typed at `cursor`, and the letters after it. One
/// that ends a word, or tells the time, is not one.
fn short_name(text: &str, cursor: usize) -> Option<Range<usize>> {
    let name = |c: char| c.is_ascii_alphanumeric() || "_+-".contains(c);
    let before = text[..cursor].trim_end_matches(name).strip_suffix(':')?;
    let inside = before.ends_with(|c: char| c.is_alphanumeric() || c == ':');
    (!inside).then_some(before.len()..cursor)
}

/// What completes what is typed.
#[derive(Clone)]
enum Choice {
    Name(String),
    Emoji(&'static Emoji, &'static str),
    Command(bots::Offer),
    /// One of those that a command takes.
    Word(String),
}

/// Those of `names` that `query` begins, in any case, then everyone: a
/// hasty Enter names one person at most.
fn offered(mut names: Vec<String>, query: &str) -> Vec<String> {
    let query = query.to_lowercase();
    names.retain(|n| n.to_lowercase().starts_with(&query));
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names.truncate(OFFERED);
    if EVERYONE.starts_with(&query) {
        names.push(EVERYONE.into());
    }
    names
}

impl HearthApp {
    /// What the others of the open group call themselves: a name we gave them
    /// would mean nothing there.
    fn member_names(&self) -> Vec<String> {
        let Some(ConvId::Group(g)) = self.current else {
            return Vec::new();
        };
        let Some(group) = self.groups.get(&g) else {
            return Vec::new();
        };
        // a group with many has more than our contacts
        let say: HashMap<_, _> = group.people.iter().map(|(id, who)| (id, who)).collect();
        let name = |m: &IdentityKey| {
            let to_us = self.contacts.get(m).and_then(|c| c.announced_name.clone());
            to_us.or_else(|| Some(say.get(m)?.name.clone()))
        };
        let others = group.members.iter().filter(|m| **m != self.me);
        let names = others.filter_map(name);
        names.filter(|n| !n.is_empty()).collect()
    }

    /// Where a message names someone of its group, and whether it is us.
    pub(super) fn mentions_in(&self, body: &str) -> Vec<(Range<usize>, bool)> {
        let signs = body.matches('@').count();
        if !(1..=MENTIONS_MAX).contains(&signs) || !matches!(self.current, Some(ConvId::Group(_))) {
            return Vec::new();
        }
        let us = [&self.display_name, EVERYONE];
        let us = us.into_iter().flat_map(|name| mentions(body, name));
        let mut all: Vec<_> = us.map(|r| (r, true)).collect();
        for name in self.member_names() {
            all.extend(mentions(body, &name).into_iter().map(|r| (r, false)));
        }
        // of those that begin at the same place, the longest
        all.sort_by_key(|(r, us)| (r.start, std::cmp::Reverse(r.end), !us));
        all.dedup_by_key(|(r, _)| r.start);
        all
    }

    /// What to write to name a member of the open group.
    pub(super) fn mentioned_as(&self, who: &IdentityKey) -> Option<String> {
        let ConvId::Group(g) = self.current.filter(|c| self.writes_in(*c))? else {
            return None;
        };
        let member = self.groups.get(&g)?.members.contains(who);
        self.contacts
            .get(who)
            .filter(|_| member)?
            .announced_name
            .clone()
    }

    /// Name someone where the cursor is.
    pub(super) fn mention_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_modal(window, cx); // that of the group, maybe
        self.composer.update(cx, |s, cx| {
            let before = &s.value()[..s.cursor()];
            let apart = before.is_empty() || before.ends_with(char::is_whitespace);
            let space = if apart { "" } else { " " };
            s.insert(format!("{space}@{name} "), window, cx);
            s.focus(window, cx);
        });
        self.mention = None;
    }

    /// What is being typed after an `@`, a `:` or a `/`, and what would complete it.
    fn offer(&self, cx: &App) -> Option<(Range<usize>, Vec<Choice>)> {
        self.mention?;
        let composer = self.composer.read(cx);
        let text = composer.value();
        let cursor = composer.cursor();
        let commands = self.commands_for(&text, cursor);
        if !commands.is_empty() {
            let choices = commands.into_iter().map(Choice::Command).collect();
            return Some((0..cursor, choices));
        }
        if let Some((range, words)) = self.words_for(&text, cursor) {
            return Some((range, words.into_iter().map(Choice::Word).collect()));
        }
        if let Some(range) = short_name(&text, cursor).filter(|r| r.len() > 2) {
            let found = begun(&text[range.start + 1..range.end], OFFERED);
            let choices: Vec<_> = found
                .into_iter()
                .map(|(e, n)| Choice::Emoji(e, n))
                .collect();
            return (!choices.is_empty()).then_some((range, choices));
        }
        let range = typed(&text, cursor)?;
        if !matches!(self.current, Some(ConvId::Group(_))) {
            return None;
        }
        let names = offered(self.member_names(), &text[range.start + 1..range.end]);
        (!names.is_empty()).then(|| (range, names.into_iter().map(Choice::Name).collect()))
    }

    /// Something was typed: a short name that is now whole, `:fire:`, becomes
    /// its emoji.
    pub(super) fn typed_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mention = Some(0);
        self.writing(cx);
        let composer = self.composer.read(cx);
        let (text, cursor) = (composer.value(), composer.cursor());
        let Some(before) = text[..cursor].strip_suffix(':') else {
            return;
        };
        let named = short_name(&text, before.len());
        let emoji =
            named.and_then(|r| Some((emojis::get_by_shortcode(&before[r.start + 1..])?, r)));
        if let Some((e, r)) = emoji {
            let e = self.use_emoji(e);
            self.composer.update(cx, |s, cx| {
                s.set_selected_range(r.start..cursor, cx);
                s.replace(e, window, cx);
            });
        }
    }

    /// Complete what is being typed with the `ix`th choice offered, or else
    /// the one selected. Whether there was one.
    pub(super) fn complete_mention(
        &mut self,
        ix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((range, choices)) = self.offer(cx) else {
            return false;
        };
        let ix = ix.or(self.mention).unwrap_or(0) % choices.len();
        let text = match &choices[ix] {
            Choice::Name(name) => format!("@{name} "),
            Choice::Emoji(e, _) => format!("{} ", self.use_emoji(e)),
            Choice::Command(c) => format!("{} ", c.text),
            Choice::Word(word) => format!("{word} "),
        };
        self.composer.update(cx, |s, cx| {
            s.set_selected_range(range, cx);
            s.replace(text, window, cx);
            s.focus(window, cx);
        });
        true
    }

    /// Give the keys to the names offered, when there are.
    pub(super) fn mention_keys<E: InteractiveElement>(&self, e: E, cx: &mut Context<Self>) -> E {
        let step = |by: fn(usize) -> usize| {
            move |this: &mut Self, cx: &mut Context<Self>| {
                if let Some((_, names)) = this.offer(cx) {
                    let at = this.mention.unwrap_or(0) % names.len();
                    this.mention = Some(by(at + names.len()) % names.len());
                    cx.stop_propagation();
                    cx.notify();
                }
            }
        };
        let (up, down) = (step(|at| at - 1), step(|at| at + 1));
        e.capture_action(cx.listener(move |this, _: &MoveUp, _, cx| up(this, cx)))
            .capture_action(cx.listener(move |this, _: &MoveDown, _, cx| down(this, cx)))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.offer(cx).is_some() {
                    this.mention = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .capture_action(cx.listener(|this, key: &Enter, window, cx| {
                if !key.shift && this.complete_mention(None, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.complete_mention(None, window, cx) {
                    cx.stop_propagation();
                }
            }))
    }

    /// What is offered, above the composer.
    pub(super) fn render_mentions(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let usage = self.usage_of(&self.composer.read(cx).value());
        let usage = usage.map(|(usage, about)| {
            h_flex()
                .gap_2()
                .px_2()
                .py_1()
                .text_sm()
                .child(div().flex_none().max_w_full().child(usage))
                .child(small(about, p).flex_1().min_w_0().truncate())
        });
        let choices = self.offer(cx).map_or_else(Vec::new, |(_, all)| all);
        if choices.is_empty() && usage.is_none() {
            return None;
        }
        let selected = self.mention.unwrap_or(0) % choices.len().max(1);
        Some(
            v_flex()
                .flex_none()
                .mx_5()
                .mb_1()
                .p_1()
                .rounded(p.radius)
                .border_1()
                .border_color(p.border)
                .children(usage)
                .children(choices.into_iter().enumerate().map(|(ix, choice)| {
                    let told = match &choice {
                        Choice::Emoji(_, name) => format!(":{name}:"),
                        Choice::Name(name) | Choice::Word(name) => name.clone(),
                        Choice::Command(c) => {
                            format!("{}{}, {}, {}", c.text, c.usage, c.about, c.bot)
                        }
                    };
                    nav_row(("mention", ix), told, ix == selected, p)
                        .map(|d| match choice {
                            Choice::Emoji(e, name) => d
                                .child(div().w(px(22.)).child(messages::emoji(e.as_str())))
                                .child(div().flex_1().truncate().child(format!(":{name}:"))),
                            Choice::Command(c) => {
                                let text = div().flex_none().font_weight(FontWeight::MEDIUM);
                                d.child(avatar(&c.bot, 22.))
                                    .child(text.child(c.text))
                                    .when(!c.usage.is_empty(), |d| {
                                        d.child(small(c.usage, p).min_w_0().truncate())
                                    })
                                    .child(small(c.about, p).flex_1().min_w_0().truncate())
                                    .child(small(c.bot, p).flex_none())
                            }
                            Choice::Word(word) => {
                                d.child(div().flex_1().min_w_0().truncate().child(word))
                            }
                            Choice::Name(name) if name == EVERYONE => d
                                .child(div().w(px(22.)).child(icon(I::Users, 18., p.muted_fg)))
                                .child(div().flex_none().child(name))
                                .child(small(t!("Everyone in the group"), p).truncate()),
                            Choice::Name(name) => d
                                .child(avatar(&name, 22.))
                                .child(div().flex_1().min_w_0().truncate().child(name)),
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.complete_mention(Some(ix), window, cx);
                        }))
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emoji_is_named_after_a_colon() {
        for (text, query) in [
            (":smi", Some(":smi")),
            ("so :+1", Some(":+1")),
            ("(:", Some(":")),
            ("10:30", None),
            ("std::fs", None),
            ("https://", None),
            ("a:b", None),
            (":a b", None),
            (":é", None),
        ] {
            let found = short_name(text, text.len()).map(|r| &text[r]);
            assert_eq!(found, query, "{text}");
        }
    }

    #[test]
    fn a_mention_is_completed_where_it_is_typed() {
        for (text, query) in [
            ("@", Some("@")),
            ("hi @an|n", Some("@an")),
            ("(@Ann Le", Some("@Ann Le")),
            ("a@b.c", None),
            ("hi", None),
            ("@ann\nhi", None),
            ("|@ann", None),
        ] {
            let cursor = text.find('|').unwrap_or(text.len());
            let text = text.replace('|', "");
            let found = typed(&text, cursor).map(|r| &text[r]);
            assert_eq!(found, query, "{text}");
        }
        let names = || ["Bob", "ann", "Ann Lee", "ann"].map(String::from).to_vec();
        assert_eq!(offered(names(), "AN"), ["ann", "Ann Lee"]);
        assert_eq!(offered(names(), ""), ["ann", "Ann Lee", "Bob", EVERYONE]);
        assert_eq!(offered(names(), "Ev"), [EVERYONE]);
        assert!(offered(names(), "Lee").is_empty());
        let many = (0..20).map(|n| format!("Ann {n}")).collect();
        assert_eq!(offered(many, "").len(), OFFERED + 1);
    }
}
