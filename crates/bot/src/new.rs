//! `hearth-bot new`: the folder of a bot that works, in one of several
//! languages. The kit it is written with goes in the folder: there is nothing
//! to install, and it is the one that this `hearth-bot` understands.

use crate::config::SAMPLE;
use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use hearth_client::Invite;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Lang {
    Python,
    Typescript,
    Go,
    Rust,
}

type Files = &'static [(&'static str, &'static str)];

macro_rules! files {
    ($from:literal, $($to:literal <- $file:literal),* $(,)?) => {
        &[$(($to, include_str!(concat!("../../../sdk/", $from, "/", $file)))),*]
    };
}

const PYTHON: Files = files!("python",
    "bot.py" <- "template/bot.py",
    "test_bot.py" <- "template/test_bot.py",
    "hearth_bot/__init__.py" <- "hearth_bot/__init__.py",
    "hearth_bot/_bot.py" <- "hearth_bot/_bot.py",
    "hearth_bot/_model.py" <- "hearth_bot/_model.py",
    "hearth_bot/testing.py" <- "hearth_bot/testing.py",
    "hearth_bot/py.typed" <- "hearth_bot/py.typed",
);
const TYPESCRIPT: Files = files!("typescript",
    "bot.ts" <- "template/bot.ts",
    "bot.test.ts" <- "template/bot.test.ts",
    "package.json" <- "template/package.json",
    "kit/index.ts" <- "src/index.ts",
    "kit/bot.ts" <- "src/bot.ts",
    "kit/model.ts" <- "src/model.ts",
    "kit/options.ts" <- "src/options.ts",
    "kit/testing.ts" <- "src/testing.ts",
);
const GO: Files = files!("go",
    "main.go" <- "template/main.go",
    "main_test.go" <- "template/main_test.go",
    "go.mod" <- "template/go.mod",
    "kit/go.mod" <- "go.mod",
    "kit/bot.go" <- "bot.go",
    "kit/model.go" <- "model.go",
    "kit/trial.go" <- "trial.go",
);
const RUST: Files = files!("rust",
    "src/main.rs" <- "template/src/main.rs",
    "Cargo.toml" <- "template/Cargo.toml.in",
    "kit/Cargo.toml" <- "Cargo.toml",
    "kit/src/lib.rs" <- "src/lib.rs",
    "kit/src/bot.rs" <- "src/bot.rs",
    "kit/src/link.rs" <- "src/link.rs",
    "kit/src/model.rs" <- "src/model.rs",
    "kit/src/trial.rs" <- "src/trial.rs",
);

/// What Python is called there.
const PYTHON_RUNS: &str = if cfg!(windows) { "python" } else { "python3" };

/// What an AI that writes the bot has to know: the same for all languages, then
/// what is different in this one, and the tour that its tests check.
const ASSISTANT: &str = include_str!("../../../sdk/assistant.md");

macro_rules! guide {
    ($from:literal, $tour:literal) => {
        (
            include_str!(concat!("../../../sdk/", $from, "/assistant.md")),
            include_str!(concat!("../../../sdk/", $from, "/", $tour)),
        )
    };
}

impl Lang {
    fn files(self) -> Files {
        match self {
            Self::Python => PYTHON,
            Self::Typescript => TYPESCRIPT,
            Self::Go => GO,
            Self::Rust => RUST,
        }
    }

    /// `AGENTS.md`, which the assistants that write code read by themselves.
    fn guide(self) -> String {
        let (language, program, tests, kit, fence, (notes, tour)) = match self {
            Self::Python => (
                "Python",
                "bot.py",
                "test_bot.py",
                "hearth_bot/",
                "python",
                guide!("python", "tests/tour.py"),
            ),
            Self::Typescript => (
                "TypeScript",
                "bot.ts",
                "bot.test.ts",
                "kit/",
                "ts",
                guide!("typescript", "test/tour.ts"),
            ),
            Self::Go => (
                "Go",
                "main.go",
                "main_test.go",
                "kit/",
                "go",
                guide!("go", "internal/tour/tour.go"),
            ),
            Self::Rust => (
                "Rust",
                "src/main.rs",
                "src/main.rs",
                "kit/",
                "rust",
                guide!("rust", "examples/tour.rs"),
            ),
        };
        // without what it says of itself to those who write the kits
        let (_, tour) = tour.split_once("\n\n").expect("its first lines");
        let tour = tour.replace("../src/index.ts", "#hearth-bot");
        let parts = [
            ("{language}", language),
            ("{program}", program),
            ("{tests}", tests),
            ("{kit}", kit),
            ("{test}", &self.test()),
            ("{notes}", notes),
            ("{fence}", fence),
            // last: it has braces of its own
            ("{tour}", &tour),
        ];
        let fill = |text: String, (name, with): (&str, &str)| text.replace(name, with);
        parts.into_iter().fold(ASSISTANT.into(), fill)
    }

    /// What `hearth-bot` starts.
    fn run(self) -> &'static [&'static str] {
        match self {
            Self::Python => &[PYTHON_RUNS, "bot.py"],
            Self::Typescript => &["node", "bot.ts"],
            Self::Go => &["go", "run", "."],
            Self::Rust => &["cargo", "run", "--quiet", "--release"],
        }
    }

    /// How to run the tests of the bot.
    pub fn test(self) -> String {
        match self {
            Self::Python => format!("{PYTHON_RUNS} -m unittest"),
            Self::Typescript => "node --test".into(),
            Self::Go => "go test".into(),
            Self::Rust => "cargo test".into(),
        }
    }
}

/// Write the folder of a new bot. What to do next.
pub fn new(folder: &Path, lang: Lang, owner: Option<&str>) -> Result<String> {
    if let Some(link) = owner {
        let owner = Invite::parse(link).with_context(|| format!("{link:?} is no link nor ID"))?;
        ensure!(
            owner.relay.is_some(),
            "this names no relay: give the link that the app copies (Copy my link)"
        );
    }
    let name = folder.file_name().and_then(|n| n.to_str());
    let name = name.context("the folder needs a name, which is that of the bot")?;
    if folder.exists() {
        bail!("{} is there already", folder.display());
    }
    let mut all = vec![("bot.toml", settings(name, lang, owner))];
    // the identity of the bot stays out of what is shared
    all.push((
        ".gitignore",
        "/bot-data/\n/state/\n/target/\n__pycache__/\n".into(),
    ));
    all.push(("AGENTS.md", lang.guide()));
    let kit = lang.files().iter();
    all.extend(kit.map(|(to, text)| (*to, alone(to, text))));
    for (to, text) in all {
        let to: PathBuf = folder.join(to);
        let parent = to.parent().unwrap_or(folder);
        std::fs::create_dir_all(parent)
            .and_then(|()| std::fs::write(&to, text))
            .with_context(|| format!("cannot write {}", to.display()))?;
    }
    let shown = folder.display();
    let owner = match owner {
        Some(_) => String::new(),
        None => "\nFirst, put your own link in bot.toml: Copy my link, in the app.".into(),
    };
    let test = lang.test();
    Ok(format!(
        "{name} is in {shown}.{owner}\n\n  cd {shown}\n  {test}\n  hearth-bot\n\n\
         To have an AI write it, open the folder in your assistant, and ask:\n\n  \
         Read AGENTS.md, then make this bot: <what it does>\n"
    ))
}

/// The example, for this bot.
fn settings(name: &str, lang: Lang, owner: Option<&str>) -> String {
    let quoted = |s: &str| toml::Value::from(s).to_string();
    let run: Vec<_> = lang.run().iter().map(|s| quoted(s)).collect();
    let run = run.join(", ");
    // the program says what its commands are
    let (start, rest) = SAMPLE
        .split_once("# What the bot answers to")
        .expect("the example has its commands");
    let (_, rest) = rest.split_once("# What other").expect("and webhooks");
    let text = format!("{start}# What other{rest}");
    text.replace("name = \"Dice\"", &format!("name = {}", quoted(name)))
        .replace(
            "run = [\"python3\", \"dice.py\"]",
            &format!("run = [{run}]"),
        )
        .replace("hearth://add/...", owner.unwrap_or("hearth://add/..."))
}

/// A manifest out of the workspace of Hearth.
fn alone(to: &str, text: &str) -> String {
    if to != "kit/Cargo.toml" {
        return text.into();
    }
    text.replace("version.workspace = true", "version = \"0.1.0\"")
        .replace("edition.workspace = true", "edition = \"2024\"")
        .replace("license.workspace = true", "license = \"Apache-2.0\"")
        .replace("readme = \"README.md\"\n", "")
        .replace(
            "serde.workspace = true",
            "serde = { version = \"1\", features = [\"derive\"] }",
        )
        .replace("\n[lints]\nworkspace = true\n", "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    #[test]
    fn a_new_bot_has_its_settings_and_its_kit() {
        let dir = std::env::temp_dir().join(format!("hearth-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = hearth_client::identity_to_string(&[7; 32]);
        let link = format!("hearth://add/{id}?relay=relay.example.org:7443");
        let own = ["bot.py", "bot.ts", "main.go", "src/main.rs"];
        let starts = [PYTHON_RUNS, "node", "go", "cargo"];
        let langs = Lang::value_variants().iter();
        // Windows allows no such quotes in the name of a folder
        let quoted = if cfg!(windows) { "'bot'" } else { "\"bot\"" };
        for ((lang, own), start) in langs.zip(own).zip(starts) {
            let folder = dir.join(format!("{lang:?} {quoted}"));
            let next = new(&folder, *lang, Some(&link)).unwrap();
            assert!(
                next.contains(&format!("\n  {start} "))
                    && next.contains("test")
                    && !next.contains("First")
            );
            let config = Config::load(&folder.join("bot.toml")).unwrap();
            assert_eq!(config.name, format!("{lang:?} {quoted}"));
            assert_eq!(config.owners, [[7; 32]]);
            assert_eq!(config.run, lang.run());
            assert_eq!(config.run[0], start);
            assert!(folder.join(own).is_file(), "{own}");
            assert!(config.commands.is_empty());
            // all that it names is there, and nothing is left to fill
            let guide = std::fs::read_to_string(folder.join("AGENTS.md")).unwrap();
            let (rules, tour) = guide.split_once("\n## Every feature").unwrap();
            assert!(rules.contains(own) && rules.contains(&lang.test()));
            assert!(rules.contains("Trial") && !rules.contains("{t") && !rules.contains("{n"));
            assert!(tour.contains("because") && !tour.contains("../src"));
            assert!(!tour.contains("sdk/protocol"));
            for (to, given) in lang.files() {
                let text = std::fs::read_to_string(folder.join(to)).unwrap();
                assert!(!text.contains("workspace = true"), "{to}");
                assert!(text == *given || *to == "kit/Cargo.toml", "{to}");
            }
            assert!(new(&folder, *lang, None).is_err(), "it is there");
        }
        let kit =
            std::fs::read_to_string(dir.join(format!("Rust {quoted}/kit/Cargo.toml"))).unwrap();
        assert!(kit.contains("edition = \"2024\""));
        let next = new(&dir.join("later"), Lang::Python, None).unwrap();
        assert!(next.contains("First"));
        assert!(new(&dir.join("bad"), Lang::Python, Some(&id)).is_err());
        assert!(new(&dir.join("bad"), Lang::Python, Some("x")).is_err());
        assert!(!dir.join("bad").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
