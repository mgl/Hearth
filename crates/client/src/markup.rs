//! What gives a message its form, as it is typed: `**bold**`, `*italic*` or
//! `_italic_`, `~~struck~~`, `` `code` ``, `||hidden||`, lines after `> ` that
//! quote, and blocks of code between two ```` ``` ````. A `\` before a sign has
//! it show as it is. What is sent is the text with its signs.

use crate::clean::blank;
use std::ops::Range;

/// How a passage looks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Form {
    pub bold: bool,
    pub italic: bool,
    pub struck: bool,
    pub code: bool,
    /// Hidden until asked for.
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Quote,
    Code,
}

/// Lines of a message that go together, without their signs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: Kind,
    pub text: String,
    /// The passages that have one, in order, none over another.
    pub forms: Vec<(Range<usize>, Form)>,
    /// Web pages, and invites to Hearth.
    pub links: Vec<Range<usize>>,
}

/// What a passage hidden shows in the place of each letter.
const COVER: char = '■';
/// Not a `_` that anyone wants to escape.
const SHRUG: &str = "¯\\_(ツ)_/¯";
const FENCE: &str = "```";
const SIGNS: &str = "*_~`|>";

/// What a sign does to the text up to its other half.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sign {
    Bold,
    /// `*`, or else `_`.
    Italic(bool),
    Struck,
    Code,
    Hidden,
}

impl Sign {
    fn set(self, f: &mut Form, on: bool) {
        match self {
            Self::Bold => f.bold = on,
            Self::Italic(_) => f.italic = on,
            Self::Struck => f.struck = on,
            Self::Code => f.code = on,
            Self::Hidden => f.hidden = on,
        }
    }

    /// Whether it only counts around whole words: `2*3*4`, `snake_case`.
    fn is_single(self) -> bool {
        matches!(self, Self::Italic(_))
    }
}

/// The form of a message; `covered`, what is hidden in it is not there.
pub fn parse(body: &str, covered: bool) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut rest = body;
    while let Some((before, code, after)) = fenced(rest) {
        lines(
            before.strip_suffix('\n').unwrap_or(before),
            covered,
            &mut blocks,
        );
        blocks.push(Block::new(Kind::Code, code.into()));
        rest = after.strip_prefix('\n').unwrap_or(after);
    }
    lines(rest, covered, &mut blocks);
    if blocks.is_empty() {
        // only signs: something was sent
        blocks.push(Block::new(Kind::Text, body.into()));
    }
    blocks
}

/// What is before the first block of code, in it, and after it.
fn fenced(text: &str) -> Option<(&str, &str, &str)> {
    let start = text.find(FENCE)?;
    let (before, inside) = (&text[..start], &text[start + FENCE.len()..]);
    let (inside, after) = inside.split_once(FENCE)?;
    // the name of a language, alone on the first line, is not of the code
    let named = |l: &str| {
        l.chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-#._".contains(c))
    };
    let code = match inside.split_once('\n') {
        Some((first, code)) if named(first.trim_end()) => code,
        _ => inside,
    };
    let code = code.trim_end();
    (!code.is_empty()).then_some((before, code, after))
}

/// Lines out of blocks of code: those that quote apart from the others.
fn lines(text: &str, covered: bool, blocks: &mut Vec<Block>) {
    let quoted = |l: &str| l == ">" || l.starts_with("> ");
    let all: Vec<&str> = text.split('\n').collect();
    for some in all.chunk_by(|a, b| quoted(a) == quoted(b)) {
        let kind = match quoted(some[0]) {
            true => Kind::Quote,
            false => Kind::Text,
        };
        let own = some.iter().map(|l| match kind {
            Kind::Quote => l[1..].strip_prefix(' ').unwrap_or_default(),
            _ => l,
        });
        let text = own.collect::<Vec<_>>().join("\n");
        if !text.trim().is_empty() {
            blocks.push(inline(kind, text.trim_matches('\n'), covered));
        }
    }
}

/// What to do at a place of the text: leave some of it out, and begin or end
/// something.
struct Cut {
    at: Range<usize>,
    does: Option<(Sign, bool)>,
}

/// Finds the signs that have an other half.
fn cuts(text: &str, links: &[Range<usize>]) -> Vec<Cut> {
    let mut cuts = Vec::new();
    // those begun, each once at most
    let mut open: Vec<(Sign, Range<usize>)> = Vec::new();
    let mut links = links.iter().peekable();
    let mut i = 0;
    while let Some(c) = text[i..].chars().next() {
        while links.next_if(|l| l.start < i).is_some() {}
        if let Some(link) = links.next_if(|l| l.start == i) {
            i = link.end;
            continue;
        }
        let rest = &text[i..];
        if rest.starts_with(SHRUG) {
            i += SHRUG.len();
            continue;
        }
        if c == '\\' && rest[1..].starts_with(|n| SIGNS.contains(n)) {
            cuts.push(Cut {
                at: i..i + 1,
                does: None,
            });
            i += 2;
            continue;
        }
        if !SIGNS.contains(c) {
            i += c.len_utf8();
            continue;
        }
        let run = rest.len() - rest.trim_start_matches(c).len();
        let end = i + run;
        if c == '`' {
            i = match code_end(text, end, run) {
                Some(close) => {
                    for (at, on) in [(i..end, true), (close.clone(), false)] {
                        let does = Some((Sign::Code, on));
                        cuts.push(Cut { at, does });
                    }
                    close.end
                }
                None => end,
            };
            continue;
        }
        let star_first = open.last().is_some_and(|(s, _)| *s == Sign::Italic(true));
        let signs: &[(Sign, usize)] = match (c, run) {
            ('*', 1) => &[(Sign::Italic(true), 1)],
            ('*', 2) => &[(Sign::Bold, 2)],
            ('*', 3) if star_first => &[(Sign::Italic(true), 1), (Sign::Bold, 2)],
            ('*', 3) => &[(Sign::Bold, 2), (Sign::Italic(true), 1)],
            ('_', 1) => &[(Sign::Italic(false), 1)],
            ('~', 2) => &[(Sign::Struck, 2)],
            ('|', 2) => &[(Sign::Hidden, 2)],
            _ => &[],
        };
        let (before, after) = (text[..i].chars().next_back(), text[end..].chars().next());
        let blank = |c: Option<char>| c.is_none_or(char::is_whitespace);
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        for &(sign, len) in signs {
            let at = i..i + len;
            i += len;
            let was = open.iter().position(|(s, _)| *s == sign);
            let ends = !blank(before) && !(sign.is_single() && word(after));
            match was {
                Some(n) if ends => {
                    let first = open[n].1.clone();
                    // those begun since have no other half
                    open.truncate(n);
                    for (at, on) in [(first, true), (at, false)] {
                        let does = Some((sign, on));
                        cuts.push(Cut { at, does });
                    }
                }
                _ if !blank(after) && !(sign.is_single() && word(before)) => {
                    if let Some(n) = was {
                        open.remove(n);
                    }
                    open.push((sign, at));
                }
                _ => {}
            }
        }
        i = end;
    }
    cuts.sort_by_key(|c| c.at.start);
    cuts
}

/// Where the code begun before `from` by `run` signs ends.
fn code_end(text: &str, from: usize, run: usize) -> Option<Range<usize>> {
    let mut at = from;
    while let Some(next) = text[at..].find('`') {
        let start = at + next;
        let rest = &text[start..];
        let len = rest.len() - rest.trim_start_matches('`').len();
        if len == run {
            let some = !text[from..start].trim().is_empty();
            return some.then_some(start..start + len);
        }
        at = start + len;
    }
    None
}

fn inline(kind: Kind, source: &str, covered: bool) -> Block {
    let mut block = Block::new(kind, String::with_capacity(source.len()));
    let links = links(source);
    let cuts = cuts(source, &links);
    let mut links = links.into_iter().peekable();
    let mut form = Form::default();
    let mut from = 0;
    let end = Cut {
        at: source.len()..source.len(),
        does: None,
    };
    for cut in cuts.into_iter().chain([end]) {
        let start = block.text.len();
        let covers = covered && form.hidden;
        // a link has no sign in it
        while let Some(link) = links.next_if(|l| l.end <= cut.at.start) {
            if !covers && !form.code {
                let to = start + link.start - from;
                block.links.push(to..to + link.len());
            }
        }
        let own = &source[from..cut.at.start];
        match covers {
            true => block.text.extend(own.chars().map(|c| match c {
                c if c.is_whitespace() => c,
                _ => COVER,
            })),
            false => block.text.push_str(own),
        }
        let end = block.text.len();
        match block.forms.last_mut() {
            Some((r, f)) if r.end == start && *f == form => r.end = end,
            _ if form != Form::default() && start < end => block.forms.push((start..end, form)),
            _ => {}
        }
        if let Some((sign, on)) = cut.does {
            sign.set(&mut form, on);
        }
        from = cut.at.end;
    }
    block
}

impl Block {
    fn new(kind: Kind, text: String) -> Self {
        Self {
            kind,
            text,
            forms: Vec::new(),
            links: Vec::new(),
        }
    }

    /// Keep what is before `end`.
    fn cut(&mut self, end: usize) {
        self.text.truncate(end);
        self.text.truncate(self.text.trim_end().len());
        let end = self.text.len();
        self.links.retain(|l| l.end <= end);
        self.forms.retain_mut(|(r, _)| {
            r.end = r.end.min(end);
            r.start < r.end
        });
    }
}

/// Keep the start of a message, at most so many lines and characters of it.
/// Whether some was left out.
pub fn fold(blocks: &mut Vec<Block>, mut lines: usize, mut chars: usize) -> bool {
    for (i, b) in blocks.iter_mut().enumerate() {
        let line = lines.checked_sub(1).map_or(Some(0), |last| {
            b.text.match_indices('\n').nth(last).map(|l| l.0)
        });
        let char = b.text.char_indices().nth(chars).map(|c| c.0);
        if let Some(end) = line.into_iter().chain(char).min() {
            b.cut(end);
            let kept = i + usize::from(!b.text.is_empty());
            blocks.truncate(kept);
            return true;
        }
        lines -= 1 + b.text.matches('\n').count();
        chars -= b.text.chars().count();
    }
    false
}

/// The first link of a message that shows, on the web.
pub fn first_link(body: &str) -> Option<String> {
    let blocks = parse(body, true).into_iter();
    let mut links = blocks.flat_map(|b| {
        let of = |r: Range<usize>| b.text[r].to_string();
        b.links.clone().into_iter().map(of).collect::<Vec<_>>()
    });
    links.find(|l| l.starts_with("https://") || l.starts_with("http://"))
}

/// A message where nothing has a form: without its signs, and with what is
/// hidden covered.
pub fn plain(body: &str) -> String {
    let texts = parse(body, true).into_iter().map(|b| b.text);
    texts.collect::<Vec<_>>().join("\n")
}

/// Whether nothing of a message would show: it is empty, or its signs are
/// around nothing that anyone sees.
pub fn shows_nothing(body: &str) -> bool {
    parse(body, false).iter().all(|b| blank(&b.text))
}

/// Where the links of a text are: web pages, and invites to Hearth.
fn links(text: &str) -> Vec<Range<usize>> {
    let mut links: Vec<Range<usize>> = Vec::new();
    for (start, _) in text.match_indices("://") {
        let Some(scheme) = ["https", "http", "hearth"]
            .into_iter()
            .find(|s| text[..start].ends_with(s))
        else {
            continue;
        };
        let from = start - scheme.len();
        let inside = links.last().is_some_and(|l| l.contains(&from));
        if inside || text[..from].ends_with(char::is_alphanumeric) {
            continue;
        }
        let rest = &text[from..];
        let end = rest.find(|c: char| c.is_whitespace() || "<>\"`|".contains(c));
        let mut link = &rest[..end.unwrap_or(rest.len())];
        let count = |c| link.matches(c).count();
        let mut unopened = count(')').saturating_sub(count('('));
        // what ends the sentence is not the link's, nor a parenthesis it does
        // not open
        while let Some(shorter) = link
            .strip_suffix(|c| ".,;:!?'*_~…»".contains(c))
            .or_else(|| {
                let shorter = link.strip_suffix(')').filter(|_| unopened > 0)?;
                unopened -= 1;
                Some(shorter)
            })
        {
            link = shorter;
        }
        if link.len() > scheme.len() + 3 {
            links.push(from..from + link.len());
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The signs it understood, as tags.
    fn tagged(body: &str) -> String {
        let blocks = parse(body, false).into_iter().map(|b| {
            let mut out = String::new();
            let mut at = 0;
            for (r, f) in &b.forms {
                assert!(at <= r.start && r.start < r.end, "{:?}", b.forms);
                let on = [
                    (f.bold, 'b'),
                    (f.italic, 'i'),
                    (f.struck, 's'),
                    (f.code, 'c'),
                    (f.hidden, 'h'),
                ];
                let on: String = on.iter().filter(|(on, _)| *on).map(|(_, c)| c).collect();
                out += &format!("{}<{on}:{}>", &b.text[at..r.start], &b.text[r.clone()]);
                at = r.end;
            }
            out += &b.text[at..];
            match b.kind {
                Kind::Text => out,
                Kind::Quote => format!("[quote {out}]"),
                Kind::Code => format!("[code {out}]"),
            }
        });
        blocks.collect::<Vec<_>>().join("/")
    }

    #[test]
    fn signs_around_words_give_them_a_form() {
        for (body, expected) in [
            ("plain", "plain"),
            ("a **b** c", "a <b:b> c"),
            ("*a* _b_ ~~c~~ ||d||", "<i:a> <i:b> <s:c> <h:d>"),
            ("**a *b* c**", "<b:a ><bi:b><b: c>"),
            ("***a*** b", "<bi:a> b"),
            ("**_a_**", "<bi:a>"),
            ("||**a** b||", "<bh:a><h: b>"),
            ("(*a*), **é**!", "(<i:a>), <b:é>!"),
            ("**a\nb**", "<b:a\nb>"),
            ("un**believ**able", "un<b:believ>able"),
            ("*a *b*", "*a <i:b>"),
            ("**a *b** c*", "<b:a *b> c*"),
            ("*a* https://b.c/*d* *e*", "<i:a> https://b.c/*d* <i:e>"),
        ] {
            assert_eq!(tagged(body), expected, "{body}");
        }
    }

    #[test]
    fn what_is_no_sign_stays() {
        for body in [
            "2*3*4",
            "2 * 3 * 4",
            "snake_case_name",
            "__init__",
            "a || b || c",
            "~5 ~6",
            "** a**",
            "**a **",
            "****",
            "****a****",
            "||||",
            "*",
            "** b",
            "a*",
            "`",
            "` `",
            "a ``b` c",
            "```",
            "``` ```",
            ">",
            ">_<",
            ">3 you",
            "¯\\_(ツ)_/¯",
            "\\\\server\\share",
            "https://a.b/_c_/*d*/e",
            "* one\n* two",
        ] {
            assert_eq!(tagged(body), body);
        }
    }

    #[test]
    fn a_backslash_shows_the_sign_after_it() {
        assert_eq!(tagged("\\*a\\* **b\\*** \\`c`"), "*a* <b:b*> `c`");
        assert_eq!(tagged("\\> a"), "> a");
        assert_eq!(tagged("\\a \\"), "\\a \\");
    }

    #[test]
    fn code_has_no_other_form() {
        assert_eq!(tagged("a `**b** _c_` d"), "a <c:**b** _c_> d");
        assert_eq!(tagged("``a`b`` c"), "<c:a`b> c");
        assert_eq!(tagged("**a `b**` c**"), "<b:a ><bc:b**><b: c>");
        let blocks = parse("`https://a.b` https://c.d", false);
        let b = &blocks[0];
        assert_eq!(b.links.len(), 1);
        assert_eq!(&b.text[b.links[0].clone()], "https://c.d");
    }

    #[test]
    fn blocks_are_apart() {
        for (body, expected) in [
            ("```\nlet *a* = 1;\n```", "[code let *a* = 1;]"),
            ("```rust\nfn a() {\n}\n```", "[code fn a() {\n}]"),
            ("```\n  a\n\n  b\n```", "[code   a\n\n  b]"),
            ("so ```a b``` *c*", "so /[code a b]/ <i:c>"),
            ("a\n```\nb c\n```\nd", "a/[code b c]/d"),
            ("```one``` ```two```", "[code one]/[code two]"),
            ("```a b\nc```", "[code a b\nc]"),
            ("> a\n> *b*\nc", "[quote a\n<i:b>]/c"),
            ("a\n\n> b\n>\n> c\n\nd", "a/[quote b\n\nc]/d"),
            ("```\n> a\n```", "[code > a]"),
            ("**a\n> b**", "**a/[quote b**]"),
        ] {
            assert_eq!(tagged(body), expected, "{body}");
        }
    }

    #[test]
    fn what_is_hidden_is_covered_with_its_links() {
        let body = "https://a.b ||*é f* https://c.d|| https://e.f";
        let shown = |covered| {
            let b = parse(body, covered).remove(0);
            let links = b.links.iter().map(|l| b.text[l.clone()].to_string());
            links.collect::<Vec<_>>()
        };
        assert_eq!(shown(true), ["https://a.b", "https://e.f"]);
        assert_eq!(shown(false), ["https://a.b", "https://c.d", "https://e.f"]);
        assert_eq!(plain("a ||*é f*||\n> **b**"), "a ■ ■\nb");
        assert_eq!(plain("```\n||a||\n```"), "||a||");
    }

    #[test]
    fn a_long_message_shows_its_start() {
        let start = |body: &str, lines, chars| {
            let mut blocks = parse(body, false);
            let folded = fold(&mut blocks, lines, chars);
            let texts: Vec<_> = blocks.iter().map(|b| b.text.clone()).collect();
            (folded, texts.join("/"))
        };
        assert_eq!(start("hello\nyou", 2, 9), (false, "hello\nyou".into()));
        assert_eq!(start("hello\nyou", 1, 9), (true, "hello".into()));
        assert_eq!(start("hello\nyou", 2, 8), (true, "hello\nyo".into()));
        assert_eq!(start("éé", 1, 1), (true, "é".into()));
        assert_eq!(start("a\n> b\n> c\nd", 4, 99), (false, "a/b\nc/d".into()));
        assert_eq!(start("a\n> b\n> c\nd", 3, 99), (true, "a/b\nc".into()));
        assert_eq!(start("a\n> b\n> c\nd", 2, 99), (true, "a/b".into()));
        assert_eq!(start("a\n> b\n> c\nd", 9, 1), (true, "a".into()));
        assert_eq!(start("a \n b", 1, 99), (true, "a".into()));

        let mut blocks = parse("**ab** *cd* https://a.b ~~e~~", false);
        assert!(fold(&mut blocks, 9, 4));
        let b = &blocks[0];
        assert_eq!((b.text.as_str(), b.forms.len()), ("ab c", 2));
        assert!(b.forms[1].0 == (3..4) && b.links.is_empty());

        // a form that begins where the text now ends goes too
        let mut blocks = parse("||ab||*cd*", false);
        assert_eq!(blocks[0].forms.len(), 2);
        assert!(fold(&mut blocks, 9, 2));
        assert_eq!(blocks[0].forms.len(), 1);
        let mut blocks = parse("**ab** *cd* https://a.b ~~e~~", false);
        assert!(fold(&mut blocks, 9, 18));
        assert_eq!((blocks[0].links.len(), blocks[0].forms.len()), (1, 2));
    }

    #[test]
    fn a_long_row_of_signs_is_read_at_once() {
        let start = std::time::Instant::now();
        for sign in [
            "*a ", "`", "` ", "_a_ ", "||", "|| a", "```a", "> a\n\n", "\\*",
        ] {
            parse(&sign.repeat(40_000), true);
        }
        let rows: String = (1..400).map(|n| "`".repeat(n) + " ").collect();
        parse(&rows, true);
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    }

    #[test]
    fn a_link_with_a_long_tail_is_found_at_once() {
        let text = format!("http://a.b/(x){}", ")".repeat(1_000_000));
        let found = links(&text);
        assert_eq!(found.len(), 1);
        assert_eq!(&text[found[0].clone()], "http://a.b/(x)");
    }

    #[test]
    fn links_end_where_people_expect() {
        for (text, expected) in [
            ("see https://a.b/c?d=e#f.", &["https://a.b/c?d=e#f"][..]),
            (
                "(http://a.b) and https://w/X_(y)",
                &["http://a.b", "https://w/X_(y)"],
            ),
            (
                "<https://é.fr/ü>, «https://a.b»",
                &["https://é.fr/ü", "https://a.b"],
            ),
            ("hearth://add/7Hq?name=Bob!", &["hearth://add/7Hq?name=Bob"]),
            (
                "https://a.b/?u=https://c.d",
                &["https://a.b/?u=https://c.d"],
            ),
            ("ftp://a xhttp://b https:// http://...", &[]),
            ("://", &[]),
        ] {
            let found: Vec<_> = links(text).into_iter().map(|l| &text[l]).collect();
            assert_eq!(found, expected, "{text}");
        }
    }
}
