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
}
