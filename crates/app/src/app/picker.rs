//! Picks an emoji among all of them: by category, by name, or among those
//! used last.
//!
//! It is a view of its own, beside the panes: what happens in it does not
//! draw the conversation again. Only the lines on screen are drawn.

use super::*;
use emojis::{Emoji, EmojiVersion, Group, SkinTone};
use gpui::{
    Anchor, EventEmitter, Pixels, Point, ScrollStrategy, StyleRefinement, UniformListScrollHandle,
    anchored, deferred, uniform_list,
};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use std::ops::Range;
use std::sync::LazyLock;

/// Emojis in a line.
const COLUMNS: usize = 9;
/// Each side of an emoji's button, and the height of a title.
const CELL: f32 = 36.;
const PAD: f32 = 8.;
const WIDTH: f32 = COLUMNS as f32 * CELL + 2. * (PAD + 1.);
const HEIGHT: f32 = 420.;
/// Kept free around it.
const MARGIN: f32 = 8.;
/// How far above the click that opens it.
const ABOVE: f32 = 26.;
/// Emojis kept as used last: three lines.
const RECENT: usize = 3 * COLUMNS;
/// The latest emojis that the app's font has; systems lag behind Unicode too.
const LATEST: EmojiVersion = EmojiVersion::new(15, 0);
/// Skin tones, after the usual yellow.
const TONES: [SkinTone; 6] = [
    SkinTone::Default,
    SkinTone::Light,
    SkinTone::MediumLight,
    SkinTone::Medium,
    SkinTone::MediumDark,
    SkinTone::Dark,
];

/// The emojis offered, without their skin tones, category by category.
static ALL: LazyLock<Vec<&'static Emoji>> = LazyLock::new(|| {
    let of = |group| emojis::iter().filter(move |e: &&Emoji| e.group() == group);
    Group::iter()
        .flat_map(of)
        .filter(|e| e.emoji_version() <= LATEST)
        .collect()
});

fn title(group: Group) -> (&'static str, SharedString) {
    let (icon, name) = match group {
        Group::SmileysAndEmotion => ("😀", t!("Smileys and emotions")),
        Group::PeopleAndBody => ("👋", t!("People")),
        Group::AnimalsAndNature => ("🐻", t!("Animals and nature")),
        Group::FoodAndDrink => ("🍔", t!("Food and drink")),
        Group::TravelAndPlaces => ("🚗", t!("Travel and places")),
        Group::Activities => ("⚽", t!("Activities")),
        Group::Objects => ("💡", t!("Objects")),
        Group::Symbols => ("💠", t!("Symbols")),
        Group::Flags => ("🏁", t!("Flags")),
    };
    (icon, name.into())
}

/// How well a name matches `words`, all in lower case: the lowest is the best,
/// `None` if one of them is not in it.
fn rank(name: &str, words: &[String]) -> Option<u8> {
    let whole = words.join(" ");
    let parts = || name.split([' ', '_', '-', ':']);
    if name == whole {
        return Some(0);
    }
    let starts = |w: &String| parts().any(|p| p.starts_with(&w[..]));
    match () {
        _ if words.iter().all(|w| parts().any(|p| p == w)) => Some(1),
        _ if name.starts_with(&whole) => Some(2),
        _ if words.iter().all(starts) => Some(3),
        _ if words.iter().all(|w| name.contains(&w[..])) => Some(4),
        _ => None,
    }
}

/// The emojis whose name, or one of whose short names, has these words; the
/// best first.
fn find(text: &str) -> Vec<&'static Emoji> {
    let words: Vec<String> = (text.split(|c: char| c.is_whitespace() || "_-:".contains(c)))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let best = |e: &Emoji| {
        let name = rank(&e.name().to_lowercase(), &words);
        let short = e.shortcodes().filter_map(|s| rank(s, &words));
        name.into_iter().chain(short).min()
    };
    let mut found: Vec<_> = (ALL.iter()).filter_map(|e| Some((best(e)?, *e))).collect();
    found.sort_by_key(|(rank, _)| *rank); // stable: otherwise as listed
    found.into_iter().map(|(_, e)| e).collect()
}

/// The emojis with a short name that begins with `text`, or with a word that
/// does, and that name; the best first.
pub(super) fn begun(text: &str, max: usize) -> Vec<(&'static Emoji, &'static str)> {
    let words = [text.to_lowercase()];
    let best = |e: &'static Emoji| {
        let names = e.shortcodes().filter_map(|s| Some((rank(s, &words)?, s)));
        names.min_by_key(|(rank, name)| (*rank, name.len()))
    };
    let named = ALL.iter().filter_map(|e| Some((best(e)?, *e)));
    let mut found: Vec<_> = named.filter(|((rank, _), _)| *rank < 4).collect();
    found.sort_by_key(|((rank, name), _)| (*rank, name.len()));
    found.truncate(max);
    found.into_iter().map(|((_, name), e)| (e, name)).collect()
}

/// `e` with a skin tone, if it takes one.
fn toned(e: &'static Emoji, tone: u8) -> &'static Emoji {
    let tone = TONES
        .get(tone as usize)
        .copied()
        .unwrap_or(SkinTone::Default);
    e.with_skin_tone(tone).unwrap_or(e)
}

/// `emoji` becomes the one used last.
fn used(recent: &mut Vec<String>, emoji: &str) {
    recent.retain(|r| r != emoji);
    recent.insert(0, emoji.into());
    recent.truncate(RECENT);
}

/// A line of the list; they all have the same height.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Title(SharedString),
    /// Which of the emojis shown.
    Emojis(Range<usize>),
}

/// What the list shows.
#[derive(Default)]
struct Shown {
    emojis: Vec<&'static Emoji>,
    lines: Vec<Line>,
    /// The categories: an emoji for each, its name and its first line.
    categories: Vec<(&'static str, SharedString, usize)>,
}

impl Shown {
    /// All, after those used last.
    fn all(recent: &[String]) -> Self {
        let mut shown = Self::default();
        let recent = recent.iter().filter_map(|r| emojis::get(r));
        shown.add(("🕘", t!("Used last").into()), recent.collect());
        for group in Group::iter() {
            let of = ALL.iter().copied().filter(|e| e.group() == group);
            shown.add(title(group), of.collect());
        }
        shown
    }

    fn found(text: &str) -> Self {
        let mut shown = Self::default();
        shown.add_emojis(find(text));
        shown
    }

    fn add(&mut self, (icon, name): (&'static str, SharedString), emojis: Vec<&'static Emoji>) {
        if !emojis.is_empty() {
            self.categories.push((icon, name.clone(), self.lines.len()));
            self.lines.push(Line::Title(name));
            self.add_emojis(emojis);
        }
    }

    fn add_emojis(&mut self, emojis: Vec<&'static Emoji>) {
        let (start, end) = (self.emojis.len(), self.emojis.len() + emojis.len());
        self.emojis.extend(emojis);
        let lines = (start..end).step_by(COLUMNS);
        let lines = lines.map(|i| Line::Emojis(i..end.min(i + COLUMNS)));
        self.lines.extend(lines);
    }

    /// The category of a line.
    fn category_at(&self, line: usize) -> Option<usize> {
        self.categories.iter().rposition(|(_, _, at)| *at <= line)
    }
}

pub(super) enum PickerEvent {
    /// `more` if others may follow.
    Picked {
        emoji: String,
        more: bool,
    },
    /// To save.
    Changed(PickerSettings),
    Dismissed,
}

pub(super) struct Picker {
    search: Entity<InputState>,
    settings: PickerSettings,
    shown: Shown,
    scroll: UniformListScrollHandle,
    /// The one under the pointer, named below the list.
    hovered: Option<&'static Emoji>,
    /// The skin tones show in place of its name.
    tones: bool,
    _subs: [Subscription; 2],
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    fn new(settings: PickerSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search emojis")));
        search.update(cx, |s, cx| s.focus(window, cx));
        let typed = cx.subscribe_in(&search, window, |this, _, ev, window, cx| match ev {
            InputEvent::Change => this.look(cx),
            InputEvent::PressEnter { .. } => {
                let first = this.shown.emojis.first().copied();
                if let Some(e) = first.filter(|_| this.searches(cx)) {
                    this.pick(e, window, cx);
                }
            }
            _ => {}
        });
        // text fields are not views: nothing else tells of the cursor
        let drawn = cx.observe(&search, |_, _, cx| cx.notify());
        Self {
            search,
            shown: Shown::all(&settings.recent),
            settings,
            scroll: UniformListScrollHandle::new(),
            hovered: None,
            tones: false,
            _subs: [typed, drawn],
        }
    }

    fn searches(&self, cx: &App) -> bool {
        !self.search.read(cx).value().trim().is_empty()
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        self.shown = match self.search.read(cx).value().trim() {
            "" => Shown::all(&self.settings.recent),
            text => Shown::found(text),
        };
        self.hovered = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn pick(&mut self, e: &'static Emoji, window: &Window, cx: &mut Context<Self>) {
        used(&mut self.settings.recent, e.as_str());
        cx.emit(PickerEvent::Changed(self.settings.clone()));
        cx.emit(PickerEvent::Picked {
            emoji: e.as_str().into(),
            more: window.modifiers().shift,
        });
    }

    /// The first line in view.
    fn top_line(&self) -> usize {
        let scroll = self.scroll.0.borrow();
        let scrolled = -scroll.base_handle.offset().y / px(CELL);
        let going = scroll.deferred_scroll_to_item.map(|to| to.item_index);
        going.unwrap_or(scrolled as usize)
    }

    fn render_categories(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let current = self.shown.category_at(self.top_line());
        let categories = self.shown.categories.iter().enumerate();
        h_flex()
            .px(px(PAD))
            .pb_1()
            .justify_between()
            .children(categories.map(|(i, (icon, name, line))| {
                let (icon, name, line) = (*icon, name.clone(), *line);
                div()
                    .id(("category", i))
                    .pressable(Role::Button, name.clone(), p)
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .opacity(if current == Some(i) { 1. } else { 0.6 })
                    .when(current == Some(i), |d| d.bg(p.muted))
                    .hover(move |s| s.bg(p.muted).opacity(1.))
                    .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
                    .child(messages::emoji(icon))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.scroll.scroll_to_item_strict(line, ScrollStrategy::Top);
                        cx.notify();
                    }))
            }))
    }

    fn render_line(&self, line: usize, p: Pal, cx: &mut Context<Self>) -> Div {
        let row = h_flex().h(px(CELL)).px(px(PAD));
        let range = match &self.shown.lines[line] {
            Line::Title(name) => {
                return row
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.muted_fg)
                    .child(name.clone());
            }
            Line::Emojis(range) => range.clone(),
        };
        let first = self.searches(cx); // Enter takes it
        row.children(range.map(|i| {
            let e = toned(self.shown.emojis[i], self.settings.tone);
            div()
                .id(("emoji", i))
                .pressable(Role::Button, e.name(), p)
                .size(px(CELL))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .text_size(px(22.))
                .cursor_pointer()
                .when(first && i == 0, |d| d.bg(p.muted))
                .hover(move |s| s.bg(p.muted))
                .child(messages::emoji(e.as_str()))
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    match over {
                        true => this.hovered = Some(e),
                        false => drop(this.hovered.take_if(|h| *h == e)),
                    }
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.pick(e, window, cx);
                }))
        }))
    }

    /// The name of the emoji under the pointer, and the skin tones.
    fn render_footer(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let hand_of = |tone| toned(emojis::get("✋").expect("an emoji"), tone);
        let hand = |tone| messages::emoji(hand_of(tone).as_str());
        let tone_button = |id: &'static str, tone: u8| {
            div()
                .id((id, tone as usize))
                .pressable(Role::Button, hand_of(tone).name(), p)
                .size(px(30.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |s| s.bg(p.muted))
                .child(hand(tone))
        };
        let footer = h_flex()
            .h(px(44.))
            .flex_none()
            .px(px(PAD))
            .gap_1()
            .border_t_1()
            .border_color(p.border);
        if self.tones {
            return footer
                .justify_end()
                .children((0..TONES.len() as u8).map(|tone| {
                    tone_button("tone", tone)
                        .when(tone == self.settings.tone, |d| d.bg(p.muted))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.settings.tone = tone;
                            this.tones = false;
                            cx.emit(PickerEvent::Changed(this.settings.clone()));
                            cx.notify();
                        }))
                }));
        }
        let named = self.hovered.map(|e| e.name());
        footer
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(p.muted_fg)
                    .child(named.unwrap_or_default()),
            )
            .child(
                tone_button("tones", self.settings.tone)
                    .tooltip(|window, cx| {
                        Tooltip::new(SharedString::from(t!("Skin tone"))).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.tones = true;
                        cx.notify();
                    })),
            )
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let this = cx.weak_entity();
        let lines = uniform_list("emojis", self.shown.lines.len(), move |range, _, cx| {
            let lines = this.update(cx, |this, cx| {
                range.map(|i| this.render_line(i, p, cx)).collect()
            });
            lines.unwrap_or_default()
        });
        let searches = self.searches(cx);
        v_flex()
            .size_full()
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            // seen to by the search field, which lets it go on: a browser
            // would then press it again, now in the composer
            .on_key_down(|e, _, cx| {
                if e.keystroke.key == "enter" {
                    cx.stop_propagation();
                }
            })
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.emit(PickerEvent::Dismissed);
                cx.stop_propagation();
            }))
            .child(
                h_flex()
                    .p(px(PAD))
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search).prefix(icon(
                                I::Search,
                                14.,
                                p.muted_fg,
                            ))),
                    )
                    .child(
                        Button::new("close-picker")
                            .icon(I::X)
                            .quiet(p)
                            .tooltip(t!("Close"))
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                cx.emit(PickerEvent::Dismissed)
                            })),
                    ),
            )
            .when(!searches, |d| d.child(self.render_categories(p, cx)))
            .child(match self.shown.lines.is_empty() {
                true => div()
                    .flex_1()
                    .p_4()
                    .text_sm()
                    .text_color(p.muted_fg)
                    .child(SharedString::from(t!("No emoji has this name.")))
                    .into_any_element(),
                false => {
                    lines
                        .track_scroll(&self.scroll)
                        .size_full()
                        // the category in view follows
                        .on_scroll(cx.listener(|this, _, _, cx| {
                            this.hovered = None; // another is under the pointer
                            cx.notify();
                        }))
                        .map(|lines| {
                            div().relative().flex_1().min_h_0().child(lines).child(
                                Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Always),
                            )
                        })
                        .into_any_element()
                }
            })
            .child(self.render_footer(p, cx))
    }
}

/// What the emoji is for.
#[derive(Clone)]
pub(super) enum PickFor {
    Composer,
    Reaction(Box<MessageView>),
}

/// The picker on screen.
pub(super) struct Picking {
    picker: Entity<Picker>,
    at: Point<Pixels>,
    /// The size of the window then.
    within: gpui::Size<Pixels>,
    _sub: Subscription,
}

impl HearthApp {
    /// An emoji as the user has them, now one of those used last.
    pub(super) fn use_emoji(&mut self, e: &'static Emoji) -> &'static str {
        let e = toned(e, self.picker_settings.tone).as_str();
        used(&mut self.picker_settings.recent, e);
        let settings = self.picker_settings.clone();
        self.client.send(Command::SetPicker(settings));
        e
    }

    /// Show the picker beside `at`, where the user clicked.
    pub(super) fn open_picker(
        &mut self,
        what: PickFor,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = self.picker_settings.clone();
        let picker = cx.new(|cx| Picker::new(settings, window, cx));
        let events = move |this: &mut Self,
                           _: &Entity<Picker>,
                           ev: &PickerEvent,
                           window: &mut Window,
                           cx: &mut Context<Self>| {
            match ev {
                PickerEvent::Changed(settings) => {
                    this.picker_settings = settings.clone();
                    this.client.send(Command::SetPicker(settings.clone()));
                }
                PickerEvent::Dismissed => this.close_picker(window, cx),
                PickerEvent::Picked { emoji, more } => {
                    let more = *more && matches!(what, PickFor::Composer);
                    match &what {
                        PickFor::Composer => {
                            (this.composer).update(cx, |s, cx| s.insert(emoji, window, cx));
                        }
                        PickFor::Reaction(m) => this.react(m, emoji),
                    }
                    tracing::debug!("ui: emoji picked");
                    if !more {
                        this.close_picker(window, cx);
                    }
                }
            }
        };
        let sub = cx.subscribe_in(&picker, window, events);
        self.picking = Some(Picking {
            picker,
            at,
            within: window.viewport_size(),
            _sub: sub,
        });
        tracing::debug!("ui: emoji picker");
        cx.notify();
    }

    /// In a window of another size, it would be out of place.
    pub(super) fn picker_resized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // this also comes when the window gets or loses the focus
        let size = window.viewport_size();
        if self.picking.as_ref().is_some_and(|p| p.within != size) {
            self.close_picker(window, cx);
        }
    }

    pub(super) fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picking.take().is_some() {
            tracing::debug!("ui: emoji picker closed");
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    pub(super) fn render_picker(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let picking = self.picking.as_ref().filter(|_| self.reads())?;
        let around = gpui::size(px(2. * MARGIN), px(2. * MARGIN + ABOVE));
        let room = window.fully_visible_bounds().size - around;
        let size = StyleRefinement::default()
            .w(px(WIDTH).min(room.width))
            .h(px(HEIGHT).min(room.height));
        let picker = anchored()
            .position(picking.at - gpui::point(px(0.), px(ABOVE)))
            .anchor(Anchor::BottomRight)
            .snap_to_window_with_margin(px(MARGIN))
            .child(appear(
                "picker",
                div().child(gpui_base::cached_unless_a11y(
                    picking.picker.clone().into(),
                    size,
                    window,
                )),
            ));
        // a click elsewhere only closes it
        let behind = div()
            .id("picker-behind")
            .w(window.viewport_size().width)
            .h(window.viewport_size().height)
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, window, cx| this.close_picker(window, cx)));
        let behind = anchored().position(Point::default()).child(behind);
        Some(
            div()
                .child(deferred(behind))
                .child(deferred(picker).with_priority(1)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(text: &str) -> Option<&'static str> {
        find(text).first().map(|e| e.as_str())
    }

    #[test]
    fn a_short_name_begun_offers_emojis() {
        let of = |text| -> Vec<_> { begun(text, 3).iter().map(|(e, _)| e.as_str()).collect() };
        assert_eq!(of("fire")[0], "🔥");
        assert_eq!(of("smil")[0], begun("smile", 1)[0].0.as_str());
        assert_eq!(begun("a", 8).len(), 8);
        assert!(of("ngry").is_empty() && of("qzx").is_empty());
    }

    #[test]
    fn emojis_are_found_by_name_the_best_first() {
        assert_eq!(first("fire"), Some("🔥"));
        assert_eq!(first("RED heart"), Some("❤️"));
        assert_eq!(first("+1"), Some("👍"), "by a short name");
        assert_eq!(first(":thumbsup:"), Some("👍"));
        assert_eq!(first("flag france"), first("france"));
        assert_eq!(first("pizz"), Some("🍕"));
        assert_eq!(first("no such thing"), None);
    }

    #[test]
    fn a_name_ranks_by_how_much_of_it_is_asked_for() {
        let ranked = |name: &str, text: &str| {
            let words: Vec<_> = text.split(' ').map(String::from).collect();
            rank(name, &words)
        };
        assert_eq!(ranked("cat", "cat"), Some(0));
        assert_eq!(ranked("black cat", "cat"), Some(1));
        assert_eq!(ranked("cat face", "cat f"), Some(2));
        assert_eq!(ranked("face of cat", "cat fa"), Some(3));
        assert_eq!(ranked("tomcat", "cat"), Some(4));
        assert_eq!(ranked("cat", "cat dog"), None);
    }

    #[test]
    fn every_emoji_is_offered_once_and_none_newer_than_the_font() {
        let once: HashSet<_> = ALL.iter().map(|e| e.as_str()).collect();
        assert_eq!(once.len(), ALL.len());
        assert!(ALL.len() > 1800, "{}", ALL.len());
        assert!(once.contains("🫨"), "of version 15.0");
        assert!(!once.contains("🫩"), "of version 16.0");
    }

    #[test]
    fn only_hands_and_people_take_a_skin_tone() {
        let get = |e| emojis::get(e).unwrap();
        assert_eq!(toned(get("👍"), 0).as_str(), "👍");
        assert_eq!(toned(get("👍"), 1).as_str(), "👍🏻");
        assert_eq!(toned(get("👍"), 5).as_str(), "👍🏿");
        assert_eq!(toned(get("👍🏿"), 1).as_str(), "👍🏻");
        assert_eq!(toned(get("👍"), 6).as_str(), "👍", "no such tone");
        assert_eq!(toned(get("🔥"), 3).as_str(), "🔥");
    }

    #[test]
    fn the_last_used_come_first_once_and_the_oldest_leave() {
        let mut recent = Vec::new();
        for e in ALL.iter().take(RECENT + 1) {
            used(&mut recent, e.as_str());
        }
        assert_eq!(recent.len(), RECENT);
        assert_eq!(recent[0], ALL[RECENT].as_str());
        assert!(!recent.iter().any(|r| r == ALL[0].as_str()));
        used(&mut recent, ALL[5].as_str());
        assert_eq!(recent[0], ALL[5].as_str());
        assert_eq!(recent.len(), RECENT, "moved, not added");
    }

    #[test]
    fn lines_are_full_but_the_last_of_a_category() {
        let recent = ["🔥".into(), "not an emoji".into(), "👍🏿".into()];
        let shown = Shown::all(&recent);
        assert_eq!(shown.categories.len(), 10);
        assert_eq!(shown.lines[0], Line::Title("Used last".into()));
        assert_eq!(shown.lines[1], Line::Emojis(0..2));
        assert_eq!(shown.lines[2], Line::Title("Smileys and emotions".into()));
        assert_eq!(shown.lines[3], Line::Emojis(2..2 + COLUMNS));
        assert_eq!(shown.emojis.len(), ALL.len() + 2);
        assert_eq!(shown.category_at(1), Some(0));
        assert_eq!(shown.category_at(2), Some(1));
        let last = shown.lines.last();
        assert!(matches!(last, Some(Line::Emojis(r)) if r.end == shown.emojis.len()));
        // without any used, that category is not there
        assert_eq!(Shown::all(&[]).categories.len(), 9);
        let found = Shown::found("fire");
        assert!(
            found.categories.is_empty()
                && found.lines[0] == Line::Emojis(0..COLUMNS.min(found.emojis.len()))
        );
    }
}
