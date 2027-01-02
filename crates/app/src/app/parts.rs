//! Small pieces of the interface that several views share, and how values
//! are written.

use super::*;
use gpui::{Animation, AnimationExt, BoxShadow, MouseButton, ease_out_quint};
use gpui_component::spinner::Spinner;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A voice message's length or position: `m:ss`, to the nearest second.
pub(super) fn fmt_ms(ms: u32) -> String {
    let s = (ms + 500) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

pub(super) fn fmt_size(n: u64) -> String {
    match n {
        0..1_000 => t!("%{n} B", n = n).into(),
        1_000..1_000_000 => t!("%{n} KB", n = decimal(n as f64 / 1e3, 1)).into(),
        1_000_000..1_000_000_000 => t!("%{n} MB", n = decimal(n as f64 / 1e6, 1)).into(),
        _ => t!("%{n} GB", n = decimal(n as f64 / 1e9, 2)).into(),
    }
}

/// A height at the usual size of texts, that grows and shrinks with them.
pub(super) fn scaled(height: f32) -> gpui::Rems {
    gpui::rems(height / 16.)
}

/// The same in pixels, for the lists that only draw what is on screen.
pub(super) fn scaled_px(height: f32, cx: &App) -> Pixels {
    scaled(height).to_pixels(cx.theme().font_size)
}

/// Colours read once per render from the active theme.
#[derive(Clone, Copy)]
pub(super) struct Pal {
    pub(super) bg: Hsla,
    pub(super) fg: Hsla,
    pub(super) muted: Hsla,
    pub(super) muted_fg: Hsla,
    pub(super) border: Hsla,
    pub(super) side: Hsla,
    pub(super) side_fg: Hsla,
    pub(super) side_active: Hsla,
    pub(super) side_active_fg: Hsla,
    pub(super) side_border: Hsla,
    pub(super) primary: Hsla,
    pub(super) primary_fg: Hsla,
    pub(super) success: Hsla,
    pub(super) warning: Hsla,
    pub(super) danger: Hsla,
    pub(super) popover: Hsla,
    /// What is set apart from the background: a card, a field.
    pub(super) card: Hsla,
    pub(super) radius: gpui::Pixels,
}

impl Pal {
    pub(super) fn of(cx: &App) -> Self {
        let t = cx.theme();
        Self {
            bg: t.background,
            fg: t.foreground,
            muted: t.muted,
            muted_fg: t.muted_foreground,
            border: t.border,
            side: t.sidebar,
            side_fg: t.sidebar_foreground,
            side_active: t.sidebar_accent,
            side_active_fg: t.sidebar_accent_foreground,
            side_border: t.sidebar_border,
            primary: t.primary,
            primary_fg: t.primary_foreground,
            success: t.success,
            warning: t.warning,
            danger: t.danger,
            popover: t.popover,
            card: t.group_box,
            radius: t.radius,
        }
    }
}

pub(super) fn short(id: &IdentityKey) -> String {
    identity_to_string(id).chars().take(8).collect()
}

/// Our time zone, asked once a minute: each message drawn needs it, and a
/// browser takes long to tell.
fn time_zone(now: jiff::Timestamp) -> jiff::tz::TimeZone {
    use jiff::tz::TimeZone;
    thread_local! {
        static LAST: RefCell<Option<(i64, TimeZone)>> = const { RefCell::new(None) };
    }
    let minute = now.as_second().div_euclid(60);
    LAST.with_borrow_mut(|last| match last {
        Some((at, tz)) if *at == minute => tz.clone(),
        _ => last.insert((minute, TimeZone::system())).1.clone(),
    })
}

/// A time here, and today's date.
/// Milliseconds since 1970.
pub(super) fn now_ms() -> u64 {
    jiff::Timestamp::now().as_millisecond().max(0) as u64
}

fn local(ts: u64) -> Option<(jiff::ZonedDateTime, jiff::civil::Date)> {
    let now = jiff::Timestamp::now();
    let tz = time_zone(now);
    let t = jiff::Timestamp::from_millisecond(ts as i64).ok()?;
    let today = now.to_zoned_datetime(tz.clone()).date();
    Some((t.to_zoned_datetime(tz), today))
}

/// Whether times are on a clock of twelve hours: read wherever one shows.
static TWELVE_HOURS: AtomicBool = AtomicBool::new(false);

pub(super) fn use_twelve_hours(on: bool) {
    TWELVE_HOURS.store(on, Ordering::Relaxed);
}

fn clock(time: jiff::civil::Time, twelve_hours: bool) -> String {
    let format = if twelve_hours { "%-I:%M %p" } else { "%H:%M" };
    time.strftime(format).to_string()
}

fn clock_now(time: jiff::civil::Time) -> String {
    clock(time, TWELVE_HOURS.load(Ordering::Relaxed))
}

/// The time of day.
pub(super) fn fmt_clock(ts: u64) -> String {
    local(ts).map_or_else(String::new, |(t, _)| clock_now(t.time()))
}

/// When the day of `ts` ends here.
pub(super) fn end_of_day(ts: u64) -> Option<u64> {
    let (t, _) = local(ts)?;
    let next = t.tomorrow().and_then(|t| t.start_of_day()).ok()?;
    u64::try_from(next.timestamp().as_millisecond()).ok()
}

/// The time, with its date unless it is today.
pub(super) fn fmt_time(ts: u64) -> String {
    let Some((t, today)) = local(ts) else {
        return String::new();
    };
    let time = clock_now(t.time());
    match t.date() {
        d if d == today => time,
        d => {
            let date = date_name(d, &month_name(d.month(), true), today);
            t!("%{date}, %{time}", date = date, time = time).into()
        }
    }
}

/// The time today, else the day.
pub(super) fn fmt_when(ts: u64) -> String {
    match local(ts) {
        Some((t, today)) if t.date() == today => clock_now(t.time()),
        Some((t, today)) if t.date().tomorrow().is_ok_and(|d| d == today) => t!("Yesterday").into(),
        Some((t, today)) => date_name(t.date(), &month_name(t.date().month(), true), today),
        None => String::new(),
    }
}

/// The day, as it separates messages.
pub(super) fn fmt_day(ts: u64) -> String {
    local(ts).map_or_else(String::new, |(t, today)| day_name(t.date(), today))
}

fn day_name(day: jiff::civil::Date, today: jiff::civil::Date) -> String {
    match day {
        _ if day == today => t!("Today").into(),
        _ if day.tomorrow().is_ok_and(|d| d == today) => t!("Yesterday").into(),
        _ => {
            let date = date_name(day, &month_name(day.month(), false), today);
            t!(
                "%{weekday}, %{date}",
                weekday = weekday_name(day),
                date = date
            )
            .into()
        }
    }
}

/// A day, with its year unless it is this one.
fn date_name(day: jiff::civil::Date, month: &str, today: jiff::civil::Date) -> String {
    let (d, y) = (day.day(), day.year());
    match y == today.year() {
        true => t!("%{month} %{day}", month = month, day = d).into(),
        false => t!("%{month} %{day}, %{year}", month = month, day = d, year = y).into(),
    }
}

fn weekday_name(day: jiff::civil::Date) -> Cow<'static, str> {
    use jiff::civil::Weekday as W;
    match day.weekday() {
        W::Monday => t!("Monday"),
        W::Tuesday => t!("Tuesday"),
        W::Wednesday => t!("Wednesday"),
        W::Thursday => t!("Thursday"),
        W::Friday => t!("Friday"),
        W::Saturday => t!("Saturday"),
        W::Sunday => t!("Sunday"),
    }
}

/// A month, as it is written beside a day: some languages decline it.
fn month_name(month: i8, short: bool) -> Cow<'static, str> {
    match (month, short) {
        (1, false) => t!("January"),
        (2, false) => t!("February"),
        (3, false) => t!("March"),
        (4, false) => t!("April"),
        (5, _) => t!("May"),
        (6, false) => t!("June"),
        (7, false) => t!("July"),
        (8, false) => t!("August"),
        (9, false) => t!("September"),
        (10, false) => t!("October"),
        (11, false) => t!("November"),
        (12, false) => t!("December"),
        (1, _) => t!("Jan"),
        (2, _) => t!("Feb"),
        (3, _) => t!("Mar"),
        (4, _) => t!("Apr"),
        (6, _) => t!("Jun"),
        (7, _) => t!("Jul"),
        (8, _) => t!("Aug"),
        (9, _) => t!("Sep"),
        (10, _) => t!("Oct"),
        (11, _) => t!("Nov"),
        _ => t!("Dec"),
    }
}

/// Whether two messages are of the same day here.
pub(super) fn same_day(a: u64, b: u64) -> bool {
    match (local(a), local(b)) {
        (Some((a, _)), Some((b, _))) => a.date() == b.date(),
        _ => true,
    }
}

/// Fade in what just appeared: short enough not to be waited for.
pub(super) fn appear<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> impl IntoElement {
    let fade = Animation::new(Duration::from_millis(140)).with_easing(ease_out_quint());
    element.with_animation(id, fade, |e, shown| e.opacity(shown))
}

pub(super) fn hex(b: &[u8]) -> String {
    b.iter().take(12).map(|x| format!("{x:02x}")).collect()
}

pub(super) fn icon(name: I, size: f32, color: Hsla) -> Icon {
    Icon::new(name).size(px(size)).text_color(color)
}

/// The first letters of the first `max` words that start with a letter or a
/// digit ("Alice (web)" -> "AW", not "A(").
fn initials(name: &str, max: usize) -> String {
    let words = name.split(|c: char| !c.is_alphanumeric());
    let first = words.filter_map(|w| w.chars().next());
    let first: String = first.take(max).flat_map(char::to_uppercase).collect();
    match first.is_empty() {
        true => name.chars().take(1).collect(),
        false => first,
    }
}

/// Clos's logo, in the color of the text beside it.
pub(super) fn mark(size: f32, color: Hsla) -> gpui::Svg {
    gpui::svg()
        .path(crate::assets::LOGO)
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// The two ends of the gradient behind white initials, always the same for a
/// name. The hues are at one lightness, where yellow would be olive.
fn face_colors(name: &str) -> [Hsla; 2] {
    // FNV-1a, whose low bits are the least mixed
    let mix = |n: u32, b: u8| (n ^ u32::from(b)).wrapping_mul(0x0100_0193);
    let hues = [25., 48., 150., 190., 235., 265., 300., 345.];
    let hue = hues[(name.bytes().fold(0x811c_9dc5, mix) >> 16) as usize % hues.len()];
    [0.57, 0.47].map(|lightness| gpui_component::oklch(lightness, 0.075, hue))
}

/// Initials in a circle, for who has no picture.
pub(super) fn avatar(name: &str, size: f32) -> Div {
    lettered(circle(size), name, size)
}

/// Initials in a square with round corners, for a relay: nobody is one.
pub(super) fn emblem(name: &str, size: f32) -> Div {
    lettered(circle(size).rounded(px((size * 0.3).round())), name, size)
}

fn lettered(shape: Div, name: &str, size: f32) -> Div {
    let [from, to] = face_colors(name);
    let back = gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(from, 0.),
        gpui::linear_color_stop(to, 1.),
    );
    // two letters cannot be read in a small one
    let (max, part) = if size < 30. { (1, 0.5) } else { (2, 0.4) };
    shape
        .bg(back)
        .text_color(gpui::white())
        .text_size(px((size * part).round()))
        .line_height(gpui::relative(1.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials(name, max))
}

/// A picture in a circle.
pub(super) fn portrait(picture: Arc<gpui::Image>, size: f32) -> Div {
    circle(size).child(
        gpui::img(picture)
            .size_full()
            .rounded_full()
            .object_fit(gpui::ObjectFit::Cover),
    )
}

fn circle(size: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .overflow_hidden()
}

/// What a screen reader is told of what is drawn, and how the keyboard gets
/// there. The buttons and fields of the library do it themselves.
pub(super) trait Told: StatefulInteractiveElement + Styled {
    /// Something to press: Tab goes to it, Enter or Space presses it.
    fn pressable(self, role: Role, name: impl Into<SharedString>, p: Pal) -> Self {
        self.reached(role, name, p)
            // a click leaves the focus where one writes
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
    }

    /// Something Tab goes to, with a line around it once there.
    fn reached(self, role: Role, name: impl Into<SharedString>, p: Pal) -> Self {
        let ring = ring(p).inset();
        self.role(role)
            .aria_label(name)
            .tab_index(0)
            .focus_visible(move |s| s.shadow(vec![ring]))
    }

    /// With that line outside, for a picture, which would hide it.
    fn ringed(self, p: Pal) -> Self {
        self.focus_visible(move |s| s.shadow(vec![ring(p)]))
    }
}

impl Told for Stateful<Div> {}

/// Around what has the focus.
fn ring(p: Pal) -> BoxShadow {
    BoxShadow::new(px(0.), px(0.), p.primary).spread_radius(px(2.))
}

/// A text that a screen reader reads: a bare string is only drawn.
pub(super) fn said(text: impl Into<SharedString>) -> gpui::Text {
    let text = text.into();
    gpui::Text::new(ElementId::Name(text.clone()), text)
}

/// The name of a conversation, and how many messages wait there.
pub(super) fn with_unread(name: &str, unread: u32) -> String {
    match unread {
        0 => name.to_string(),
        n => {
            let unread = counted("1 unread message", "%{count} unread messages", n.into());
            format!("{name}, {unread}")
        }
    }
}

pub(super) trait Titled {
    /// Give a dialog its title, which a screen reader says when it opens: the
    /// library finds it in a `SharedString`, not in what `t!` gives.
    fn titled(self, title: impl Into<SharedString>) -> Self;
}

impl Titled for gpui_component::dialog::Dialog {
    fn titled(self, title: impl Into<SharedString>) -> Self {
        self.title(title.into())
    }
}

pub(super) trait Quiet {
    /// Stay behind the text, until the pointer is there.
    fn quiet(self, p: Pal) -> Self;
}

impl Quiet for Button {
    fn quiet(self, p: Pal) -> Self {
        self.ghost().text_color(p.muted_fg)
    }
}

pub(super) trait Chosen {
    /// One of a few choices, filled when it is the one made. Its size never
    /// changes: an outlined button has a border, and a filled one has none.
    fn chosen(self, on: bool) -> Self;
}

impl Chosen for Button {
    fn chosen(self, on: bool) -> Self {
        match on {
            true => self.primary().border_1(),
            false => self.outline(),
        }
    }
}

/// A text among those that may take its place. It has the room of the longest,
/// so that a change moves nothing around it.
pub(super) struct Among {
    texts: Vec<SharedString>,
    now: usize,
}

/// The `now`th of these texts.
pub(super) fn among<T: Into<SharedString>>(
    now: usize,
    texts: impl IntoIterator<Item = T>,
) -> Among {
    let texts = texts.into_iter().map(Into::into).collect();
    Among { texts, now }
}

impl<T: Into<SharedString>> From<T> for Among {
    fn from(text: T) -> Self {
        among(0, [text])
    }
}

impl Among {
    pub(super) fn is_empty(&self) -> bool {
        self.texts.iter().all(|t| t.is_empty())
    }

    /// The one that shows, drawn by `draw`, above the others.
    fn over<E: IntoElement>(self, draw: impl FnOnce(SharedString) -> E) -> Div {
        let Self { mut texts, now } = self;
        let shown = texts.swap_remove(now);
        let place = || div().col_start(1).row_start(1);
        div()
            .grid()
            .grid_cols(1)
            .children(texts.into_iter().map(|t| place().invisible().child(t)))
            .child(place().child(draw(shown)))
    }
}

pub(super) trait Labelled {
    /// A label that may become another: the button keeps its width.
    fn label_among(self, label: Among) -> Self;
}

impl Labelled for Button {
    fn label_among(self, label: Among) -> Self {
        let name = label.texts[label.now].clone();
        self.accessibility_label(name)
            .child(label.over(|t| t).text_center().whitespace_nowrap())
    }
}

pub(crate) trait Waits {
    /// Inert while `on`. The library would widen the button for its spinner:
    /// here it takes the place of `label`.
    fn waits(self, label: impl Into<SharedString>, on: bool) -> Self;
}

impl Waits for Button {
    fn waits(self, label: impl Into<SharedString>, on: bool) -> Self {
        let label = label.into();
        if !on {
            return self.label(label);
        }
        let spinner = div().absolute().inset_0().flex().items_center();
        let spinner = spinner.justify_center().child(Spinner::new().small());
        self.accessibility_label(label.clone())
            .disabled(true)
            .child(
                div()
                    .relative()
                    .child(div().invisible().child(label))
                    .child(spinner),
            )
    }
}

/// A face with a ring that lights up while the person is speaking.
pub(super) fn voice_ring(avatar: impl IntoElement, speaking: bool, p: Pal) -> Div {
    div()
        .flex_none()
        .rounded_full()
        .border_2()
        .border_color(if speaking {
            p.success
        } else {
            gpui::transparent_black()
        })
        .child(avatar)
}

pub(super) fn count_pill(n: u32, p: Pal) -> Div {
    div()
        .flex_none()
        .min_w(px(20.))
        .h(scaled(20.))
        .px_1p5()
        .rounded_full()
        .bg(p.primary)
        .text_color(p.primary_fg)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(if n > 99 {
            "99+".to_string()
        } else {
            n.to_string()
        })
}

pub(super) fn dot(color: Hsla, size: f32) -> Div {
    div().flex_none().size(px(size)).rounded_full().bg(color)
}

/// A row of a list, one of which may be the open one. `name` is what a screen
/// reader says.
pub(super) fn nav_row(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    selected: bool,
    p: Pal,
) -> Stateful<Div> {
    let hover = p.side_active.opacity(0.6);
    h_flex()
        .id(id)
        .pressable(Role::ListBoxOption, name, p)
        .aria_selected(selected)
        .gap_2()
        .px_2()
        .h(scaled(38.))
        .flex_none()
        .rounded(p.radius)
        .text_sm()
        .cursor_pointer()
        .when(selected, |d| {
            d.bg(p.side_active).text_color(p.side_active_fg)
        })
        .when(!selected, move |d| {
            d.text_color(p.side_fg).hover(move |s| s.bg(hover))
        })
}

pub(super) fn field(label: impl Into<SharedString>, body: impl IntoElement, p: Pal) -> Div {
    v_flex()
        .gap_1p5()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.fg)
                .child(said(label.into())),
        )
        .child(body)
}

/// A field to write in: a screen reader says its label with it.
pub(super) fn entry(label: impl Into<SharedString>, input: Input, p: Pal) -> Div {
    let label = label.into();
    field(label.clone(), input.aria_label(label), p)
}

pub(super) fn section_title(label: impl AsRef<str>, p: Pal) -> Div {
    div()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.fg)
        .child(said(label.as_ref().to_string()))
}

pub(super) fn mono_box(text: impl Into<SharedString>, p: Pal) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded(p.radius)
        .border_1()
        .border_color(p.border)
        .bg(p.muted)
        .font_family(crate::theme::MONO)
        .text_xs()
        .text_color(p.fg)
        .child(said(text))
}

/// Small, less visible text: a help, a detail.
pub(super) fn small(text: impl Into<Among>, p: Pal) -> Div {
    let text = text.into().over(said);
    text.text_xs().text_color(p.muted_fg)
}

#[cfg(test)]
mod tests {
    use super::{clock, day_name, end_of_day, face_colors, initials, same_day};
    use jiff::civil::{date, time};

    #[test]
    fn the_clock_has_twelve_hours_or_twenty_four() {
        let at = |h, m, twelve| clock(time(h, m, 0, 0), twelve);
        assert_eq!([at(15, 5, false), at(15, 5, true)], ["15:05", "3:05 PM"]);
        assert_eq!([at(0, 30, false), at(0, 30, true)], ["00:30", "12:30 AM"]);
    }

    #[test]
    fn initials_are_letters() {
        for (name, max, letters) in [
            ("Alice (web)", 2, "AW"),
            ("élodie", 2, "É"),
            ("Anna Maria Bell", 2, "AM"),
            ("Anna Bell", 1, "A"),
            ("🔥", 2, "🔥"),
        ] {
            assert_eq!(initials(name, max), letters);
        }
    }

    #[test]
    fn initials_can_be_read() {
        for name in ["Alice", "Bob", "Carol", "Dave", "Erin", "Zoé", "Ж", "山田"] {
            let of = |c: gpui::Rgba| {
                let part = |v: f32| match v <= 0.04045 {
                    true => v / 12.92,
                    false => ((v + 0.055) / 1.055).powf(2.4),
                };
                0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b)
            };
            // where the letters are: the middle of the gradient
            let [from, to] = face_colors(name).map(|c| of(c.into()));
            let contrast = 1.05 / ((from + to) / 2. + 0.05);
            assert!(contrast > 4.5, "{name}: {contrast}");
        }
    }

    #[test]
    fn a_day_ends_at_midnight() {
        let ts = 1_767_225_600_000;
        let end = end_of_day(ts).unwrap();
        assert!(end > ts && same_day(ts, end - 1) && !same_day(ts, end));
    }

    #[test]
    fn days_have_a_name() {
        let today = date(2026, 1, 1);
        for (day, name) in [
            (today, "Today"),
            (date(2025, 12, 31), "Yesterday"),
            (date(2025, 12, 30), "Tuesday, December 30, 2025"),
            (date(2026, 1, 3), "Saturday, January 3"),
        ] {
            assert_eq!(day_name(day, today), name);
        }
    }
}
