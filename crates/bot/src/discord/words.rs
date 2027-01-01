//! What a message of Discord says, as Hearth shows it: its embeds make a card,
//! its components rows, and its text loses the signs that only Discord has.

use serde_json::{Value, json};
use std::fmt::Write;

/// The names behind the numbers.
pub trait Names {
    /// `<@1>`, `<@&1>`, `<#1>`: what Hearth writes for it.
    fn named(&self, sign: &str, n: u64) -> Option<String>;
    /// What a menu of people, roles or channels has to choose from.
    fn choices(&self, kind: u64) -> Vec<Value>;
}

/// The `text`, `card` and `rows` of a message.
pub fn written(names: &dyn Names, body: &Value) -> Value {
    let mut text = vec![str_of(&body["content"]).to_string()];
    let mut card = Value::Null;
    for (i, e) in items(&body["embeds"]).enumerate() {
        let (title, about) = (str_of(&e["title"]), str_of(&e["description"]));
        text.push(str_of(&e["author"]["name"]).into());
        let fields = items(&e["fields"]);
        if i == 0 {
            let fields = fields.map(|f| {
                json!({
                    "name": bare(names, str_of(&f["name"])),
                    "value": plain(names, str_of(&f["value"])),
                    "short": f["inline"] == true,
                })
            });
            card = json!({
                "title": bare(names, title),
                "fields": fields.collect::<Vec<_>>(),
            });
            if let Some(c) = e["color"].as_u64().filter(|c| *c != 0) {
                card["color"] = color(c).into();
            }
            text.push(about.into());
        } else {
            text.extend((!title.is_empty()).then(|| format!("**{title}**")));
            text.push(about.into());
            text.extend(
                fields.map(|f| format!("**{}** {}", str_of(&f["name"]), str_of(&f["value"]))),
            );
        }
        text.extend(
            [&e["url"], &e["image"]["url"], &e["thumbnail"]["url"]]
                .map(str_of)
                .into_iter()
                .filter(|u| u.starts_with("https://"))
                .map(Into::into),
        );
        text.push(str_of(&e["footer"]["text"]).into());
    }
    let mut rows = Vec::new();
    for c in items(&body["components"]) {
        component(names, c, &mut text, &mut rows);
    }
    text.retain(|t| !t.trim().is_empty());
    let mut made = json!({ "text": plain(names, &text.join("\n")) });
    if card != json!({ "title": "", "fields": [] }) && !card.is_null() {
        made["card"] = card;
    }
    if !rows.is_empty() {
        made["rows"] = rows.into();
    }
    made
}

/// A row of buttons or a menu, or the texts of a "version 2" layout.
fn component(names: &dyn Names, c: &Value, text: &mut Vec<String>, rows: &mut Vec<Value>) {
    match c["type"].as_u64().unwrap_or(0) {
        1 => {
            let all: Vec<_> = items(&c["components"]).collect();
            let buttons: Vec<_> = all.iter().filter(|b| b["type"] == 2).collect();
            if !buttons.is_empty() {
                rows.push(buttons.into_iter().map(|b| button(b)).collect());
            }
            rows.extend(all.iter().filter_map(|m| menu(names, m)));
        }
        9 => {
            for c in items(&c["components"]) {
                component(names, c, text, rows);
            }
            if c["accessory"]["type"] == 2 {
                rows.push(json!([button(&c["accessory"])]));
            }
        }
        10 => text.push(str_of(&c["content"]).into()),
        12 => text.extend(
            items(&c["items"])
                .map(|i| str_of(&i["media"]["url"]))
                .filter(|u| u.starts_with("https://"))
                .map(Into::into),
        ),
        17 => {
            for c in items(&c["components"]) {
                component(names, c, text, rows);
            }
        }
        _ => {}
    }
}

fn button(b: &Value) -> Value {
    let emoji = str_of(&b["emoji"]["name"]);
    let label = format!("{emoji} {}", str_of(&b["label"]));
    let mut made = json!({ "label": label.trim(), "off": b["disabled"] == true });
    match b["style"].as_u64() {
        Some(5) => made["link"] = b["url"].clone(),
        style => {
            made["name"] = b["custom_id"].clone();
            made["look"] = match style {
                Some(1 | 3) => "primary",
                Some(4) => "danger",
                _ => "plain",
            }
            .into();
        }
    }
    made
}

fn menu(names: &dyn Names, m: &Value) -> Option<Value> {
    let options: Vec<Value> = match m["type"].as_u64()? {
        3 => (items(&m["options"]))
            .map(|o| {
                json!({
                    "value": o["value"],
                    "label": o["label"],
                    "about": str_of(&o["description"]),
                })
            })
            .collect(),
        kind @ 5..=8 => names.choices(kind),
        _ => return None,
    };
    if options.is_empty() {
        return None;
    }
    Some(json!({
        "name": m["custom_id"],
        "hint": str_of(&m["placeholder"]),
        "options": options,
        "least": m["min_values"].as_u64().unwrap_or(1),
        "most": m["max_values"].as_u64().unwrap_or(1),
        "off": m["disabled"] == true,
    }))
}

/// The closest of the colors of cards.
fn color(rgb: u64) -> &'static str {
    const ALL: [(&str, [i64; 3]); 8] = [
        ("red", [0xe7, 0x4c, 0x3c]),
        ("orange", [0xe6, 0x7e, 0x22]),
        ("yellow", [0xf1, 0xc4, 0x0f]),
        ("green", [0x2e, 0xcc, 0x71]),
        ("teal", [0x1a, 0xbc, 0x9c]),
        ("blue", [0x34, 0x98, 0xdb]),
        ("purple", [0x9b, 0x59, 0xb6]),
        ("pink", [0xe9, 0x1e, 0x63]),
    ];
    let of = [rgb >> 16, rgb >> 8, rgb].map(|c| (c & 0xff) as i64);
    let far = |c: &[i64; 3]| (0..3).map(|i| (c[i] - of[i]).pow(2)).sum::<i64>();
    let closest = ALL.iter().min_by_key(|(_, c)| far(c));
    closest.expect("there are 8").0
}

/// A text on one line, where no sign gives a form.
fn bare(names: &dyn Names, s: &str) -> String {
    plain(names, s).replace("**", "").replace('\n', " ")
}

/// Text with the signs of Hearth.
pub fn plain(names: &dyn Names, s: &str) -> String {
    let mut out = String::new();
    let mut code = false;
    for (i, line) in s.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.trim_start().starts_with("```") {
            // one that ends on its own line changes nothing
            code ^= line.matches("```").count() % 2 == 1;
            out.push_str(line);
        } else if code {
            out.push_str(line);
        } else {
            let title = ["# ", "## ", "### "]
                .iter()
                .find_map(|t| line.strip_prefix(t));
            match title {
                Some(t) => {
                    let _ = write!(out, "**{}**", inline(names, t).replace("**", ""));
                }
                None => out.push_str(&inline(names, line.strip_prefix("-# ").unwrap_or(line))),
            }
        }
    }
    out
}

/// `<@1>`, `<t:1>`, `<:emoji:1>`, `[text](link)`.
fn inline(names: &dyn Names, line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find(['<', '[']) {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let read = match from.starts_with('<') {
            true => from
                .split_once('>')
                .and_then(|(inside, after)| Some((marked(names, &inside[1..])?, after))),
            false => from.split_once("](").and_then(|(label, after)| {
                let (link, after) = after.split_once(')')?;
                let link = link.split(' ').next()?.trim_matches(['<', '>']);
                let web = link.starts_with("https://") || link.starts_with("http://");
                web.then(|| (format!("{} ({link})", &label[1..]), after))
            }),
        };
        match read {
            Some((said, after)) => {
                out.push_str(&said);
                rest = after;
            }
            None => {
                out.push_str(&from[..1]);
                rest = &from[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn marked(names: &dyn Names, inside: &str) -> Option<String> {
    let digits = inside.trim_start_matches(['@', '!', '&', '#']);
    let sign = &inside[..inside.len() - digits.len()];
    if let Ok(n) = digits.parse()
        && !sign.is_empty()
    {
        return names.named(sign.trim_end_matches('!'), n);
    }
    if let Some(time) = inside.strip_prefix("t:") {
        return date(time.split(':').next()?.parse().ok()?);
    }
    let emoji = inside.strip_prefix("a:").or(inside.strip_prefix(':'));
    if let Some((name, _)) = emoji.and_then(|e| e.split_once(':')) {
        return Some(format!(":{name}:"));
    }
    // a link that shows no preview
    inside.starts_with("https://").then(|| inside.into())
}

/// As `2027-01-31 18:00 UTC`: who reads it may be anywhere.
fn date(seconds: i64) -> Option<String> {
    let t = time::OffsetDateTime::from_unix_timestamp(seconds).ok()?;
    let (day, month) = (t.date(), u8::from(t.month()));
    Some(format!(
        "{}-{month:02}-{:02} {:02}:{:02} UTC",
        day.year(),
        day.day(),
        t.hour(),
        t.minute()
    ))
}

pub fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

pub fn items(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

/// A number of Discord, which writes them as text.
pub fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Here;

    impl Names for Here {
        fn named(&self, sign: &str, n: u64) -> Option<String> {
            (n == 7).then(|| format!("{}seven", sign.trim_end_matches('&')))
        }
        fn choices(&self, kind: u64) -> Vec<Value> {
            vec![json!({ "value": kind.to_string(), "label": "one" })]
        }
    }

    #[test]
    fn signs_of_discord_become_those_of_hearth() {
        for (from, to) in [
            (
                "hi <@7> and <@!7>, <#7>, <@&7>",
                "hi @seven and @seven, #seven, @seven",
            ),
            ("<@8> <x> < [a] [b](c)", "<@8> <x> < [a] [b](c)"),
            ("<:ok:12> <a:go:3>", ":ok: :go:"),
            ("at <t:1800000000:R>", "at 2027-01-15 08:00 UTC"),
            (
                "[docs](https://a.b/c) <https://d.e>",
                "docs (https://a.b/c) https://d.e",
            ),
            ("# Big **one**\n-# small\n#no", "**Big one**\nsmall\n#no"),
            ("```py\n# <@7>\n```\n# x", "```py\n# <@7>\n```\n**x**"),
            ("```a```\n# x", "```a```\n**x**"),
        ] {
            assert_eq!(plain(&Here, from), to);
        }
    }

    #[test]
    fn embeds_make_a_card() {
        let body = json!({
            "content": "Look",
            "embeds": [
                {
                    "title": "Poll for <@7>", "description": "Pizza?", "color": 0x5865f2,
                    "author": {"name": "Ann"}, "footer": {"text": "end"},
                    "url": "https://a.b", "image": {"url": "attachment://x.png"},
                    "fields": [{"name": "**Yes**", "value": "**2**", "inline": true}]
                },
                {"title": "More", "fields": [{"name": "No", "value": "1"}]}
            ]
        });
        assert_eq!(
            written(&Here, &body),
            json!({
                "text": "Look\nAnn\nPizza?\nhttps://a.b\nend\n**More**\n**No** 1",
                "card": {
                    "title": "Poll for @seven", "color": "blue",
                    "fields": [{"name": "Yes", "value": "**2**", "short": true}]
                }
            })
        );
        let only = json!({ "embeds": [{ "description": "x", "color": 0 }] });
        assert_eq!(written(&Here, &only), json!({ "text": "x" }));
    }

    #[test]
    fn components_make_rows() {
        let button = |style: u64, more: Value| {
            let mut b = json!({ "type": 2, "style": style, "label": "L", "custom_id": "c" });
            b.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            b
        };
        let body = json!({ "components": [
            {"type": 1, "components": [
                button(1, json!({})), button(2, json!({"emoji": {"name": "🍕"}, "disabled": true})),
                button(3, json!({"label": null, "emoji": {"name": "👍"}})), button(4, json!({})),
                {"type": 2, "style": 5, "label": "Site", "url": "https://a.b"}
            ]},
            {"type": 1, "components": [{
                "type": 3, "custom_id": "m", "placeholder": "Which?", "max_values": 2,
                "options": [{"value": "v", "label": "V", "description": "d"}]
            }]},
            {"type": 1, "components": [{"type": 5, "custom_id": "u", "min_values": 0}]},
            {"type": 17, "components": [
                {"type": 10, "content": "# Title"},
                {"type": 9, "components": [{"type": 10, "content": "line"}],
                 "accessory": button(2, json!({}))},
                {"type": 12, "items": [{"media": {"url": "https://a.b/c.png"}}]},
                {"type": 14}
            ]}
        ]});
        let b = |label: &str, look: &str, off: bool| json!({"label": label, "look": look, "off": off, "name": "c"});
        assert_eq!(
            written(&Here, &body),
            json!({
                "text": "**Title**\nline\nhttps://a.b/c.png",
                "rows": [
                    [b("L", "primary", false), b("🍕 L", "plain", true), b("👍", "primary", false),
                     b("L", "danger", false), {"label": "Site", "link": "https://a.b", "off": false}],
                    {"name": "m", "hint": "Which?", "least": 1, "most": 2, "off": false,
                     "options": [{"value": "v", "label": "V", "about": "d"}]},
                    {"name": "u", "hint": "", "least": 0, "most": 1, "off": false,
                     "options": [{"value": "5", "label": "one"}]},
                    [b("L", "plain", false)]
                ]
            })
        );
    }

    #[test]
    fn colors_go_to_the_closest() {
        for (rgb, name) in [
            (0xff0000, "red"),
            (0xffff00, "yellow"),
            (0x57f287, "green"),
            (0x5865f2, "blue"),
            (0xeb459e, "pink"),
            (0x8000ff, "purple"),
        ] {
            assert_eq!(color(rgb), name, "{rgb:x}");
        }
    }
}
