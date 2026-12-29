//! Naming someone in a message: `@` and the name they gave themselves.

use std::ops::Range;

/// Where `body` names `name`, in any case.
pub fn mentions(body: &str, name: &str) -> Vec<Range<usize>> {
    if name.is_empty() {
        return Vec::new();
    }
    let ends = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
    body.match_indices('@')
        .filter(|(at, _)| ends(body[..*at].chars().next_back()))
        .filter_map(|(at, _)| {
            let mut rest = body[at + 1..].chars();
            for c in name.chars() {
                if !rest.next()?.to_lowercase().eq(c.to_lowercase()) {
                    return None;
                }
            }
            let end = body.len() - rest.as_str().len();
            ends(rest.next()).then_some(at..end)
        })
        .collect()
}

/// What names everyone in a group, in every language: what is sent is what
/// the others read.
pub const EVERYONE: &str = "everyone";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mention_is_a_whole_name() {
        let found = |body: &str, name| -> Vec<String> {
            let all = mentions(body, name).into_iter();
            all.map(|r| body[r].to_string()).collect()
        };
        assert_eq!(found("@ann, @ANN (@Ann)", "Ann"), ["@ann", "@ANN", "@Ann"]);
        assert_eq!(found("hey @Zoé Li!", "zoÉ li"), ["@Zoé Li"]);
        for body in ["@anna", "bob@ann", "ann", "@an", "@", ""] {
            assert!(found(body, "ann").is_empty(), "{body}");
        }
        assert!(found("@ @", "").is_empty());
    }
}
