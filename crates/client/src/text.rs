//! Texts for the user that the core writes. It does not know the language:
//! the interface translates them, from the English that is their key.

use serde::{Deserialize, Serialize};
use std::fmt;

/// An English text with its values apart. `Display` writes it in English.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    /// The English text, with a `%{name}` for each value; of a text with a
    /// number, the plural.
    pub key: String,
    pub values: Vec<(String, String)>,
    /// The number, and the English text for one.
    pub count: Option<(u64, String)>,
}

/// `text!("Could not save: %{error}", error = e)`: a [`Text`], which must be
/// in the translations of the interface (`crates/app/locales`).
macro_rules! text {
    ($key:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::text::Text {
            key: $key.into(),
            values: vec![$((stringify!($name).into(), $value.to_string())),*],
            count: None,
        }
    };
}
pub(crate) use text;

impl Text {
    /// A text with a number, written `%{count}`.
    pub(crate) fn counted(one: &str, other: &str, n: u64) -> Self {
        Self {
            key: other.into(),
            values: vec![("count".into(), n.to_string())],
            count: Some((n, one.into())),
        }
    }

    /// In the language `tag`, if `translate` knows the key there: that of a
    /// text with a number ends with its [`plural`]. In English if not.
    pub fn said<T: AsRef<str>>(&self, tag: &str, translate: impl Fn(&str) -> Option<T>) -> String {
        let said = match &self.count {
            Some((n, _)) => translate(&format!("{}.{}", self.key, plural(tag, *n))),
            None => translate(&self.key),
        };
        said.map_or_else(|| self.to_string(), |t| self.fill(t.as_ref()))
    }

    /// Puts the values in a text, this one or its translation.
    pub fn fill(&self, text: &str) -> String {
        // in one pass: a value may itself hold a `%{name}`
        let mut filled = String::with_capacity(text.len());
        let mut parts = text.split("%{");
        filled.push_str(parts.next().unwrap_or_default());
        for part in parts {
            let known = part.split_once('}').and_then(|(name, rest)| {
                let value = self.values.iter().find(|(n, _)| n == name)?;
                Some((&value.1, rest))
            });
            match known {
                Some((value, rest)) => {
                    filled.push_str(value);
                    filled.push_str(rest);
                }
                None => {
                    filled.push_str("%{");
                    filled.push_str(part);
                }
            }
        }
        filled
    }
}

/// The form of a text that goes with `n` in a language: a CLDR plural
/// category, for whole numbers.
pub fn plural(tag: &str, n: u64) -> &'static str {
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

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let english = match &self.count {
            Some((1, one)) => one,
            _ => &self.key,
        };
        f.write_str(&self.fill(english))
    }
}

/// What is shown as it is: a name, a message, the error of a system.
impl From<String> for Text {
    fn from(s: String) -> Self {
        text!("%{text}", text = s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_written_with_its_values() {
        let t = text!("%{who} uses %{relay}.", who = "Ann %{relay}", relay = 7);
        assert_eq!(t.to_string(), "Ann %{relay} uses 7.");
        assert_eq!(
            t.fill("%{relay} : %{who}, %{what} %{"),
            "7 : Ann %{relay}, %{what} %{"
        );
        assert_eq!(
            Text::from("100 %{who}".to_string()).to_string(),
            "100 %{who}"
        );
    }

    #[test]
    fn a_number_has_two_forms_in_english() {
        let texts = [0, 1, 2].map(|n| Text::counted("one file", "%{count} files", n).to_string());
        assert_eq!(texts, ["0 files", "one file", "2 files"]);
    }

    #[test]
    fn numbers_take_the_form_of_the_language() {
        let forms = |tag, numbers: &[u64]| {
            let forms = numbers.iter().map(|n| plural(tag, *n));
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
    fn a_text_is_said_in_a_language_that_has_it() {
        let french = |key: &str| match key {
            "%{count} files.one" => Some("%{count} fichier"),
            "%{count} files.other" => Some("%{count} fichiers"),
            _ => None,
        };
        let texts = [0, 1, 2].map(|n| {
            let t = Text::counted("one file", "%{count} files", n);
            t.said("fr", french)
        });
        assert_eq!(texts, ["0 fichier", "1 fichier", "2 fichiers"]);
        assert_eq!(text!("Hello").said("fr", french), "Hello");
    }
}
