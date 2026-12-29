//! Search at the top of the sidebar: people, channels and messages.

use super::*;

impl HearthApp {
    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_lowercase()
    }

    pub(super) fn search_changed(&mut self, cx: &mut Context<Self>) {
        match self.query(cx) {
            none if none.is_empty() => self.found.clear(),
            text => self.client.send(Command::Search(text)),
        }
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
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// The people and channels with every word of `query` in their name.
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
        named.collect()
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
        self.select(Some(m.conv), m.channel.clone(), window, cx);
        self.show_message(m.id, cx);
    }

    /// Scroll to a message of the open conversation and mark it, after
    /// loading what comes before if it is older than what we have.
    pub(super) fn show_message(&mut self, id: MsgId, cx: &mut Context<Self>) {
        self.marked = Some(id);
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
        let older = self.visible.len().saturating_sub(before.len());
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
    pub(super) fn render_found(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let query = self.query(cx);
        if query.is_empty() {
            return None;
        }
        let named = self.named(&query);
        let nothing = named.is_empty() && self.found.is_empty();
        let named = named
            .into_iter()
            .enumerate()
            .map(|(i, (conv, channel, name))| {
                nav_row(("named", i), false, p)
                    .child(match conv {
                        ConvId::Direct(id) => self.face(&id, 22.).into_any_element(),
                        ConvId::Group(_) => icon(I::Hash, 16., p.muted_fg).into_any_element(),
                    })
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.select(Some(conv), channel.clone(), window, cx);
                        this.end_search(window, cx);
                    }))
            })
            .collect::<Vec<_>>();
        let words: Vec<_> = query.split_whitespace().collect();
        let messages = self.found.iter().enumerate().map(|(i, m)| {
            let of = match &m.channel {
                Some(ch) => format!("{} · #{ch}", self.conv_title(&m.conv)),
                None => self.conv_title(&m.conv),
            };
            let from = if m.outgoing {
                t!("You").into()
            } else {
                self.name_of(&m.from)
            };
            let small = || div().text_xs().text_color(p.muted_fg);
            let m = m.clone();
            nav_row(("found", i), self.marked == Some(m.id), p)
                .h_auto()
                .py_1p5()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(small().flex_1().min_w_0().truncate().child(of))
                                .child(small().flex_none().child(fmt_time(m.ts))),
                        )
                        .child(
                            div()
                                .truncate()
                                .child(format!("{from}: {}", messages::excerpt(&m, &words))),
                        ),
                )
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| this.go_to(&m, window, cx)),
                )
        });
        Some(
            v_flex()
                .when(nothing, |d| {
                    d.child(
                        div()
                            .px_2()
                            .py_3()
                            .text_sm()
                            .text_color(p.muted_fg)
                            .child(t!("Nothing found.")),
                    )
                })
                .children(named)
                .when(!self.found.is_empty(), |d| {
                    d.child(section(t!("Messages"), p))
                })
                .children(messages),
        )
    }
}
