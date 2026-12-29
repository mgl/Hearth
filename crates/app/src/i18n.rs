//! The language of the interface: that of the system or of the browser, or
//! English when Hearth is not translated into it.
//!
//! The code holds the English texts, which are also the keys of the
//! translations in `locales/`: `t!("Hello %{name}", name = name)`. A text
//! with a number goes through [`counted`]. The tests below check that the
//! languages and the code hold the same texts.

use gpui::SharedString;
use hearth_client::Text;
use std::sync::Mutex;

/// The languages of the interface, by their own name, with the tag of their
/// file in `locales/`.
pub const LANGUAGES: [(&str, &str); 10] = [
    ("en", "English"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("fr", "Français"),
    ("pl", "Polski"),
    ("pt-BR", "Português (Brasil)"),
    ("ru", "Русский"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("zh-CN", "简体中文"),
];

/// The language that the settings ask for, `None` being that of the system.
#[derive(Clone, Copy)]
struct Chosen {
    tag: Option<&'static str>,
    /// By `HEARTH_LANG` or the page's address, whatever the profile says.
    forced: bool,
}

static CHOSEN: Mutex<Chosen> = Mutex::new(Chosen {
    tag: None,
    forced: false,
});

/// Starts with `forced`, if Hearth speaks it, or as the system is.
pub fn init(forced: Option<String>) {
    rust_i18n::extend!(gpui_component);
    let tag = forced.and_then(|f| spoken([f]));
    CHOSEN.lock().unwrap().forced = tag.is_some();
    choose(tag);
}

/// What the profile says, once it is open; tells whether it changes the
/// language.
pub fn saved(tag: Option<String>) -> bool {
    let before = rust_i18n::locale().to_string();
    if !CHOSEN.lock().unwrap().forced {
        choose(tag.and_then(|t| spoken([t])));
    }
    *before != *rust_i18n::locale()
}

/// What the user picked.
pub fn chosen() -> Option<&'static str> {
    CHOSEN.lock().unwrap().tag
}

/// What the user picks.
pub fn choose(tag: Option<&'static str>) {
    CHOSEN.lock().unwrap().tag = tag;
    let tag = tag.or_else(|| spoken(sys_locale::get_locales()));
    let tag = tag.unwrap_or("en");
    rust_i18n::set_locale(tag);
    #[cfg(target_arch = "wasm32")]
    if let Some(page) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        // for screen readers, and for the browser's choice of Han glyphs
        let _ = page.set_attribute("lang", tag);
    }
}

/// The first of the wanted languages (BCP 47 tags, best first) that Hearth
/// speaks, whatever the region: Hearth has one variant of each.
fn spoken(wanted: impl IntoIterator<Item = String>) -> Option<&'static str> {
    let base = |tag: &str| {
        let end = tag.find(['-', '_', '.', '@']).unwrap_or(tag.len());
        tag[..end].to_ascii_lowercase()
    };
    wanted
        .into_iter()
        .find_map(|w| LANGUAGES.iter().find(|(tag, _)| base(tag) == base(&w)))
        .map(|(tag, _)| *tag)
}

/// A language by its own name.
pub fn name(tag: &str) -> &'static str {
    let known = LANGUAGES.iter().find(|(t, _)| *t == tag);
    known.map_or("English", |(_, name)| name)
}

/// The form of a text that goes with `n` in a language: a CLDR plural
/// category, for whole numbers.
fn category(tag: &str, n: u64) -> &'static str {
    let (tens, units) = (n % 100, n % 10);
    let few = (2..=4).contains(&units) && !(12..=14).contains(&tens);
    match tag {
        "ja" | "ko" | "zh-CN" => "other",
        "fr" | "pt-BR" if n < 2 => "one",
        "ru" if units == 1 && tens != 11 => "one",
        "ru" | "pl" if few => "few",
        "ru" => "many",
        "pl" if n != 1 => "many",
        _ if n == 1 => "one",
        _ => "other",
    }
}

/// A text with a number: `one` and `other` are the English forms, and
/// `other` is the key of the forms in the other languages. `%{count}` is the
/// number.
pub fn counted(one: &'static str, other: &'static str, n: u64) -> SharedString {
    counted_in(&rust_i18n::locale(), one, other, n)
}

/// A text of the core, in the language.
pub fn say(text: &Text) -> SharedString {
    let tag = rust_i18n::locale();
    let key = match &text.count {
        Some((n, _)) => format!("{}.{}", text.key, category(&tag, *n)),
        None => text.key.clone(),
    };
    match crate::_rust_i18n_try_translate(&tag, &key) {
        Some(t) => text.fill(&t).into(),
        None => text.to_string().into(),
    }
}

/// A number with `digits` decimals, after a comma where people write one.
pub fn decimal(n: f64, digits: usize) -> String {
    let written = format!("{n:.digits$}");
    match &*rust_i18n::locale() {
        "en" | "ja" | "ko" | "zh-CN" => written,
        _ => written.replace('.', ","),
    }
}

/// A large number, its digits by three.
pub fn thousands(n: u32) -> String {
    let separator = match &*rust_i18n::locale() {
        "de" | "es" | "pt-BR" => '.',
        "fr" | "pl" | "ru" => '\u{a0}',
        _ => ',',
    };
    spaced(n, separator)
}

fn spaced(n: u32, separator: char) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(separator);
        }
        text.push(d);
    }
    text
}

fn counted_in(tag: &str, one: &'static str, other: &'static str, n: u64) -> SharedString {
    let key = format!("{other}.{}", category(tag, n));
    let text = crate::_rust_i18n_try_translate(tag, &key)
        .unwrap_or_else(|| if n == 1 { one } else { other }.into());
    text.replace("%{count}", &n.to_string()).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    fn chosen(wanted: &[&str]) -> &'static str {
        spoken(wanted.iter().map(|w| w.to_string())).unwrap_or("en")
    }

    #[test]
    fn large_numbers_are_cut_by_three() {
        let cut = [7, 999, 1000, 50_000, 1_234_567].map(|n| spaced(n, ','));
        assert_eq!(cut, ["7", "999", "1,000", "50,000", "1,234,567"]);
    }

    #[test]
    fn the_first_language_hearth_speaks_is_chosen() {
        assert_eq!(chosen(&["fr-CA", "en"]), "fr");
        assert_eq!(chosen(&["sv", "de_AT.UTF-8", "en"]), "de");
        assert_eq!(chosen(&["pt-PT"]), "pt-BR");
        assert_eq!(chosen(&["zh-Hans-CN"]), "zh-CN");
        assert_eq!(chosen(&["EN-gb", "fr"]), "en");
        // not Spanish: "est" is Estonian
        assert_eq!(chosen(&["est"]), "en");
        assert_eq!(chosen(&["C", ""]), "en");
        assert_eq!(chosen(&[]), "en");
    }

    #[test]
    fn numbers_take_the_form_of_the_language() {
        let forms = |tag, numbers: &[u64]| {
            let forms = numbers.iter().map(|n| category(tag, *n));
            forms.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(forms("en", &[0, 1, 2, 21]), "other one other other");
        assert_eq!(forms("de", &[0, 1, 2]), "other one other");
        assert_eq!(forms("fr", &[0, 1, 2]), "one one other");
        assert_eq!(forms("ja", &[0, 1, 2]), "other other other");
        assert_eq!(
            forms("ru", &[0, 1, 2, 5, 11, 12, 21, 22, 111, 112]),
            "many one few many many many one few many many"
        );
        assert_eq!(
            forms("pl", &[0, 1, 2, 5, 11, 12, 21, 22, 111, 112]),
            "many one few many many many many few many many"
        );
    }

    #[test]
    fn an_untranslated_number_is_in_english() {
        let text = |n| counted_in("fr", "%{count} test", "%{count} tests", n);
        assert_eq!(text(1), "1 test");
        assert_eq!(text(3), "3 tests");
    }

    /// The texts of the code, and for those with a number, whether they are.
    fn texts() -> BTreeMap<String, bool> {
        fn files(dir: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    files(&path, found);
                } else if !path.ends_with("i18n.rs") && !path.ends_with("text.rs") {
                    // on Windows, Git may end the lines with \r\n
                    let source = std::fs::read_to_string(path).unwrap();
                    found.push(source.replace("\r\n", "\n"));
                }
            }
        }
        let mut sources = Vec::new();
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        files(&here.join("src"), &mut sources);
        // the core's own: text!(…) and Text::counted(…)
        files(&here.join("../client/src"), &mut sources);
        let mut texts = BTreeMap::new();
        for source in &sources {
            for (call, number) in [("t!(", false), ("text!(", false), ("counted(", true)] {
                for (at, _) in source.match_indices(call) {
                    // not `print!(`
                    if source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let mut rest = &source[at + call.len()..];
                    let mut text = literal(&mut rest);
                    if number && text.is_some() {
                        rest = rest.trim_start().trim_start_matches(',');
                        text = literal(&mut rest);
                    }
                    let line = source[..at].lines().count();
                    let text = text.unwrap_or_else(|| panic!("line {line}: not a literal text"));
                    texts.insert(text, number);
                }
            }
        }
        texts
    }

    /// Takes the string literal at the start of `code`.
    fn literal(code: &mut &str) -> Option<String> {
        let mut chars = code.trim_start().strip_prefix('"')?.chars();
        let mut text = String::new();
        loop {
            match chars.next()? {
                '"' => break,
                '\\' => match chars.next()? {
                    '\n' => {
                        let rest = chars.as_str().trim_start();
                        chars = rest.chars();
                    }
                    'n' => text.push('\n'),
                    c => text.push(c),
                },
                c => text.push(c),
            }
        }
        *code = chars.as_str();
        Some(text)
    }

    /// The `%{names}` of a text.
    fn names(text: &str) -> BTreeSet<&str> {
        let parts = text.split("%{").skip(1);
        parts.map(|p| p.split('}').next().unwrap()).collect()
    }

    /// Every text is in every language, with the same names, and in the
    /// forms that numbers take there; no language holds a text that the code
    /// has lost.
    #[test]
    fn every_text_is_in_every_language() {
        let texts = texts();
        let mut wrong = Vec::new();
        for (tag, _) in LANGUAGES.iter().filter(|(tag, _)| *tag != "en") {
            let mut wanted = BTreeMap::new();
            for (text, number) in &texts {
                if *number {
                    for n in 0..200 {
                        wanted.insert(format!("{text}.{}", category(tag, n)), text);
                    }
                } else {
                    wanted.insert(text.clone(), text);
                }
            }
            for (key, text) in &wanted {
                match crate::_rust_i18n_try_translate(tag, key) {
                    None => wrong.push(format!("{tag}: missing: {key}")),
                    Some(t) => {
                        let (said, mut wanted) = (names(&t), names(text));
                        // "Send this file?" says the number, where 21 has another form
                        if key.ends_with(".one") && category(tag, 21) != "one" {
                            wanted.retain(|n| *n != "count" || said.contains(n));
                        }
                        if said != wanted {
                            wrong.push(format!("{tag}: not the names of the English: {key}"));
                        }
                    }
                }
            }
            let messages =
                rust_i18n::Backend::messages_for_locale(crate::_rust_i18n_backend(), tag);
            for (key, _) in messages.expect("no file for the language") {
                if !key.starts_with("gpui_component.") && !wanted.contains_key(&*key) {
                    wrong.push(format!("{tag}: no longer in the code: {key}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
