//! What a bot adds to its messages, for people to use: a card, buttons and
//! menus, and the forms that these open.
//!
//! What someone does with them goes to the bot alone ([`Act`]), and so does its
//! answer to them ([`Answer`]). Only the parts of a bot are shown: a button of
//! anyone else would pass for one of the app.

use crate::api::MsgId;
use crate::clean::clean;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Rows of buttons and menus under a message, at most.
pub const MAX_ROWS: usize = 5;
/// Buttons in a row, at most.
pub const MAX_BUTTONS: usize = 5;
/// Options of a menu, at most.
pub const MAX_OPTIONS: usize = 25;
/// Fields of a card, at most.
pub const MAX_FIELDS: usize = 25;
/// Questions of a form, at most.
pub const MAX_QUESTIONS: usize = 5;
/// Longest name of a part, for the bot, in bytes.
pub const MAX_KEY: usize = 100;
/// Longest text on a button or an option, in characters.
pub const MAX_LABEL: usize = 80;
/// Longest text that goes with one of them, in characters.
pub const MAX_HINT: usize = 100;
/// Longest title of a card or a form, in characters.
pub const MAX_TITLE: usize = 200;
/// Longest text in a field of a card, or answer to a question, in characters.
pub const MAX_VALUE: usize = 1000;
/// Longest link, in bytes.
const MAX_LINK: usize = 512;
/// Colors a card may have, those of roles.
const COLORS: u8 = crate::rights::ROLE_COLORS;

/// Around and under the text of a message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parts {
    /// Around the text.
    pub card: Option<Card>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// Over the text, or empty.
    pub title: String,
    pub color: Option<u8>,
    /// Under the text.
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub value: String,
    /// It fits beside others.
    pub short: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Row {
    Buttons(Vec<Button>),
    Menu(Menu),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Button {
    pub label: String,
    pub look: Look,
    pub does: Does,
    /// It shows, and does nothing.
    pub off: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Look {
    #[default]
    Plain,
    Primary,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Does {
    /// The bot is told, by this name.
    Tell(String),
    /// Opens this page; the bot is not told.
    Open(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Menu {
    /// Its name, for the bot.
    pub key: String,
    /// What it shows while nothing is chosen.
    pub hint: String,
    pub options: Vec<Choice>,
    /// How many are chosen.
    pub least: u8,
    pub most: u8,
    pub off: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// What the bot is told.
    pub value: String,
    pub label: String,
    pub about: String,
}

/// Questions that a bot asks at once, in a dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form {
    /// Its name, for the bot.
    pub key: String,
    pub title: String,
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub key: String,
    pub label: String,
    pub hint: String,
    /// What is there at first.
    pub value: String,
    pub required: bool,
    /// On several lines.
    pub long: bool,
}

/// What someone does with the parts of a message of a bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Act {
    Press(String),
    Choose {
        key: String,
        values: Vec<String>,
    },
    /// The answers to a form, by question.
    Fill {
        key: String,
        answers: Vec<(String, String)>,
    },
}

/// What a bot answers to one person, once, for something they did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    /// They alone see it, and it is not kept.
    Aside(String),
    Ask(Form),
}

/// What an [`Act`] is about: the message, and what its sender calls this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ActOn {
    pub message: MsgId,
    pub act: [u8; 16],
}

impl ActOn {
    /// Something new done with this message.
    pub fn new(message: MsgId) -> Self {
        let act = hearth_crypto::prims::random();
        Self { message, act }
    }
}

fn is_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= MAX_KEY
}

/// Whether a button may open it: a page of the web, and nothing that hides
/// where it leads.
fn is_link(link: &str) -> bool {
    let rest = link.strip_prefix("https://");
    let host = rest.map(|r| r.split(['/', '?', '#', '\\']).next().unwrap_or_default());
    host.is_some_and(|h| !h.is_empty() && !h.contains('@'))
        && link.len() <= MAX_LINK
        && link.bytes().all(|b| b.is_ascii_graphic())
}

impl Parts {
    /// As they may be shown, or `None` if nothing is left. A name serves once:
    /// what is done with a part says which by it.
    pub fn clean(self) -> Option<Self> {
        let card = self.card.and_then(Card::clean);
        let mut once = HashSet::new();
        let rows = self.rows.into_iter().take(MAX_ROWS);
        let rows: Vec<_> = rows.filter_map(|r| r.clean(&mut once)).collect();
        (card.is_some() || !rows.is_empty()).then_some(Self { card, rows })
    }

    /// The text of the card around `body`, or of the rest if there is none.
    pub fn around(&self, body: &str) -> String {
        let mut lines = Vec::new();
        let card = self.card.as_ref();
        lines.extend(card.map(|c| match c.title.is_empty() {
            true => String::new(),
            false => format!("**{}**", c.title),
        }));
        lines.push(body.into());
        let fields = card.into_iter().flat_map(|c| &c.fields);
        lines.extend(
            fields.map(|f| match (f.name.is_empty(), f.value.is_empty()) {
                (false, false) => format!("**{}** {}", f.name, f.value),
                _ => format!("{}{}", f.name, f.value),
            }),
        );
        lines.retain(|l| !l.is_empty());
        if lines.is_empty() {
            lines.extend(self.rows.iter().flat_map(|r| match r {
                Row::Buttons(all) => all.iter().map(|b| b.label.clone()).collect(),
                Row::Menu(m) => vec![m.hint.clone()],
            }));
        }
        lines.join("\n")
    }

    /// Whether someone can do this with them.
    pub fn allow(&self, act: &Act) -> bool {
        match act {
            Act::Press(key) => self.rows.iter().any(|r| match r {
                Row::Buttons(all) => all
                    .iter()
                    .any(|b| !b.off && matches!(&b.does, Does::Tell(k) if k == key)),
                Row::Menu(_) => false,
            }),
            Act::Choose { key, values } => self.rows.iter().any(|r| match r {
                Row::Menu(m) => m.key == *key && m.allows(values),
                Row::Buttons(_) => false,
            }),
            // of a form, which is no part of the message
            Act::Fill { .. } => false,
        }
    }
}

impl Card {
    fn clean(self) -> Option<Self> {
        let fields = self.fields.into_iter().filter_map(|f| {
            let name = clean(&f.name, MAX_LABEL, false);
            let value = clean(&f.value, MAX_VALUE, true);
            let short = f.short;
            (!name.is_empty() || !value.is_empty()).then_some(Field { name, value, short })
        });
        let card = Self {
            title: clean(&self.title, MAX_TITLE, false),
            color: self.color.map(|c| c % COLORS),
            fields: fields.take(MAX_FIELDS).collect(),
        };
        (card != Self::default()).then_some(card)
    }
}

impl Row {
    fn clean(self, once: &mut HashSet<String>) -> Option<Self> {
        let mut new = |key: &str| is_key(key) && once.insert(key.into());
        match self {
            Self::Buttons(all) => {
                let all = all.into_iter().filter_map(|mut b| {
                    b.label = clean(&b.label, MAX_LABEL, false);
                    let good = !b.label.is_empty()
                        && match &b.does {
                            Does::Tell(key) => new(key),
                            Does::Open(link) => is_link(link),
                        };
                    good.then_some(b)
                });
                let all: Vec<_> = all.take(MAX_BUTTONS).collect();
                (!all.is_empty()).then_some(Self::Buttons(all))
            }
            Self::Menu(mut m) => {
                let mut values = HashSet::new();
                let options = m.options.into_iter().filter_map(|mut o| {
                    o.label = clean(&o.label, MAX_LABEL, false);
                    o.about = clean(&o.about, MAX_HINT, false);
                    let good =
                        !o.label.is_empty() && is_key(&o.value) && values.insert(o.value.clone());
                    good.then_some(o)
                });
                m.options = options.take(MAX_OPTIONS).collect();
                m.hint = clean(&m.hint, MAX_HINT, false);
                m.most = m.most.clamp(1, m.options.len().max(1) as u8);
                m.least = m.least.min(m.most);
                (!m.options.is_empty() && new(&m.key)).then_some(Self::Menu(m))
            }
        }
    }
}

impl Menu {
    fn allows(&self, values: &[String]) -> bool {
        let mut once = HashSet::new();
        let there = |v: &String| self.options.iter().any(|o| o.value == *v);
        !self.off
            && (usize::from(self.least)..=usize::from(self.most)).contains(&values.len())
            && values.iter().all(|v| there(v) && once.insert(v))
    }
}

impl Form {
    /// As it may be shown, or `None` if it asks nothing.
    pub fn clean(self) -> Option<Self> {
        let mut once = HashSet::new();
        let questions = self.questions.into_iter().filter_map(|q| {
            let label = clean(&q.label, MAX_LABEL, false);
            let good = !label.is_empty() && is_key(&q.key) && once.insert(q.key.clone());
            good.then(|| Question {
                label,
                hint: clean(&q.hint, MAX_HINT, false),
                value: clean(&q.value, MAX_VALUE, q.long),
                ..q
            })
        });
        let form = Self {
            title: clean(&self.title, MAX_TITLE, false),
            questions: questions.take(MAX_QUESTIONS).collect(),
            key: self.key,
        };
        (is_key(&form.key) && !form.questions.is_empty()).then_some(form)
    }

    /// The answers to give the bot, if all those it needs are there.
    pub fn fill(&self, answers: &[(String, String)]) -> Option<Act> {
        let given = |q: &Question| {
            let given = answers.iter().find(|(key, _)| *key == q.key);
            clean(given.map_or("", |(_, a)| a), MAX_VALUE, q.long)
        };
        let answers: Vec<_> = self
            .questions
            .iter()
            .map(|q| (q.key.clone(), given(q)))
            .collect();
        let lacks = |(q, (_, a)): (&Question, &(String, String))| q.required && a.is_empty();
        let key = self.key.clone();
        (!self.questions.iter().zip(&answers).any(lacks)).then_some(Act::Fill { key, answers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_written_where_it_does_not_show() {
        let field = |name: &str, value: &str| Field {
            name: name.into(),
            value: value.into(),
            short: false,
        };
        let card = Card {
            title: "Dice".into(),
            color: None,
            fields: vec![field("Best", "12"), field("", "alone"), field("Name", "")],
        };
        let rows = vec![
            Row::Buttons(vec![tell("a"), tell("b")]),
            Row::Menu(menu("m", &["x"], 1, 1)),
        ];
        let mut parts = Parts {
            card: Some(card),
            rows,
        };
        let all = "**Dice**\n7\n**Best** 12\nalone\nName";
        assert_eq!(parts.around("7"), all);
        parts.card = Some(Card::default());
        assert_eq!(parts.around("7"), "7");
        parts.card = None;
        let Row::Menu(m) = &parts.rows[1] else {
            unreachable!()
        };
        assert_eq!(parts.around(""), format!("ok\nok\n{}", m.hint));
    }

    fn button(label: &str, does: Does) -> Button {
        Button {
            label: label.into(),
            look: Look::Plain,
            does,
            off: false,
        }
    }

    fn tell(key: &str) -> Button {
        button("ok", Does::Tell(key.into()))
    }

    fn menu(key: &str, values: &[&str], least: u8, most: u8) -> Menu {
        let option = |v: &&str| Choice {
            value: v.to_string(),
            label: v.to_uppercase(),
            about: String::new(),
        };
        Menu {
            key: key.into(),
            hint: String::new(),
            options: values.iter().map(option).collect(),
            least,
            most,
            off: false,
        }
    }

    fn rows(rows: Vec<Row>) -> Option<Vec<Row>> {
        Parts { card: None, rows }.clean().map(|p| p.rows)
    }

    #[test]
    fn a_link_leads_to_a_page_that_it_shows() {
        for good in ["https://a.b", "https://a.b/c?d=e@f", "https://a.b:1/#x"] {
            assert!(is_link(good), "{good}");
        }
        let long = format!("https://{}", "a".repeat(MAX_LINK));
        for bad in [
            "http://a.b",
            "javascript:alert(1)",
            "hearth://add/x",
            "https://",
            "https:///a",
            "https://bank.com@a.b/",
            "https://a.b/ c",
            "https://\u{430}.b",
            &long[..],
        ] {
            assert!(!is_link(bad), "{bad}");
        }
        assert!(is_link(&long[..MAX_LINK]));
    }

    #[test]
    fn a_part_has_a_name_of_its_own_and_something_to_show() {
        let blank = button(" ", Does::Tell("blank".into()));
        let unsafe_link = button("go", Does::Open("http://a.b".into()));
        let all = vec![
            Row::Buttons(vec![tell("a"), tell("a"), tell(""), blank, unsafe_link]),
            Row::Menu(menu("a", &["x"], 1, 1)),
            Row::Menu(menu("m", &[], 1, 1)),
            Row::Buttons(vec![tell(&"k".repeat(MAX_KEY + 1))]),
            Row::Menu(menu("m", &["x", "x", "y"], 9, 9)),
        ];
        let left = rows(all).unwrap();
        let kept = [
            Row::Buttons(vec![tell("a")]),
            Row::Menu(menu("m", &["x", "y"], 2, 2)),
        ];
        assert_eq!(left, kept);
        assert_eq!(rows(vec![Row::Buttons(Vec::new())]), None);
    }

    #[test]
    fn there_are_so_many_parts_at_most() {
        let many = |r: usize| {
            let all = (0..9).map(|b| tell(&format!("{r}-{b}")));
            Row::Buttons(all.collect())
        };
        let left = rows((0..9).map(many).collect()).unwrap();
        assert_eq!(left.len(), MAX_ROWS);
        assert!(
            left.iter()
                .all(|r| matches!(r, Row::Buttons(b) if b.len() == MAX_BUTTONS))
        );
        let values: Vec<_> = (0..40).map(|n| n.to_string()).collect();
        let values: Vec<_> = values.iter().map(|v| &v[..]).collect();
        let left = rows(vec![Row::Menu(menu("m", &values, 0, 40))]).unwrap();
        let Row::Menu(m) = &left[0] else { panic!() };
        assert_eq!((m.options.len(), m.least, m.most), (MAX_OPTIONS, 0, 25));
        let left = rows(vec![Row::Menu(menu("m", &values, 0, 0))]).unwrap();
        assert!(matches!(&left[0], Row::Menu(m) if m.most == 1));
    }

    #[test]
    fn a_card_shows_what_it_has() {
        let field = |name: &str, value: &str| Field {
            name: name.into(),
            value: value.into(),
            short: true,
        };
        let clean = |card| {
            Parts {
                card: Some(card),
                rows: Vec::new(),
            }
            .clean()
            .and_then(|p| p.card)
        };
        assert_eq!(clean(Card::default()), None);
        let card = clean(Card {
            title: " Hi\n".into(),
            color: Some(COLORS + 2),
            fields: vec![field("a", ""), field("", ""), field("", "b")],
        });
        let card = card.unwrap();
        assert_eq!((&card.title[..], card.color), ("Hi", Some(2)));
        assert_eq!(card.fields, [field("a", ""), field("", "b")]);
        let fields = vec![field("a", "b"); MAX_FIELDS + 1];
        let card = Card {
            fields,
            ..Card::default()
        };
        assert_eq!(clean(card).unwrap().fields.len(), MAX_FIELDS);
    }

    #[test]
    fn one_does_only_what_the_parts_offer() {
        let mut off = tell("off");
        off.off = true;
        let link = button("go", Does::Open("https://a.b".into()));
        let mut closed = menu("closed", &["x"], 1, 1);
        closed.off = true;
        let p = Parts {
            card: None,
            rows: vec![
                Row::Buttons(vec![tell("a"), off, link]),
                Row::Menu(menu("m", &["x", "y", "z"], 1, 2)),
                Row::Menu(closed),
            ],
        };
        let press = |key: &str| p.allow(&Act::Press(key.into()));
        assert!(press("a"));
        assert!(!press("off") && !press("m") && !press("https://a.b") && !press("b"));
        let choose = |key: &str, values: &[&str]| {
            p.allow(&Act::Choose {
                key: key.into(),
                values: values.iter().map(|v| v.to_string()).collect(),
            })
        };
        assert!(choose("m", &["x"]) && choose("m", &["z", "x"]));
        assert!(!choose("m", &[]) && !choose("m", &["x", "y", "z"]));
        assert!(!choose("m", &["x", "x"]) && !choose("m", &["w"]));
        assert!(!choose("closed", &["x"]) && !choose("a", &["x"]));
        let fill = Act::Fill {
            key: "a".into(),
            answers: Vec::new(),
        };
        assert!(!p.allow(&fill));
    }

    #[test]
    fn a_form_is_given_back_whole_once_it_has_what_it_needs() {
        let question = |key: &str, required, long| Question {
            key: key.into(),
            label: key.into(),
            hint: String::new(),
            value: String::new(),
            required,
            long,
        };
        let form = |key: &str, questions| Form {
            key: key.into(),
            title: "T".into(),
            questions,
        };
        assert_eq!(form("f", Vec::new()).clean(), None);
        assert_eq!(form("", vec![question("a", true, false)]).clean(), None);
        let all = ["a", "a", "", "b", "c", "d", "e", "f"];
        let all = all.map(|k| question(k, k == "a", k == "b"));
        let f = form("f", all.to_vec()).clean().unwrap();
        let keys: Vec<_> = f.questions.iter().map(|q| &q.key[..]).collect();
        assert_eq!(keys, ["a", "b", "c", "d", "e"]);
        let dirty = || " x\n".to_string();
        let q = Question {
            label: dirty(),
            hint: dirty(),
            value: dirty(),
            ..question("a", true, false)
        };
        let q = form("f", vec![q]).clean().unwrap().questions.remove(0);
        assert_eq!([q.label, q.hint, q.value], ["x"; 3]);
        let given = |all: &[(&str, &str)]| {
            let all = all.iter().map(|(k, a)| (k.to_string(), a.to_string()));
            f.fill(&all.collect::<Vec<_>>())
        };
        assert_eq!(given(&[("b", "x")]), None);
        assert_eq!(given(&[("a", " ")]), None);
        let Some(Act::Fill { key, answers }) = given(&[("b", "1\n2"), ("a", "1\n2"), ("z", "?")])
        else {
            panic!()
        };
        assert_eq!((&key[..], answers.len()), ("f", 5));
        assert_eq!((&answers[0].1[..], &answers[1].1[..]), ("12", "1\n2"));
    }
}
