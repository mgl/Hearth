//! The form of messages: bold, code, quotes and the like, as [`markup`] reads
//! them. What is typed keeps its signs, which a menu of the composer adds.

use super::text::Words;
use super::*;
use gpui::{FontStyle, HighlightStyle, StrikethroughStyle, UnderlineStyle};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use hearth_client::markup::{self, Block, Form, Kind};
use std::ops::Range;

/// After a sign, asks for it as an emoji.
#[cfg(any(target_os = "linux", target_arch = "wasm32"))]
const IN_COLOR: char = '\u{fe0f}';

/// Lines and characters of a message shown at first.
const FOLD_LINES: usize = 30;
const FOLD_CHARS: usize = 3000;

/// Texts of a message that can be selected together, at most.
const PARTS: usize = 1 << 16;

/// What the menu puts around what is selected.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Wrap {
    Bold,
    Italic,
    Struck,
    Code,
    CodeBlock,
    Quote,
    Hidden,
}

impl Wrap {
    /// `text` with it. In `blank`, where to go on typing.
    fn apply(self, text: &str) -> (String, usize) {
        let (before, after) = match self {
            Self::Bold => ("**", "**"),
            Self::Italic => ("*", "*"),
            Self::Struck => ("~~", "~~"),
            Self::Code => ("`", "`"),
            Self::CodeBlock => ("```\n", "\n```"),
            Self::Hidden => ("||", "||"),
            Self::Quote => {
                let all = text.split('\n').map(|l| format!("> {l}"));
                let all = all.collect::<Vec<_>>().join("\n");
                let end = all.len();
                return (all, end);
            }
        };
        // a space beside a sign would have it show
        let own = text.trim();
        let start = text.len() - text.trim_start().len();
        let (left, right) = match own.is_empty() {
            true => (text, ""),
            false => (&text[..start], &text[start + own.len()..]),
        };
        let whole = format!("{left}{before}{own}{after}{right}");
        let cursor = match own.is_empty() {
            true => left.len() + before.len(),
            false => whole.len(),
        };
        (whole, cursor)
    }

    /// Whether it has lines of its own.
    fn is_block(self) -> bool {
        matches!(self, Self::CodeBlock | Self::Quote)
    }
}

/// Where a text asks for an emoji in color though its font may have the sign
/// in black and white, like the heart, with the font that has it.
fn in_color(text: &str) -> Vec<Range<usize>> {
    #[cfg(any(target_os = "linux", target_arch = "wasm32"))]
    if text.contains(IN_COLOR) {
        use unicode_segmentation::UnicodeSegmentation;
        let signs = (text.grapheme_indices(true)).filter(|(_, g)| g.contains(IN_COLOR));
        return signs.map(|(at, g)| at..at + g.len()).collect();
    }
    let _ = text;
    Vec::new()
}

#[cfg(any(target_os = "linux", target_arch = "wasm32"))]
const COLOR_FONT: &str = crate::assets::EMOJI_FONT;
#[cfg(not(any(target_os = "linux", target_arch = "wasm32")))]
const COLOR_FONT: &str = "";

/// Where `words` are in `text`, in any case.
pub(super) fn places(text: &str, words: &[&str]) -> Vec<Range<usize>> {
    let at = |start: usize, word: &str| {
        let mut rest = text[start..].chars();
        let mut wanted = word.chars();
        while !wanted.as_str().is_empty() {
            for c in rest.next()?.to_lowercase() {
                if wanted.next() != Some(c) {
                    return None;
                }
            }
        }
        Some(text.len() - rest.as_str().len())
    };
    let mut found: Vec<Range<usize>> = Vec::new();
    for (start, _) in text.char_indices() {
        if found.last().is_some_and(|r| start < r.end) {
            continue;
        }
        let words = words.iter().filter(|w| !w.is_empty());
        if let Some(end) = words.filter_map(|w| at(start, w)).max() {
            found.push(start..end);
        }
    }
    found
}

/// Passages with a style, in order, none over another.
type Layer = Vec<(Range<usize>, HighlightStyle)>;

/// Layers one over the other, cut where any of them changes.
fn flatten(layers: &[Layer]) -> Layer {
    let ranges = layers.iter().flatten().map(|(r, _)| r);
    let mut ends: Vec<usize> = ranges.flat_map(|r| [r.start, r.end]).collect();
    ends.sort_unstable();
    ends.dedup();
    let mut next = vec![0; layers.len()];
    let mut flat = Vec::new();
    for part in ends.windows(2) {
        let mut style: Option<HighlightStyle> = None;
        for (layer, next) in layers.iter().zip(&mut next) {
            while layer.get(*next).is_some_and(|(r, _)| r.end <= part[0]) {
                *next += 1;
            }
            if let Some((_, s)) = layer.get(*next).filter(|(r, _)| r.start <= part[0]) {
                style = Some(style.unwrap_or_default().highlight(*s));
            }
        }
        flat.extend(style.map(|s| (part[0]..part[1], s)));
    }
    flat
}

fn sought_style(cx: &App) -> HighlightStyle {
    HighlightStyle {
        background_color: Some(cx.theme().warning.opacity(0.4)),
        ..Default::default()
    }
}

/// A line where the words of a search stand out.
pub(super) fn with_sought(text: String, words: &[&str], cx: &App) -> gpui::StyledText {
    let found = places(&text, words).into_iter();
    let style = sought_style(cx);
    gpui::StyledText::new(text).with_highlights(found.map(|r| (r, style)).collect::<Vec<_>>())
}

fn look(f: Form, p: Pal) -> HighlightStyle {
    HighlightStyle {
        font_weight: f.bold.then_some(FontWeight::BOLD),
        font_style: f.italic.then_some(FontStyle::Italic),
        strikethrough: f.struck.then(|| StrikethroughStyle {
            thickness: px(1.),
            ..Default::default()
        }),
        background_color: (f.code || f.hidden).then_some(p.muted),
        ..Default::default()
    }
}

/// A block of code, and a button that copies it.
fn code_box(id: String, code: String, words: Words, p: Pal) -> Div {
    let copy = Button::new(SharedString::from(id))
        .icon(I::Copy)
        .quiet(p)
        .xsmall()
        .tooltip(t!("Copy the code"))
        .on_click(move |_, _, cx| menus::copy(code.clone(), cx));
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .pl_3()
        .pr_1()
        .py_1()
        .rounded(p.radius)
        .border_1()
        .border_color(p.border)
        .bg(p.muted.opacity(0.4))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py_1()
                .font_family(crate::theme::MONO)
                .text_sm()
                .child(words),
        )
        .child(copy)
}

impl HearthApp {
    /// A message's text, of which only the start shows if it is long.
    pub(super) fn render_text(
        &self,
        ix: usize,
        m: &MessageView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = m.id;
        let whole = markup::parse(&m.body, !self.uncovered.contains(&id));
        let mut start = whole.clone();
        let folds = markup::fold(&mut start, FOLD_LINES, FOLD_CHARS);
        let open = self.unfolded.contains(&id);
        let blocks = if open { whole } else { start };
        let turn = cx.listener(move |this, _: &ClickEvent, _, cx| {
            if !this.unfolded.remove(&id) {
                this.unfolded.insert(id);
            }
            this.remeasure(id);
            cx.notify();
        });
        v_flex()
            .gap_1()
            .children(blocks.into_iter().enumerate().map(|(n, b)| {
                let (kind, code) = (b.kind, b.text.clone());
                let words = self.render_words((ix, n), m, b, p, cx);
                match kind {
                    Kind::Text => div().child(words),
                    Kind::Quote => div()
                        .pl_3()
                        .border_l_2()
                        .border_color(p.muted_fg.opacity(0.5))
                        .child(words),
                    Kind::Code => code_box(format!("code-{}-{n}", hex(&id)), code, words, p),
                }
            }))
            .when(folds, |d| {
                d.child(
                    h_flex().child(
                        Button::new(SharedString::from(format!("fold-{}", hex(&id))))
                            .label(match open {
                                true => t!("Show less"),
                                false => t!("Show more"),
                            })
                            .link()
                            .small()
                            .on_click(turn),
                    ),
                )
            })
    }

    /// The `n`th block of the message at `ix`, whose links open, unless they
    /// come from a stranger, and whose hidden passages show once clicked.
    fn render_words(
        &self,
        (ix, n): (usize, usize),
        m: &MessageView,
        block: Block,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Words {
        let id = m.id;
        let Block {
            kind,
            text,
            forms,
            mut links,
        } = block;
        if self.is_request(m.conv) {
            links.clear();
        }
        let words = Words::new(
            format!("text-{}-{n}-{}", hex(&id), text.len()),
            text.clone(),
            ix * PARTS + n % PARTS,
            self.aimed.clone(),
        );
        let covered = !self.uncovered.contains(&id);
        let covers: Vec<_> = (forms.iter())
            .filter(|(_, f)| f.hidden && covered)
            .map(|(r, _)| r.clone())
            .collect();
        let codes: Vec<_> = (forms.iter().filter(|(_, f)| f.code))
            .map(|(r, _)| r.clone())
            .collect();
        let mut named = match kind {
            Kind::Code => Vec::new(),
            _ => self.mentions_in(&text),
        };
        let apart =
            |r: &Range<usize>, of: &[Range<usize>]| !of.iter().any(|l| l.contains(&r.start));
        named.retain(|(r, _)| apart(r, &links) && apart(r, &codes));
        let colored = in_color(&text);
        let sought: Vec<_> = self.sought.iter().map(String::as_str).collect();
        let found = match self.marked == Some(id) {
            true => places(&text, &sought),
            false => Vec::new(),
        };
        let warning = cx.theme().warning;
        let plain = |r: &Range<usize>| (r.clone(), HighlightStyle::default());
        let forms = forms.iter().map(|(r, f)| {
            let mut style = look(*f, p);
            if f.hidden && covered {
                (style.color, style.background_color) = (Some(p.muted_fg), Some(p.muted_fg));
            }
            (r.clone(), style)
        });
        let linked = HighlightStyle {
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                ..Default::default()
            }),
            ..Default::default()
        };
        let named = named.into_iter().map(|(r, us)| {
            let style = HighlightStyle {
                font_weight: Some(FontWeight::SEMIBOLD),
                background_color: us.then(|| warning.opacity(0.25)),
                ..Default::default()
            };
            (r, style)
        });
        let sought = sought_style(cx);
        let styles = flatten(&[
            forms.collect(),
            links.iter().map(|r| (r.clone(), linked)).collect(),
            named.collect(),
            // a font is for a whole run: each of these is one
            colored.iter().map(plain).collect(),
            found.into_iter().map(|r| (r, sought)).collect(),
        ]);
        if styles.is_empty() {
            return words;
        }
        let within = |r: &Range<usize>, of: &[Range<usize>]| {
            let at = of.partition_point(|o| o.end <= r.start);
            of.get(at).is_some_and(|o| o.start <= r.start)
        };
        let fonts = styles.iter().filter_map(|(r, _)| {
            let font = match () {
                _ if within(r, &colored) => COLOR_FONT,
                _ if within(r, &codes) => crate::theme::MONO,
                _ => return None,
            };
            Some((r.clone(), font.into()))
        });
        let fonts: Vec<(Range<usize>, SharedString)> = fonts.collect();
        let (view, shown) = (cx.entity(), cx.entity());
        words
            .styled(|text| {
                text.with_highlights(styles)
                    .with_font_family_overrides(fonts)
            })
            .links(links, move |link, window, cx| {
                view.update(cx, |this, cx| this.open_link(link, window, cx))
            })
            .covers(covers, move |cx| {
                shown.update(cx, |this, cx| {
                    this.uncovered.insert(id);
                    this.remeasure(id);
                    this.panes.draw_main(cx);
                })
            })
    }

    /// Put `what` around the text selected in the composer, or where the
    /// cursor is.
    pub(super) fn wrap(&mut self, what: Wrap, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |s, cx| {
            let range = s.selected_range();
            let all = s.value();
            let (mut text, mut cursor) = what.apply(&all[range.clone()]);
            if what.is_block() {
                if !all[..range.start].is_empty() && !all[..range.start].ends_with('\n') {
                    text.insert(0, '\n');
                    cursor += 1;
                }
                if !all[range.end..].is_empty() && !all[range.end..].starts_with('\n') {
                    text.push('\n');
                }
            }
            let at = range.start + cursor;
            s.replace(text, window, cx);
            s.set_selected_range(at..at, cx);
            s.focus(window, cx);
        });
    }

    /// Gives a form to what is selected in the composer.
    pub(super) fn form_button(&self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        Button::new("form")
            .icon(I::Bold)
            .quiet(p)
            .tooltip(t!("Bold, code and more"))
            .dropdown_menu_with_anchor(gpui::Anchor::BottomRight, move |menu, _, _| {
                let item =
                    |menu: PopupMenu, (what, label, typed): (Wrap, Cow<'static, str>, &str)| {
                        let view = view.clone();
                        let label = format!("{label}   {typed}");
                        menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| this.wrap(what, window, cx))
                        }))
                    };
                [
                    (Wrap::Bold, t!("Bold"), "**…**"),
                    (Wrap::Italic, t!("Italic"), "*…*"),
                    (Wrap::Struck, t!("Struck out"), "~~…~~"),
                    (Wrap::Code, t!("Code"), "`…`"),
                    (Wrap::CodeBlock, t!("Block of code"), "```…```"),
                    (Wrap::Quote, t!("Quoted lines"), "> …"),
                    (Wrap::Hidden, t!("Hidden until clicked"), "||…||"),
                ]
                .into_iter()
                .fold(menu, item)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn signs_are_in_color_only_when_asked_for_and_whole() {
        let text = "é ❤ ❤️ 🔥 👩‍❤️‍👨 1️⃣";
        let found = in_color(text);
        let signs: Vec<_> = found.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(signs, ["❤️", "👩‍❤️‍👨", "1️⃣"]);
        assert!(in_color("plain ❤").is_empty());
    }

    #[test]
    fn words_sought_are_found_in_any_case() {
        let found = |text: &str, all: &[&str]| -> Vec<String> {
            let found = places(text, all);
            found.into_iter().map(|r| text[r].to_string()).collect()
        };
        assert_eq!(found("Été, ÉTÉ été", &["été"]), ["Été", "ÉTÉ", "été"]);
        assert_eq!(found("Friday dinner", &["di", "dinner"]), ["dinner"]);
        assert_eq!(found("aaa", &["aa", ""]), ["aa"]);
        assert!(found("abc", &["abcd"]).is_empty());
    }

    #[test]
    fn styles_over_others_add_up() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let italic = HighlightStyle {
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        };
        let flat = flatten(&[vec![(0..4, bold), (6..8, bold)], vec![(2..6, italic)]]);
        let both = bold.highlight(italic);
        assert_eq!(
            flat,
            [(0..2, bold), (2..4, both), (4..6, italic), (6..8, bold)]
        );
        assert!(flatten(&[Vec::new()]).is_empty());
    }

    #[test]
    fn a_form_goes_around_what_is_selected() {
        for (what, text, whole, cursor) in [
            (Wrap::Bold, "a b", "**a b**", 7),
            (Wrap::Bold, " a ", " **a** ", 7),
            (Wrap::Italic, "", "**", 1),
            (Wrap::CodeBlock, "", "```\n\n```", 4),
            (Wrap::Quote, "a\nb", "> a\n> b", 7),
            (Wrap::Quote, "", "> ", 2),
        ] {
            assert_eq!(what.apply(text), (whole.to_string(), cursor), "{text:?}");
        }
    }
}
