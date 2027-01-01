//! The sidebar: requests, direct messages, groups with their channels, and
//! our own state.

use super::*;
use gpui::{KeyDownEvent, ScrollStrategy};
use gpui_component::menu::ContextMenuExt;
use gpui_component::{VirtualListScrollHandle, v_virtual_list};
use std::cell::Cell;
use std::rc::Rc;

pub(super) const SIDEBAR_W: f32 = 288.;
/// Height of a row with a face, for one line of text or two.
const FACE_ROW: f32 = 48.;
const TITLE_ROW: f32 = 52.;
const MORE_ROW: f32 = 36.;
/// Requests and contacts shown until all are asked for: what comes after them
/// stays within reach, however many they are.
const FEW_REQUESTS: usize = 3;
const FEW_PEOPLE: std::ops::RangeInclusive<usize> = 3..=12;
/// What the sidebar always has above and below the list.
const AROUND: f32 = 180.;
/// The title of the groups, kept in sight below the list.
const BELOW: f32 = 44.;
/// With more groups than that, they start folded.
const OPEN_GROUPS: usize = 8;

/// The parts of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Section {
    Requests,
    People,
    Groups,
    Messages,
}

/// A line of the list. Only those on screen are drawn, so each says how high
/// it is.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    /// `folds`: some are left out until all are asked for.
    Title {
        of: Section,
        folds: bool,
    },
    Nothing(SharedString),
    /// No more requests come in.
    Full,
    /// Those left out, and their unread messages.
    More {
        of: Section,
        count: usize,
        unread: u32,
    },
    Request(ConvId),
    Person(IdentityKey),
    Group(GroupId),
    Channel(GroupId, usize),
    Voice(GroupId, usize),
    InVoice(GroupId, IdentityKey),
    /// A person or a channel that the search finds, and its name.
    Named(usize, ConvId, Option<String>, String),
    /// A message that it finds.
    Found(usize),
    /// Below the last one.
    End,
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Self::Title { .. } => TITLE_ROW,
            Self::Request(_) | Self::Person(_) => FACE_ROW,
            Self::Group(_) => 40.,
            Self::More { .. } => MORE_ROW,
            Self::Nothing(_) | Self::Channel(..) | Self::Voice(..) => 34.,
            Self::InVoice(..) => 30.,
            Self::Named(..) => 38.,
            Self::Found(_) => 54.,
            Self::Full => 58.,
            Self::End => 8.,
        }
    }
}

/// The list and what is unfolded in it.
pub(super) struct Nav {
    scroll: VirtualListScrollHandle,
    whole: HashSet<Section>,
    /// The open conversation is to be scrolled to.
    reveal: Cell<bool>,
    /// The height of the window.
    window: Cell<Pixels>,
    /// The title of the groups was drawn below the list.
    below: Cell<bool>,
}

impl Default for Nav {
    fn default() -> Self {
        Self {
            scroll: VirtualListScrollHandle::new(),
            whole: HashSet::new(),
            reveal: false.into(),
            window: px(0.).into(),
            below: false.into(),
        }
    }
}

impl Nav {
    pub(super) fn reveal(&self) {
        self.reveal.set(true);
    }

    /// Learn how much the window can show.
    pub(super) fn fit(&self, window: &Window) {
        self.window.set(window.viewport_size().height);
    }

    pub(super) fn to_top(&self) {
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
    }
}

/// The first of `all`, and `open` wherever it is, then those left out. One is
/// never left out alone: it would take its own place.
fn few<T: Copy + PartialEq>(all: &[T], count: usize, open: Option<T>) -> (Vec<T>, Vec<T>) {
    if all.len() <= count + 1 {
        return (all.to_vec(), Vec::new());
    }
    let (first, rest) = all.split_at(count);
    let (kept, left): (Vec<T>, Vec<T>) = rest.iter().partition(|c| Some(**c) == open);
    ([first, &kept].concat(), left)
}

/// How many contacts to show in a list that high, for the groups after them,
/// `groups` high with all their channels, to have what they need of it, or half.
fn people_beside(groups: f32, list: f32) -> usize {
    let room = (list - groups).max(list / 2.) - TITLE_ROW - MORE_ROW;
    // what is below zero becomes zero
    ((room / FACE_ROW) as usize).clamp(*FEW_PEOPLE.start(), *FEW_PEOPLE.end())
}

/// The one after `open` among `count`, or before it, round the ends.
fn beside(open: Option<usize>, count: usize, after: bool) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match (open, after) {
        (Some(i), true) if i < last => i + 1,
        (Some(i), false) if i > 0 => i - 1,
        (_, true) => 0,
        (_, false) => last,
    })
}

impl HearthApp {
    pub(super) fn render_sidebar(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        v_flex()
            .size_full()
            .bg(p.side)
            .border_r_1()
            .border_color(p.side_border)
            .child(match (self.titled, &self.relay) {
                _ if !self.relay_bar && (self.relay.is_some() || self.several_relays) => h_flex()
                    .h(scaled(if self.titled { 48. } else { 56. }))
                    .flex_none()
                    .px_2()
                    .child(self.start.relay_menu.clone()),
                (_, Some(_)) => h_flex()
                    .h(scaled(if self.titled { 48. } else { 56. }))
                    .flex_none()
                    .px_4()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.side_fg)
                            .child(self.relay_title()),
                    ),
                (true, None) => div().h_3(),
                (false, None) => h_flex()
                    .h(scaled(56.))
                    .flex_none()
                    .px_4()
                    .gap_2()
                    .child(super::parts::mark(24., p.side_fg))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.side_fg)
                            .child("Hearth"),
                    ),
            })
            .child(self.render_search(cx))
            .child(self.render_nav(p, cx))
            .children(self.call.as_ref().map(|c| self.render_call_panel(c, p, cx)))
            .children(self.render_reminder(p, cx))
            .child(self.render_user_panel(p, cx))
    }

    /// When something was last said there.
    fn last(&self, conv: &ConvId) -> u64 {
        let last = self.history.get(conv).and_then(|h| h.last());
        last.map_or(0, |m| m.ts)
    }

    fn unread_in(&self, conv: &ConvId) -> u32 {
        match conv {
            ConvId::Direct(id) => self.contacts.get(id).map_or(0, |c| c.unread),
            ConvId::Group(g) => self.groups.get(g).map_or(0, |g| g.unread),
        }
    }

    /// Strangers who wrote, and the groups they invite us to, the last first.
    pub(super) fn requests(&self) -> Vec<ConvId> {
        let people = self.contacts.values().filter(|c| !c.accepted);
        let people = people.map(|c| ConvId::Direct(c.id));
        let groups = self.groups.values().filter(|g| !g.accepted);
        let mut all: Vec<_> = people.chain(groups.map(|g| ConvId::Group(g.id))).collect();
        all.sort_by_key(|c| std::cmp::Reverse(self.last(c)));
        all
    }

    /// With many groups, only the open one shows its channels at first.
    pub(super) fn fold_groups(&mut self) {
        let accepted = self.groups.values().filter(|g| g.accepted);
        let all: BTreeSet<_> = accepted.map(|g| g.id).collect();
        if all.len() > OPEN_GROUPS {
            self.collapsed = all;
        }
    }

    /// The conversations, or what the search finds in their place.
    fn rows(&self, cx: &App) -> Vec<Row> {
        let mut rows = self.found_rows(cx).unwrap_or_else(|| {
            let mut rows = Vec::new();
            let requests = self.requests();
            if !requests.is_empty() {
                self.fold(Section::Requests, &requests, FEW_REQUESTS, &mut rows);
                if requests.len() >= REQUESTS_MAX {
                    // under the title
                    rows.insert(1, Row::Full);
                }
            }
            let accepted = self.contacts.values().filter(|c| c.accepted);
            let mut people: Vec<_> = accepted.collect();
            people.sort_by_cached_key(|c| {
                let last = self.last(&ConvId::Direct(c.id));
                (std::cmp::Reverse((c.pinned, last)), c.name.to_lowercase())
            });
            let people: Vec<_> = people.iter().map(|c| ConvId::Direct(c.id)).collect();
            let count = self.people_shown(requests.len(), cx);
            self.fold(Section::People, &people, count, &mut rows);
            if people.is_empty() {
                rows.push(Row::Nothing(t!("No contacts yet.").into()));
            }
            self.group_rows(&mut rows);
            rows
        });
        rows.push(Row::End);
        rows
    }

    /// How many contacts leave the groups in sight. Neither what is folded nor
    /// a call changes it: nothing moves under the pointer.
    fn people_shown(&self, requests: usize, cx: &App) -> usize {
        let window = self.nav.window.get() / scaled_px(1., cx);
        let requests = match requests {
            0 => 0.,
            n => TITLE_ROW + n.min(FEW_REQUESTS + 1) as f32 * FACE_ROW,
        };
        let groups = self.groups.values().filter(|g| g.accepted);
        let group = |g: &GroupView| {
            let lines = g.channels.len() + g.rooms.len();
            Row::Group(g.id).height() + lines as f32 * Row::Voice(g.id, 0).height()
        };
        let groups = TITLE_ROW + groups.map(group).sum::<f32>();
        people_beside(groups, window - AROUND - requests)
    }

    /// The title of `of` and the first `count` of `all`, or all of them once
    /// asked for.
    fn fold(&self, of: Section, all: &[ConvId], count: usize, rows: &mut Vec<Row>) {
        let (some, left) = few(all, count, self.current);
        let folds = !left.is_empty();
        let whole = folds && self.nav.whole.contains(&of);
        rows.push(Row::Title { of, folds });
        let shown = if whole { all } else { &some };
        rows.extend(shown.iter().map(|c| match (of, *c) {
            (Section::People, ConvId::Direct(id)) => Row::Person(id),
            (_, conv) => Row::Request(conv),
        }));
        if folds && !whole {
            let unread = left.iter().map(|c| self.unread_in(c)).sum();
            let count = left.len();
            rows.push(Row::More { of, count, unread });
        }
    }

    fn group_rows(&self, rows: &mut Vec<Row>) {
        rows.push(Row::Title {
            of: Section::Groups,
            folds: false,
        });
        let accepted = self.groups.values().filter(|g| g.accepted);
        let mut groups: Vec<_> = accepted.collect();
        groups.sort_by_cached_key(|g| (!g.pinned, g.name.to_lowercase()));
        if groups.is_empty() {
            rows.push(Row::Nothing(t!("No groups.").into()));
        }
        for g in groups {
            rows.push(Row::Group(g.id));
            if !self.collapsed.contains(&g.id) {
                rows.extend((0..g.channels.len()).map(|i| Row::Channel(g.id, i)));
                for (i, room) in g.rooms.iter().enumerate() {
                    rows.push(Row::Voice(g.id, i));
                    rows.extend(room.people.iter().map(|m| Row::InVoice(g.id, *m)));
                }
            }
        }
    }

    /// Whether a row is the open conversation.
    fn is_open(&self, row: &Row) -> bool {
        match row {
            Row::Request(conv) => self.current == Some(*conv),
            Row::Person(id) => self.current == Some(ConvId::Direct(*id)),
            Row::Channel(g, i) => {
                let channel = self.groups.get(g).and_then(|g| g.channels.get(*i));
                self.current == Some(ConvId::Group(*g))
                    && self.channel.as_ref() == channel.map(|c| &c.name)
            }
            _ => false,
        }
    }

    fn render_nav(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let rows = Rc::new(self.rows(cx));
        if self.nav.reveal.take()
            && let Some(ix) = rows.iter().position(|r| self.is_open(r))
        {
            self.nav.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        let below = self.groups_below(&rows, cx);
        self.nav.below.set(below.is_some());
        let sizes = rows
            .iter()
            .map(|r| gpui::size(px(0.), scaled_px(r.height(), cx)));
        let sizes = Rc::new(sizes.collect());
        let list = v_virtual_list(cx.entity(), "nav", sizes, move |this, range, _, cx| {
            let first = range.start;
            let last = rows.len() - 2; // before the end
            let rows = rows[range].iter().enumerate();
            let draw = |(i, r): (usize, &Row)| {
                div()
                    .w_full()
                    .h(scaled(r.height()))
                    .px_2()
                    .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                        this.nav_key(first + i, last, e, window, cx)
                    }))
                    .children(this.render_nav_row(r, p, cx))
            };
            rows.map(draw).collect()
        });
        let list = div()
            .id("conversations")
            .role(Role::ListBox)
            .aria_label(t!("Conversations"))
            .relative()
            .flex_1()
            .min_h_0()
            .child(list.track_scroll(&self.nav.scroll))
            .vertical_scrollbar(&self.nav.scroll);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(list)
            .children(below.map(|top| self.render_groups_below(top, p, cx)))
    }

    /// Where the title of the groups is in the list, when it is further down than
    /// what is on screen.
    fn groups_below(&self, rows: &[Row], cx: &App) -> Option<Pixels> {
        let groups = |r: &Row| matches!(r, Row::Title { of, .. } if *of == Section::Groups);
        let ix = rows.iter().position(groups)?;
        let top = rows[..ix].iter().map(|r| scaled_px(r.height(), cx)).sum();
        let seen = self.nav.scroll.bounds().size.height;
        let taken = match self.nav.below.get() {
            true => scaled_px(BELOW, cx),
            false => px(0.),
        };
        let end = top + scaled_px(TITLE_ROW, cx) + self.nav.scroll.offset().y;
        // nothing is known of the list before it is drawn
        (seen > px(0.) && end > seen + taken).then_some(top)
    }

    /// The groups are one click away, however long what comes before them is.
    fn render_groups_below(&self, top: Pixels, p: Pal, cx: &mut Context<Self>) -> Div {
        let groups = self.groups.values().filter(|g| g.accepted);
        let unread = groups.map(|g| g.unread).sum();
        let label = t!("Groups");
        let row = nav_row("groups-below", with_unread(&label, unread), false, p)
            .role(Role::Button)
            .h_full()
            .font_weight(FontWeight::MEDIUM)
            .child(div().flex_1().child(label))
            .when(unread > 0, |d| d.child(count_pill(unread, p)))
            .child(icon(I::ChevronDown, 14., p.muted_fg))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.nav.scroll.set_offset(gpui::point(px(0.), -top));
                cx.notify();
            }));
        div()
            .h(scaled(BELOW))
            .flex_none()
            .p_1()
            .px_2()
            .border_t_1()
            .border_color(p.side_border)
            .child(row)
    }

    /// The arrows go from a row to the next, also to one out of sight.
    fn nav_key(
        &self,
        at: usize,
        last: usize,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = match e.keystroke.key.as_str() {
            _ if e.keystroke.modifiers.modified() => return,
            "up" if at > 0 => at - 1,
            "down" if at < last => at + 1,
            _ => return,
        };
        cx.stop_propagation();
        // Tab stops are those drawn: draw it first
        self.nav
            .scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
        window.on_next_frame(move |window, cx| match next < at {
            true => window.focus_prev(cx),
            false => window.focus_next(cx),
        });
    }

    /// Open the conversation above or below in the list, round its ends.
    pub(super) fn next_conversation(
        &mut self,
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.rows(cx);
        let opens = |r: &&Row| matches!(r, Row::Request(_) | Row::Person(_) | Row::Channel(..));
        let rows: Vec<_> = rows.iter().filter(opens).collect();
        let open = rows.iter().position(|r| self.is_open(r));
        let Some(next) = beside(open, rows.len(), down) else {
            return;
        };
        let (conv, channel) = match rows[next] {
            Row::Request(conv @ ConvId::Group(g)) => {
                let g = self.groups.get(g);
                (*conv, g.and_then(|g| g.first_channel()))
            }
            Row::Request(conv) => (*conv, None),
            Row::Person(id) => (ConvId::Direct(*id), None),
            Row::Channel(g, i) => {
                let name = self.groups.get(g).and_then(|g| g.channels.get(*i));
                (ConvId::Group(*g), name.map(|c| c.name.clone()))
            }
            _ => return,
        };
        self.select(Some(conv), channel, window, cx);
    }

    /// Nothing for what went since the list was made.
    fn render_nav_row(&self, row: &Row, p: Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(match row {
            Row::Title { of, folds } => self.render_title(*of, *folds, p, cx).into_any_element(),
            Row::Nothing(text) => h_flex()
                .h_full()
                .px_2()
                .text_sm()
                .text_color(p.muted_fg)
                .child(text.clone())
                .into_any_element(),
            Row::Full => h_flex()
                .h_full()
                .px_2()
                .gap_2()
                .text_xs()
                .text_color(p.warning)
                .child(icon(I::CircleAlert, 14., p.warning).flex_none())
                .child(div().flex_1().min_w_0().child(t!(
                    "%{max} requests are waiting: new ones are turned away until you \
                     accept or refuse some.",
                    max = REQUESTS_MAX
                )))
                .into_any_element(),
            Row::More { of, count, unread } => self
                .render_more(*of, *count, *unread, p, cx)
                .into_any_element(),
            Row::Request(conv) => self.render_request_row(*conv, p, cx)?.into_any_element(),
            Row::Person(id) => {
                let c = self.contacts.get(id)?;
                self.render_person(c, p, cx).into_any_element()
            }
            Row::Group(g) => {
                let g = self.groups.get(g)?;
                self.render_group(g, p, cx).into_any_element()
            }
            Row::Channel(g, i) => {
                let channel = self.groups.get(g)?.channels.get(*i)?;
                self.render_channel(*g, *i, channel, self.is_open(row), p, cx)
                    .into_any_element()
            }
            Row::Voice(g, i) => {
                let room = self.groups.get(g)?.rooms.get(*i)?;
                self.render_room(*g, *i, room, p, cx).into_any_element()
            }
            Row::InVoice(g, m) => self.render_in_voice(g, m, p, cx).into_any_element(),
            Row::Named(i, conv, channel, name) => self
                .render_named(*i, *conv, channel.clone(), name.clone(), p, cx)
                .into_any_element(),
            Row::Found(i) => {
                let m = self.found.get(*i)?;
                self.render_found(*i, m, p, cx).into_any_element()
            }
            Row::End => return None,
        })
    }

    fn unfold(&mut self, of: Section, cx: &mut Context<Self>) {
        if !self.nav.whole.remove(&of) {
            self.nav.whole.insert(of);
        }
        cx.notify();
    }

    /// The name of a part, and what can be added to it. A click on that of a
    /// long one shows all of it, or the first ones again.
    fn render_title(&self, of: Section, folds: bool, p: Pal, cx: &mut Context<Self>) -> Div {
        let context = Some("HearthApp");
        let button = |id, icon| Button::new(id).icon(icon).quiet(p).small();
        let (label, button) = match of {
            Section::Requests => {
                let refuse = button("refuse-all", I::Trash).tooltip(t!("Refuse all…"));
                let refuse = refuse.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_modal(Modal::RefuseAll(this.requests()), window, cx)
                }));
                (
                    t!("Requests"),
                    (self.requests().len() > 1).then_some(refuse),
                )
            }
            Section::People => {
                let add = button("add-contact", I::Plus);
                let add = add.tooltip_with_action(t!("Add contact"), &AddContact, context);
                let add = add.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_add_contact(None, window, cx)
                }));
                (t!("Direct messages"), Some(add))
            }
            Section::Groups => {
                let add = button("add-group", I::Plus);
                let add = add.tooltip_with_action(t!("New group"), &NewGroup, context);
                let add =
                    add.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_new_group(window, cx)
                    }));
                (t!("Groups"), Some(add))
            }
            Section::Messages => (t!("Messages"), None),
        };
        let arrow = match self.nav.whole.contains(&of) {
            true => I::ChevronDown,
            false => I::ChevronRight,
        };
        let name = h_flex()
            .id(("title", of as usize))
            .gap_1()
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.muted_fg)
            .role(Role::Heading)
            .aria_label(label.clone())
            .child(label.clone())
            .when(folds, |d| {
                d.pressable(Role::Button, label, p)
                    .aria_expanded(self.nav.whole.contains(&of))
                    .cursor_pointer()
                    .hover(move |s| s.text_color(p.side_fg))
                    .child(icon(arrow, 14., p.muted_fg))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.unfold(of, cx)))
            });
        h_flex()
            .h_full()
            .pl_2()
            .pr(px(6.))
            .pt_4()
            .pb_1()
            .justify_between()
            .child(name)
            .children(button)
    }

    fn render_more(
        &self,
        of: Section,
        count: usize,
        unread: u32,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let label = t!("%{n} more", n = count);
        let name = with_unread(&label, unread);
        nav_row(("more", of as usize), name, false, p)
            .role(Role::Button)
            .h_full()
            .gap_3()
            .text_color(p.muted_fg)
            .child(h_flex().w(px(32.)).justify_center().child(icon(
                I::ChevronDown,
                14.,
                p.muted_fg,
            )))
            .child(div().flex_1().child(label))
            .when(unread > 0, |d| d.child(count_pill(unread, p)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.unfold(of, cx)))
    }

    fn render_request_row(
        &self,
        conv: ConvId,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let (id, face, name, channel, unread) = match conv {
            ConvId::Direct(id) => {
                let c = self.contacts.get(&id)?;
                let face = self.face(&id, 32.).into_any_element();
                (hex(&id), face, c.name.clone(), None, c.unread)
            }
            ConvId::Group(id) => {
                let g = self.groups.get(&id)?;
                let channel = g.first_channel();
                let face = self.group_face(&id, 32., p);
                (hex(&id), face, g.name.clone(), channel, g.unread)
            }
        };
        let row = nav_row(
            ElementId::Name(format!("r-{id}").into()),
            with_unread(&name, unread),
            self.current == Some(conv),
            p,
        );
        Some(
            row.h_full()
                .gap_3()
                .child(face)
                .child(div().flex_1().min_w_0().truncate().child(name))
                .when(unread > 0, |d| d.child(count_pill(unread, p)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.select(Some(conv), channel.clone(), window, cx);
                })),
        )
    }

    /// Someone's name and what they say of themselves, then what was last said
    /// with them and when.
    fn last_said(&self, c: &ContactView, p: Pal) -> Div {
        let last = self
            .history
            .get(&ConvId::Direct(c.id))
            .and_then(|h| h.last());
        let text = last.map(|m| match (m.call, m.outgoing) {
            (Some(end), _) => messages::call_name(end, m.outgoing).to_string(),
            (None, true) => t!("You: %{text}", text = messages::excerpt(m, &[])).into(),
            (None, false) => messages::excerpt(m, &[]),
        });
        let status = c.status.as_ref().map(|s| s.text.clone());
        let typing = self.who_types(ConvId::Direct(c.id), None);
        let text = typing.or(text);
        // it takes the second line while there is nothing else to show there
        let (beside, below) = match text {
            Some(text) => (status, Some(text)),
            None => (None, status),
        };
        let name = h_flex()
            .gap_1p5()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(c.unread > 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(c.name.clone()),
            )
            .child(
                small(beside.unwrap_or_default(), p)
                    .font_weight(FontWeight::NORMAL)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .children(last.map(|m| {
                small(fmt_when(m.ts), p)
                    .font_weight(FontWeight::NORMAL)
                    .flex_none()
            }));
        status::two_lines(name, below, p)
    }

    fn render_person(&self, c: &ContactView, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let id = c.id;
        let selected = self.current == Some(ConvId::Direct(id));
        let around = if selected { p.side_active } else { p.side };
        let there = status::presence_name(self.presence_of(&id)).map(|t| t.to_string());
        let status = c.status.as_ref().map(|s| s.text.clone());
        let said = [Some(with_unread(&c.name, c.unread)), there, status];
        let said: Vec<_> = said.into_iter().flatten().collect();
        nav_row(
            ElementId::Name(format!("c-{}", hex(&id)).into()),
            said.join(", "),
            selected,
            p,
        )
        .h_full()
        .gap_3()
        .child(self.present_face(&id, 32., around, p))
        .child(self.last_said(c, p))
        .when(c.pinned, |d| d.child(icon(I::Pin, 14., p.muted_fg)))
        .children(self.alerts_mark(&ConvId::Direct(id), p))
        .when(c.unread > 0, |d| d.child(count_pill(c.unread, p)))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.select(Some(ConvId::Direct(id)), None, window, cx);
        }))
        .context_menu(self.conversation_menu(ConvId::Direct(id), cx))
    }

    fn render_group(&self, group: &GroupView, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let g = group.id;
        let open = !self.collapsed.contains(&g);
        let hover = p.side_active.opacity(0.6);
        let online = self.online_in(group).len();
        let talking = group.talking().count();
        let count = |mark: AnyElement, n: usize| {
            let n = small(n.to_string(), p);
            h_flex().flex_none().gap_1().child(mark).child(n)
        };
        h_flex()
            .id(ElementId::Name(format!("g-{}", hex(&g)).into()))
            .pressable(Role::Button, with_unread(&group.name, group.unread), p)
            .aria_expanded(open)
            .gap_1p5()
            .px_2()
            .h_full()
            .rounded(p.radius)
            .cursor_pointer()
            .text_sm()
            .font_weight(match group.unread {
                0 => FontWeight::MEDIUM,
                _ => FontWeight::SEMIBOLD,
            })
            .text_color(p.side_fg)
            .hover(move |s| s.bg(hover))
            .child(icon(
                if open {
                    I::ChevronDown
                } else {
                    I::ChevronRight
                },
                14.,
                p.muted_fg,
            ))
            .when(group.picture.is_some(), |d| {
                d.child(self.group_face(&g, 20., p))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(group.name.clone()),
            )
            // open, the channels show it, and who is there
            .when(!open && talking > 0, |d| {
                let mark = icon(I::AudioLines, 14., p.success).into_any_element();
                d.child(count(mark, talking))
            })
            .when(online > 0, |d| {
                d.child(count(dot(p.success, 7.).into_any_element(), online))
            })
            .when(group.pinned, |d| d.child(icon(I::Pin, 14., p.muted_fg)))
            .children(self.alerts_mark(&ConvId::Group(g), p))
            .when(!open && group.unread > 0, |d| {
                d.child(count_pill(group.unread, p))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.collapsed.remove(&g) {
                    this.collapsed.insert(g);
                }
                cx.notify();
            }))
            .context_menu(self.conversation_menu(ConvId::Group(g), cx))
    }

    fn render_channel(
        &self,
        g: GroupId,
        i: usize,
        channel: &ChannelView,
        selected: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let closed = channel.read != Access::Everyone;
        let channel = channel.name.clone();
        let unread = self.unread_there(&ConvId::Group(g), Some(&channel));
        let menu = self.channel_menu(g, &channel, cx);
        let id = ElementId::Name(format!("ch-{}-{i}", hex(&g)).into());
        nav_row(id, with_unread(&channel, unread), selected, p)
            .ml_3()
            .h_full()
            .child(icon(I::Hash, 16., p.muted_fg))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(unread > 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(channel.clone()),
            )
            .when(closed, |d| d.child(icon(I::Lock, 12., p.muted_fg)))
            .when(unread > 0, |d| d.child(count_pill(unread, p)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.select(Some(ConvId::Group(g)), Some(channel.clone()), window, cx);
            }))
            .context_menu(menu)
    }

    /// A voice room of a group.
    fn render_room(
        &self,
        group: GroupId,
        i: usize,
        room: &RoomView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let conv = ConvId::Group(group);
        let here = |c: &CallView| c.conv == conv && c.room.as_ref() == Some(&room.name);
        let inside = self.call.as_ref().is_some_and(here);
        let id = ElementId::Name(format!("v-{}-{i}", hex(&group)).into());
        let color = match room.people.is_empty() {
            true => p.muted_fg,
            false => p.success,
        };
        let said = match room.people.len() {
            0 => format!("{}, {}", t!("Voice"), room.name),
            n => format!("{}, {}, {n}", t!("Voice"), room.name),
        };
        nav_row(id, said, inside, p)
            .ml_3()
            .h_full()
            .child(icon(I::AudioLines, 16., color))
            .child(div().flex_1().min_w_0().truncate().child(room.name.clone()))
            .when(room.enter != Access::Everyone, |d| {
                d.child(icon(I::Lock, 12., p.muted_fg))
            })
            .when(!room.people.is_empty(), |d| {
                d.child(small(room.people.len().to_string(), p))
            })
            .on_click(self.enters(
                Command::JoinRoom {
                    group,
                    room: room.name.clone(),
                },
                cx,
            ))
    }

    /// Someone in it.
    fn render_in_voice(
        &self,
        g: &GroupId,
        id: &IdentityKey,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let speaking = self.level_of(id) > SPEAKING;
        let hover = p.side_active.opacity(0.6);
        let who = h_flex()
            .gap_2()
            .h_full()
            .child(self.voice_face(id, 22., speaking, p))
            .child(div().min_w_0().truncate().child(self.name_of(id)));
        self.person(format!("in-voice-{}-{}", hex(g), hex(id)), *id, who, cx)
            // the face lines up with the names of the channels
            .pl(px(42.))
            .h_full()
            .rounded(p.radius)
            .hover(move |s| s.bg(hover))
            .text_sm()
            .text_color(if speaking { p.side_fg } else { p.muted_fg })
    }

    /// What to call the relay: its name, or else its address.
    pub(super) fn relay_title(&self) -> SharedString {
        let host = |r: &Relay| {
            r.addr
                .rsplit_once(':')
                .map_or("", |(host, _)| host)
                .to_string()
        };
        match (self.relay_names.shown(), &self.relay) {
            (Some(name), _) => name.to_string().into(),
            (None, Some(relay)) => host(relay).into(),
            (None, None) => t!("No relay set").into(),
        }
    }

    /// How the connection is, and its color.
    pub(super) fn status(&self, p: Pal) -> (Hsla, String) {
        match &self.conn {
            _ if self.removed => (p.danger, t!("Offline · removed").into()),
            ConnState::Connecting { .. } if let Some(door) = self.outside_status() => {
                (p.warning, door.into())
            }
            ConnState::Connected { rtt_ms, tcp: false } => {
                (p.success, t!("Online · %{ms} ms", ms = rtt_ms).into())
            }
            // UDP blocked: it works, but say why calls may lag
            ConnState::Connected { rtt_ms, tcp: true } => {
                (p.success, t!("Online · %{ms} ms · TCP", ms = rtt_ms).into())
            }
            ConnState::Connecting { .. } if self.relay.is_none() => {
                (p.warning, t!("No relay set").into())
            }
            ConnState::Connecting { .. } => (p.warning, t!("Connecting…").into()),
            ConnState::Offline { retry_in_ms, .. } => (
                p.danger,
                match retry_in_ms {
                    Some(ms) => t!("Offline · retrying in %{n} s", n = ms.div_ceil(1000)).into(),
                    None => t!("In use on another device").into(),
                },
            ),
        }
    }

    /// Try again now, while offline.
    pub(super) fn reconnect_button(&self, p: Pal, cx: &mut Context<Self>) -> Option<Button> {
        let offline = matches!(self.conn, ConnState::Offline { .. }) && !self.removed;
        offline.then(|| {
            Button::new("reconnect")
                .icon(I::RefreshCw)
                .quiet(p)
                .tooltip(t!("Reconnect"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.client.reconnect_now()))
        })
    }

    fn render_user_panel(&self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let (color, status) = self.status(p);
        let speaking = self.level_of(&self.me) > SPEAKING;
        let face = self.face(&self.me, 32.);
        let face = status::marked(face, 32., p.card, |width| Some(dot(color, width)));
        let face = voice_ring(face, speaking, p);
        // the delay is of no use every day: it shows under the pointer, and in
        // the settings
        let about = self.own_state().unwrap_or_else(|| match self.conn {
            ConnState::Connected { .. } if !self.removed => t!("Online").into(),
            _ => status.clone(),
        });
        let reconnect = self.reconnect_button(p, cx);
        let offline = reconnect.is_some();
        let me = self
            .status_button(face, about, status, p, cx)
            .into_any_element();
        h_flex()
            .h(scaled(64.))
            .flex_none()
            .bg(p.card)
            // the face lines up with those above
            .pl_2()
            .pr(px(10.))
            .gap_1()
            .border_t_1()
            .border_color(p.side_border)
            .child(div().flex_1().min_w_0().child(me))
            .children(reconnect)
            .child(
                Button::new("do-not-disturb")
                    .icon(if self.alerts.do_not_disturb {
                        I::BellOff
                    } else {
                        I::Bell
                    })
                    .quiet(p)
                    .tooltip(if self.alerts.do_not_disturb {
                        t!("Do not disturb is on: no notifications, calls do not ring")
                    } else {
                        t!("Do not disturb")
                    })
                    .on_click(self.sends(Command::SetAlerts(AlertSettings {
                        do_not_disturb: !self.alerts.do_not_disturb,
                        ..self.alerts
                    }))),
            )
            // offline, the button above takes its place: what is said there
            // needs the room
            .when(!offline, |d| {
                let invite = Button::new("invite").icon(I::UserPlus).quiet(p);
                d.child(invite.tooltip(t!("Invite a friend")).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.open_invite(window, cx)),
                ))
            })
            .child(
                div()
                    .relative()
                    .child(
                        Button::new("settings")
                            .icon(I::Settings)
                            .quiet(p)
                            .tooltip_with_action(t!("Settings"), &OpenSettings, Some("HearthApp"))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.open_settings(window, cx)
                            })),
                    )
                    // people wait for our answer
                    .when(self.door.waiting > 0, |d| {
                        d.child(div().absolute().top_0().right_0().child(dot(p.primary, 8.)))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{beside, few, people_beside};

    #[test]
    fn after_the_last_conversation_comes_the_first() {
        assert_eq!(beside(Some(0), 3, true), Some(1));
        assert_eq!(beside(Some(2), 3, true), Some(0));
        assert_eq!(beside(Some(0), 3, false), Some(2));
        assert_eq!(beside(None, 3, true), Some(0));
        assert_eq!(beside(None, 3, false), Some(2));
        assert_eq!(beside(None, 0, true), None);
    }

    #[test]
    fn a_long_list_shows_its_first_ones_and_the_open_one() {
        let all: Vec<u8> = (0..10).collect();
        assert_eq!(few(&all, 3, None), (vec![0, 1, 2], (3..10).collect()));
        let (shown, left) = few(&all, 3, Some(7));
        assert_eq!((shown, left), (vec![0, 1, 2, 7], vec![3, 4, 5, 6, 8, 9]));
        assert_eq!(few(&all, 3, Some(1)).0, [0, 1, 2]);
        // not one row to say that there is one more
        assert_eq!(few(&all[..4], 3, None), (vec![0, 1, 2, 3], vec![]));
        assert_eq!(few(&all[..5], 3, None), (vec![0, 1, 2], vec![3, 4]));
    }

    #[test]
    fn contacts_leave_half_of_the_list_to_the_groups_that_need_it() {
        // a small window, the usual one, a large one
        assert_eq!(people_beside(2_000., 300.), 3);
        assert_eq!(people_beside(2_000., 580.), 4);
        assert_eq!(people_beside(2_000., 870.), 7);
        assert_eq!(people_beside(2_000., 2_000.), 12);
        // what the groups leave is theirs
        assert_eq!(people_beside(150., 580.), 7);
        // before the window is known
        assert_eq!(people_beside(0., -180.), 3);
    }
}
