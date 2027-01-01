//! Search at the top of the sidebar: people, channels and messages.

use super::sidebar::{Row, Section};
use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

/// Contacts offered as authors, at most.
const PEOPLE: usize = 200;

type Label = fn() -> Cow<'static, str>;

/// Days that the search goes back.
const SINCE: [(Option<u16>, Label); 5] = [
    (None, || t!("Any time")),
    (Some(1), || t!("Last 24 hours")),
    (Some(7), || t!("Last 7 days")),
    (Some(30), || t!("Last 30 days")),
    (Some(365), || t!("Last year")),
];

const WITH: [(Option<Holds>, Label); 4] = [
    (None, || t!("Everything")),
    (Some(Holds::Picture), || t!("Pictures")),
    (Some(Holds::File), || t!("Files")),
    (Some(Holds::Link), || t!("Links")),
];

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
        let asked = self.asked(cx);
        match asked.is_empty() {
            true => self.found.clear(),
            false => self.client.send(Command::Find(asked)),
        }
        self.nav.to_top();
        cx.notify();
    }

    /// What the search asks for.
    fn asked(&self, cx: &App) -> Query {
        Query {
            text: self.query(cx),
            ..self.filter.clone()
        }
    }

    pub(super) fn on_found(&mut self, query: &Query, messages: Vec<MessageView>, cx: &App) {
        if self.asked(cx) == *query {
            self.found = messages;
        }
    }

    pub(super) fn end_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.found.clear();
        (self.filter, self.filter_days, self.filtering) = Default::default();
        self.nav.reveal();
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// The people and channels with every word of `query` in their name, the
    /// closest first.
    pub(super) fn named(&self, query: &str) -> Vec<(ConvId, Option<String>, String)> {
        let people = self.contacts.values().filter(|c| c.accepted);
        let people = people.map(|c| (ConvId::Direct(c.id), None, c.name.clone()));
        let groups = self.groups.values().filter(|g| g.accepted);
        let channels = groups.flat_map(|g| {
            g.channels.iter().map(|ch| {
                let name = format!("{} · #{}", g.name, ch.name);
                (ConvId::Group(g.id), Some(ch.name.clone()), name)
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
        let filtered = self.filter != Query::default();
        let named = self.named(&self.query(cx)).into_iter().next();
        if let Some((conv, channel, _)) = named.filter(|_| !filtered) {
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
        if older > 0 {
            // the scroll bar counts them before they are drawn
            let list = self.list.clone();
            list.with_uniform_item_height(conversation::MESSAGE_H);
        }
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
        let filters = Button::new("filters")
            .icon(I::ListFilter)
            .ghost()
            .xsmall()
            .selected(self.filtering)
            .tooltip(t!("Filter the messages"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.filtering = !this.filtering;
                (this.filter, this.filter_days) = Default::default();
                this.search_changed(cx);
            }));
        div()
            .px_2()
            .capture_action(cx.listener(|this, _: &Escape, window, cx| this.end_search(window, cx)))
            .child(
                Input::new(&self.search)
                    .prefix(icon(I::Search, 14., cx.theme().muted_foreground))
                    .suffix(filters)
                    .cleanable(true),
            )
            .when(self.filtering, |d| d.child(self.render_filters(cx)))
    }

    /// Who wrote it, when, and what it has.
    fn render_filters(&self, cx: &mut Context<Self>) -> Div {
        let from = match self.filter.from {
            None => t!("Anyone").into(),
            Some(id) if id == self.me => t!("You").into(),
            Some(id) => self.name_of(&id),
        };
        let contacts = self.contacts.values().filter(|c| c.accepted);
        let mut people: Vec<_> = contacts.map(|c| (c.name.clone(), Some(c.id))).collect();
        people.sort_by_key(|(name, _)| name.to_lowercase());
        people.truncate(PEOPLE);
        people.insert(0, (t!("You").into(), Some(self.me)));
        people.insert(0, (t!("Anyone").into(), None));
        let since = SINCE.iter().find(|(days, _)| *days == self.filter_days);
        let since = since.map_or_else(String::new, |(_, label)| label().into());
        let days = SINCE.map(|(days, label)| (label().to_string(), days));
        let with = WITH.iter().find(|(what, _)| *what == self.filter.with);
        let with = with.map_or_else(String::new, |(_, label)| label().into());
        let kinds = WITH.map(|(what, label)| (label().to_string(), what));
        h_flex()
            .pt_1()
            .gap_1()
            .child(self.filter("filter-from", from, people, |f, _, id| f.from = id, cx))
            .child(self.filter(
                "filter-since",
                since,
                days.into(),
                |f, kept, days| {
                    *kept = days;
                    f.since = days.map(|d| now_ms().saturating_sub(u64::from(d) * 86_400_000));
                },
                cx,
            ))
            .child(self.filter(
                "filter-with",
                with,
                kinds.into(),
                |f, _, what| f.with = what,
                cx,
            ))
    }

    /// One of them: what it is now, and what it may be.
    fn filter<T: Copy + 'static>(
        &self,
        id: &'static str,
        now: String,
        all: Vec<(String, T)>,
        set: impl Fn(&mut Query, &mut Option<u16>, T) + Copy + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = cx.entity();
        let button = Button::new(id)
            .label(now)
            .outline()
            .xsmall()
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let all = all.clone().into_iter();
                all.fold(
                    menu.scrollable(true).max_h(px(320.)),
                    |menu, (label, value)| {
                        let view = view.clone();
                        menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                set(&mut this.filter, &mut this.filter_days, value);
                                this.search_changed(cx);
                            })
                        }))
                    },
                )
            });
        div().flex_1().min_w_0().child(button)
    }

    /// What the search finds, in the place of the conversations.
    pub(super) fn found_rows(&self, cx: &App) -> Option<Vec<Row>> {
        if self.asked(cx).is_empty() {
            return None;
        }
        // filters are about messages
        let named = match self.filter == Query::default() {
            true => self.named(&self.query(cx)),
            false => Vec::new(),
        };
        let named = named.into_iter().enumerate();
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
