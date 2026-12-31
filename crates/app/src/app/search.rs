//! Search at the top of the sidebar: people, channels and messages.

use super::sidebar::{Row, Section};
use super::*;

/// Where a name goes among those found: first those that the search begins.
fn rank(name: &str, query: &str) -> (bool, String) {
    let name = name.to_lowercase();
    (!name.starts_with(query), name)
}

impl HearthApp {
    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_lowercase()
    }

    pub(super) fn search_changed(&mut self, cx: &mut Context<Self>) {
        match self.query(cx) {
            none if none.is_empty() => self.found.clear(),
            text => self.client.send(Command::Search(text)),
        }
        self.nav.to_top();
        cx.notify();
    }

    pub(super) fn on_found(&mut self, text: &str, messages: Vec<MessageView>, cx: &App) {
        if self.query(cx) == text {
            self.found = messages;
        }
    }

    pub(super) fn end_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.found.clear();
        self.nav.reveal();
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// The people and channels with every word of `query` in their name, the
    /// closest first.
    fn named(&self, query: &str) -> Vec<(ConvId, Option<String>, String)> {
        let people = self.contacts.values().filter(|c| c.accepted);
        let people = people.map(|c| (ConvId::Direct(c.id), None, c.name.clone()));
        let groups = self.groups.values().filter(|g| g.accepted);
        let channels = groups.flat_map(|g| {
            g.channels.iter().map(|ch| {
                let name = format!("{} · #{ch}", g.name);
                (ConvId::Group(g.id), Some(ch.clone()), name)
            })
        });
        let words: Vec<_> = query.split_whitespace().collect();
        let named = people.chain(channels).filter(|(_, _, name)| {
            let name = name.to_lowercase();
            words.iter().all(|w| name.contains(w))
        });
        let mut named: Vec<_> = named.collect();
        // the channels of a group stay in their order
        named.sort_by_cached_key(|(conv, _, name)| match conv {
            ConvId::Direct(_) => rank(name, query),
            ConvId::Group(g) => rank(&self.groups[g].name, query),
        });
        named
    }

    /// Open what the search shows first.
    pub(super) fn open_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((conv, channel, _)) = self.named(&self.query(cx)).into_iter().next() {
            self.select(Some(conv), channel, window, cx);
        } else if let Some(m) = self.found.first().cloned() {
            self.go_to(&m, window, cx);
        } else {
            return;
        }
        self.end_search(window, cx);
    }

    fn go_to(&mut self, m: &MessageView, window: &mut Window, cx: &mut Context<Self>) {
        let sought = self.query(cx);
        self.select(Some(m.conv), m.channel.clone(), window, cx);
        self.show_message(m.id, cx);
        self.sought = sought.split_whitespace().map(String::from).collect();
    }

    /// Scroll to a message of the open conversation and mark it, after
    /// loading what comes before if it is older than what we have.
    pub(super) fn show_message(&mut self, id: MsgId, cx: &mut Context<Self>) {
        if self.marked.replace(id) != Some(id) {
            self.sought.clear();
        }
        match self.visible.iter().rposition(|m| m.id == id) {
            Some(ix) => self.list.scroll_to_reveal_item(ix),
            None => self.load_older(),
        }
        cx.notify();
    }

    /// Whether the open conversation has older messages than those here.
    pub(super) fn has_older(&self) -> bool {
        let whole = |c| self.whole.contains(&c) || self.history[&c].len() < SNAPSHOT_HISTORY;
        self.current
            .is_some_and(|c| self.history.contains_key(&c) && !whole(c))
    }

    /// Whether the open conversation had messages before those there.
    pub(super) fn forgets(&self) -> bool {
        let kept = self.current.and_then(|c| self.history.get(&c));
        !self.has_older() && kept.is_some_and(|h| h.len() >= self.preferences.history as usize)
    }

    pub(super) fn load_older(&mut self) {
        if let Some(conv) = self.current.filter(|_| self.has_older()) {
            self.whole.insert(conv);
            self.client.send(Command::LoadHistory(conv));
        }
    }

    pub(super) fn on_history(
        &mut self,
        conv: ConvId,
        mut messages: Vec<MessageView>,
        cx: &mut Context<Self>,
    ) {
        messages.sort_by_key(|m| m.ts);
        self.history.insert(conv, messages);
        if self.current != Some(conv) {
            return;
        }
        let messages = self.open_messages();
        let before = std::mem::replace(&mut self.visible, messages);
        // what is on screen stays there
        if self.visible.len() < before.len() {
            // the oldest went
            self.list.reset(self.visible.len());
            self.list.scroll_to_end();
            return;
        }
        let older = self.visible.len() - before.len();
        self.list.splice(0..0, older);
        // what was first may follow messages of its day, or its author
        if older > 0 && !before.is_empty() {
            self.list.remeasure_items(older..older + 1);
        }
        if let Some(id) = self.marked
            && !before.iter().any(|m| m.id == id)
        {
            self.show_message(id, cx);
        }
    }

    pub(super) fn render_search(&self, cx: &mut Context<Self>) -> Div {
        div()
            .px_2()
            .capture_action(cx.listener(|this, _: &Escape, window, cx| this.end_search(window, cx)))
            .child(
                Input::new(&self.search)
                    .prefix(icon(I::Search, 14., cx.theme().muted_foreground))
                    .cleanable(true),
            )
    }

    /// What the search finds, in the place of the conversations.
    pub(super) fn found_rows(&self, cx: &App) -> Option<Vec<Row>> {
        let query = self.query(cx);
        if query.is_empty() {
            return None;
        }
        let named = self.named(&query).into_iter().enumerate();
        let mut rows: Vec<_> = named
            .map(|(i, (conv, channel, name))| Row::Named(i, conv, channel, name))
            .collect();
        if !self.found.is_empty() {
            let (of, folds) = (Section::Messages, false);
            rows.push(Row::Title { of, folds });
            rows.extend((0..self.found.len()).map(Row::Found));
        }
        if rows.is_empty() {
            rows.push(Row::Nothing(t!("Nothing found.").into()));
        }
        Some(rows)
    }

    pub(super) fn render_named(
        &self,
        i: usize,
        conv: ConvId,
        channel: Option<String>,
        name: String,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        nav_row(("named", i), name.clone(), false, p)
            .child(match conv {
                ConvId::Direct(id) => self.face(&id, 22.).into_any_element(),
                ConvId::Group(_) => icon(I::Hash, 16., p.muted_fg).into_any_element(),
            })
            .child(div().flex_1().min_w_0().truncate().child(name))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.select(Some(conv), channel.clone(), window, cx);
                this.end_search(window, cx);
            }))
    }

    pub(super) fn render_found(
        &self,
        i: usize,
        m: &MessageView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let query = self.query(cx);
        let words: Vec<_> = query.split_whitespace().collect();
        let of = match &m.channel {
            Some(ch) => format!("{} · #{ch}", self.conv_title(&m.conv)),
            None => self.conv_title(&m.conv),
        };
        let from = match m.outgoing {
            true => t!("You").into(),
            false => self.name_of(&m.from),
        };
        let text = format!("{from}: {}", messages::excerpt(m, &words));
        let said = format!("{of}, {}, {text}", fmt_time(m.ts));
        let (about, when) = (small(of, p), small(fmt_time(m.ts), p));
        let about = h_flex()
            .gap_2()
            .child(about.flex_1().min_w_0().truncate())
            .child(when.flex_none());
        let lines = v_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(about)
            .child(div().truncate().child(form::with_sought(text, &words, cx)));
        let m = m.clone();
        nav_row(("found", i), said, self.marked == Some(m.id), p)
            .h_full()
            .child(lines)
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| this.go_to(&m, window, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::rank;

    #[test]
    fn the_closest_name_comes_first() {
        let mut names = ["Talia", "alice 2", "Alice", "Team ali", "Ali Baba"];
        names.sort_by_cached_key(|n| rank(n, "ali"));
        assert_eq!(names, ["Ali Baba", "Alice", "alice 2", "Talia", "Team ali"]);
    }
}
