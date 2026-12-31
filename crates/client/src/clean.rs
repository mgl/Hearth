//! Text from others, as it may be shown: it does not pass for something else,
//! nor cover what is around it.

use unicode_segmentation::UnicodeSegmentation;

/// Characters that make one on screen: the longest emojis have about ten.
/// Marks piled up on a letter would cover the lines around.
const MAX_CLUSTER: usize = 16;

/// Characters that change the order of others, or that nobody sees: with them
/// a name passes for another one, or for none. Joiners are not among them:
/// emojis and some scripts need them.
pub fn deceives(c: char) -> bool {
    matches!(
        c,
        '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{ad}'
            | '\u{34f}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{2060}'..='\u{2065}'
            | '\u{206a}'..='\u{206f}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}'
    )
}

/// Whether nothing of `s` shows.
pub fn blank(s: &str) -> bool {
    let joins = |c| {
        matches!(
            c,
            '\u{180b}'..='\u{180f}'
                | '\u{200c}'
                | '\u{200d}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{fff0}'..='\u{fff8}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
    };
    s.chars()
        .all(|c| c.is_whitespace() || c.is_control() || deceives(c) || joins(c))
}

/// At most `max` characters of `s`, on one line or on several.
pub fn clean(s: &str, max: usize, multiline: bool) -> String {
    let kept = |c: &char| match multiline {
        true => !c.is_control() || matches!(c, '\n' | '\t'),
        false => !c.is_control() && !deceives(*c),
    };
    // first, or the blanks around it would count
    let text: String = s.trim().chars().filter(kept).take(max).collect();
    let clusters = text.graphemes(true);
    let text: String = clusters.flat_map(|g| g.chars().take(MAX_CLUSTER)).collect();
    match text.trim() {
        t if blank(t) => String::new(),
        t => t.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_does_not_pass_for_another() {
        for (name, shown) in [
            ("Bob\u{202e}ecilA", "BobecilA"),
            ("Al\u{200b}ice\u{2060}", "Alice"),
            ("\u{3164}\u{200b}", ""),
            ("\u{200d}\u{fe0f} \u{200c}", ""),
            ("Zoé 🇫🇷", "Zoé 🇫🇷"),
            // these need their joiners
            ("👩‍👩‍👧‍👦", "👩‍👩‍👧‍👦"),
            ("می‌خواهم", "می‌خواهم"),
        ] {
            assert_eq!(clean(name, 48, false), shown, "{name:?}");
        }
    }

    #[test]
    fn marks_do_not_pile_up() {
        let pile = format!("a{}b", "\u{301}".repeat(500));
        let shown = format!("a{}b", "\u{301}".repeat(MAX_CLUSTER - 1));
        assert_eq!(clean(&pile, 8000, true), shown);
        let scotland = "🏴󠁧󠁢󠁳󠁣󠁴󠁿";
        assert_eq!(clean(scotland, 10, true), scotland);
    }

    #[test]
    fn a_message_keeps_the_order_its_language_needs() {
        let text = "שלום \u{200f}(1)\nabc";
        assert_eq!(clean(text, 100, true), text);
        for nothing in ["\n\u{200d}\n", "\u{200b}", "\u{2800} \u{3164}", "\u{180b}"] {
            assert_eq!(clean(nothing, 100, true), "", "{nothing:?}");
        }
    }
}
