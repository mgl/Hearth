//! A bot on a real relay, between two people, with a program and webhooks.

use hearth_bot::{Bot, Config, Lang, new};
use hearth_client::parts::{Act, ActOn, Answer};
use hearth_client::*;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

/// The program of the bot under test: this very file, run by the bot.
#[test]
#[ignore = "run by the bot of the other tests"]
fn program() {
    let ask = |v: Value| {
        // on a line of its own: the test harness writes too
        let mut out = std::io::stdout().lock();
        writeln!(out, "\n{v}").unwrap();
        out.flush().unwrap();
    };
    for line in std::io::stdin().lock().lines() {
        let e: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let reply = |text: String| ask(json!({"do": "reply", "to": e["message"], "text": text}));
        match e["event"].as_str().unwrap() {
            "message" => match e["command"]["name"].as_str() {
                Some("echo") => reply(format!(
                    "{} in {}/{}: {}",
                    e["from"]["name"].as_str().unwrap(),
                    e["group"].as_str().unwrap_or("private"),
                    e["channel"].as_str().unwrap_or("-"),
                    e["command"]["args"].as_str().unwrap()
                )),
                Some("poll") => ask(json!({
                    "do": "send", "in": e["in"], "text": "votes: 0", "tag": "poll"
                })),
                Some("bad") => {
                    ask(json!({"do": "send", "in": "nowhere", "text": "x"}));
                    ask(json!({
                        "do": "send", "in": e["in"], "text": "x".repeat(9000), "tag": e["in"]
                    }));
                }
                Some("vote") => ask(json!({
                    "do": "send", "in": e["in"], "text": "Pizza?",
                    "card": {"title": "Vote"},
                    "rows": [[{"label": "Yes", "name": "yes"}, {"label": "Why", "name": "why"}]]
                })),
                Some("die") => std::process::exit(1),
                Some("file") => {
                    std::fs::write("given.txt", "from the bot").unwrap();
                    ask(json!({
                        "do": "send_file", "in": e["in"], "path": "given.txt", "text": "here"
                    }));
                }
                Some(other) => panic!("not a command of ours: {other}"),
                None if e["file"].is_object() => ask(json!({
                    "do": "save_file", "message": e["message"], "path": "taken.txt"
                })),
                None if e["mentioned"] == true => {
                    ask(json!({"do": "react", "message": e["message"], "emoji": "👋"}));
                }
                None if e["text"] == "psst" => reply("I read that".into()),
                None => {}
            },
            "act" if e["name"] == "yes" => {
                ask(json!({"do": "aside", "to": e["act"], "text": "you said yes"}));
                ask(json!({"do": "edit", "message": e["message"], "text": "Pizza!"}));
            }
            "act" if e["name"] == "why" => ask(json!({
                "do": "form", "to": e["act"], "name": "because", "title": "Why?",
                "questions": [{"name": "why", "label": "Why?"}]
            })),
            "act" => ask(json!({
                "do": "aside", "to": e["act"],
                "text": format!("because {}", e["answers"]["why"].as_str().unwrap())
            })),
            "done" if e["tag"] == "poll" => {
                ask(json!({"do": "react", "message": e["message"], "emoji": "👍"}));
            }
            "changed" if e["mine"] == true => {
                let votes = e["reactions"][0]["by"].as_array().map_or(0, Vec::len);
                if votes == 2 {
                    ask(json!({
                        "do": "edit", "message": e["message"], "text": "votes: 1"
                    }));
                }
            }
            "failed" if e["tag"].is_string() => ask(json!({
                "do": "send", "in": e["tag"], "text": format!("failed: {}", e["why"])
            })),
            _ => {}
        }
    }
}

struct Peer(ClientHandle);

impl Peer {
    fn start(relay: &str, dir: &Path, name: &str) -> Self {
        let c = start_in_runtime(ClientConfig {
            server: Some(relay.into()),
            data_dir: dir.join(name),
            passphrase: None,
            audio: false,
        })
        .unwrap();
        c.send(Command::SetDisplayName(name.into()));
        Self(c)
    }

    fn knows(&self, id: IdentityKey) {
        let name = String::new();
        self.0.send(Command::AddContact { id, name });
    }

    fn says(&self, conv: ConvId, channel: Option<&str>, body: &str) {
        self.0.send(Command::SendText {
            conv,
            channel: channel.map(Into::into),
            body: body.into(),
            reply: None,
        });
    }

    async fn wait<T>(&self, what: &str, f: impl FnMut(Event) -> Option<T>) -> T {
        self.wait_for(Duration::from_secs(30), what, f).await
    }

    async fn wait_for<T>(
        &self,
        limit: Duration,
        what: &str,
        mut f: impl FnMut(Event) -> Option<T>,
    ) -> T {
        let found = async {
            loop {
                if let Some(t) = f(self.0.events.recv().await.unwrap()) {
                    return t;
                }
            }
        };
        let found = tokio::time::timeout(limit, found).await;
        found.unwrap_or_else(|_| panic!("timeout waiting for {what}"))
    }

    async fn reads(&self, body: &str) -> MessageView {
        self.wait(body, |e| match e {
            Event::Message(m) if !m.outgoing && m.body == body => Some(m),
            _ => None,
        })
        .await
    }

    async fn told(&self, text: &str) {
        self.wait(text, |e| match e {
            Event::Answered {
                answer: Some(Answer::Aside(t)),
                ..
            } if t == text => Some(()),
            _ => None,
        })
        .await;
    }

    async fn group(&self, members: usize) -> GroupView {
        self.wait("the group", |e| match e {
            Event::Group(g) if g.members.len() == members => Some(g),
            _ => None,
        })
        .await
    }
}

struct Running {
    link: Invite,
    hooks: Option<std::net::SocketAddr>,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Running {
    async fn start(dir: &Path, text: &str) -> Self {
        let config = Config::parse(text, dir).unwrap();
        let bot = Bot::start(config, None).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        Self {
            link: Invite::parse(&bot.link).unwrap(),
            hooks: bot.webhooks,
            stop,
            task: tokio::spawn(bot.run(async {
                let _ = stopped.await;
            })),
        }
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        self.task.await.unwrap().unwrap();
    }
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hearth-bot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn relay() -> (hearth_server::ServerHandle, String) {
    let config = hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    let relay = hearth_server::start(config).await.unwrap();
    let addr = relay.addr.to_string();
    (relay, addr)
}

fn config(relay: &str, owner: &Peer, more: &str) -> String {
    let me = std::env::current_exe().unwrap();
    format!(
        "name = 'Echo Bot'\ndata = 'bot'\nrelay = '{relay}'\nowners = ['{}']\n\
         run = ['{}', '--ignored', '--exact', 'program', '--nocapture']\n{more}\n\
         [commands]\necho = ''\npoll = ''\nbad = ''\ndie = ''\nvote = ''\nfile = ''\n",
        identity_to_string(&owner.0.me),
        me.display()
    )
}

async fn http(to: std::net::SocketAddr, path: &str, body: &str) -> String {
    let mut s = tokio::net::TcpStream::connect(to).await.unwrap();
    let n = body.len();
    let r = format!(
        "POST {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: {n}\r\n\r\n{body}"
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_asks_a_private_relay_to_join() {
    let dir = folder("door");
    let private = hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        private: true,
        ..Default::default()
    };
    let relay = hearth_server::start(private).await.unwrap();
    let at = relay.addr.to_string();
    let ann = Peer::start(&at, &dir, "Ann");
    let bot = Running::start(&dir, &config(&at, &ann, "")).await;
    let asks = async {
        loop {
            if let [one] = relay.members().as_slice() {
                break (one.name.clone(), one.note.clone());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let asks = tokio::time::timeout(Duration::from_secs(30), asks).await;
    assert_eq!(asks.unwrap(), ("Echo Bot".into(), "bot".into()));
    bot.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_among_people() {
    let dir = folder("people");
    let (_relay, at) = relay().await;
    let (ann, bob) = (Peer::start(&at, &dir, "Ann"), Peer::start(&at, &dir, "Bob"));
    let bot = Running::start(&dir, &config(&at, &ann, "")).await;
    let id = bot.link.id;
    assert_eq!(bot.link.name, "Echo Bot");
    ann.knows(id);
    ann.knows(bob.0.me);
    bob.knows(ann.0.me);

    // its owner writes to it, and to nobody else's surprise it answers
    let alone = ConvId::Direct(id);
    ann.says(alone, None, "/echo hi");
    ann.reads("Ann in private/-: hi").await;

    // it takes no call
    ann.0.send(Command::StartCall(id));
    ann.wait("a refusal", |e| match e {
        Event::Message(m) if m.call == Some(CallEnd::Declined) => Some(()),
        _ => None,
    })
    .await;

    let members = vec![id, bob.0.me];
    let name = "Games".to_string();
    ann.0.send(Command::CreateGroup { name, members });
    let g = bob.group(3).await.id;
    let games = ConvId::Group(g);
    let name = "dice".to_string();
    ann.0.send(Command::AddChannel { group: g, name });
    bob.wait("the channel", |e| match e {
        Event::Group(g) if g.channels.len() == 2 => Some(()),
        _ => None,
    })
    .await;

    // in the channel where it was asked, as an answer
    bob.says(games, Some("dice"), "/unknown");
    bob.says(games, Some("dice"), "/echo@Somebody no");
    bob.says(games, Some("dice"), "/Echo@echo bot  a  b ");
    let answer = bob.reads("Bob in Games/dice: a  b").await;
    assert_eq!(answer.channel.as_deref(), Some("dice"));
    assert!(answer.reply.is_some());

    // named, it waves
    bob.says(games, None, "thanks @Echo Bot");
    bob.wait("a reaction", |e| match e {
        Event::MessageChanged(m) if m.outgoing && m.reactions == [("👋".into(), vec![id])] => {
            Some(())
        }
        _ => None,
    })
    .await;

    // it follows a message of its own
    bob.says(games, None, "/poll");
    let poll = bob.reads("votes: 0").await;
    bob.0.send(Command::React {
        conv: games,
        id: poll.id,
        emoji: "👍".into(),
        on: true,
    });
    bob.wait("the count", |e| match e {
        Event::MessageChanged(m) if m.id == poll.id && m.body == "votes: 1" => Some(()),
        _ => None,
    })
    .await;

    // what cannot be done is told to the program
    bob.says(games, None, "/bad");
    let failed = bob.wait("a failure", |e| match e {
        Event::Message(m) if m.body.starts_with("failed: ") => Some(m.body),
        _ => None,
    });
    assert!(failed.await.contains("8000"));

    // buttons, for the bot and who presses
    bob.says(games, None, "/vote");
    let vote = bob.reads("Pizza?").await;
    assert_eq!(vote.parts.unwrap().card.as_ref().unwrap().title, "Vote");
    let act = |act, what| Command::Act {
        conv: games,
        on: ActOn {
            message: vote.id,
            act: [act; 16],
        },
        act: what,
    };
    bob.0.send(act(1, Act::Press("why".into())));
    let form = bob.wait("a form", |e| match e {
        Event::Answered {
            answer: Some(Answer::Ask(form)),
            ..
        } => Some(form),
        _ => None,
    });
    let filled = form.await.fill(&[("why".into(), "hungry".into())]);
    bob.0.send(act(1, filled.unwrap()));
    bob.told("because hungry").await;
    bob.0.send(act(2, Act::Press("yes".into())));
    bob.told("you said yes").await;
    bob.wait("no more buttons", |e| match e {
        Event::MessageChanged(m) if m.body == "Pizza!" => {
            assert!(m.parts.is_none());
            Some(())
        }
        _ => None,
    })
    .await;

    // files, both ways
    bob.says(games, None, "/file");
    let file = bob.reads("here").await.attachment.unwrap();
    assert_eq!((file.name.as_str(), file.size), ("given.txt", 12));
    bob.0.send(Command::SendFile {
        conv: games,
        channel: None,
        name: "notes.txt".into(),
        data: b"from Bob".to_vec(),
        caption: "for @Echo Bot".into(),
        reply: None,
        original: true,
    });
    let taken = async {
        while std::fs::read(dir.join("taken.txt")).ok().as_deref() != Some(b"from Bob") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let taken = tokio::time::timeout(Duration::from_secs(30), taken).await;
    taken.expect("the file is saved");

    // what is not for it, only once an administrator lets it
    bob.says(games, None, "psst");
    bob.says(games, None, "/echo next");
    let next = |m: &MessageView| m.body.ends_with(": next") || m.body == "I read that";
    let first = bob.wait("an answer", |e| match e {
        Event::Message(m) if next(&m) => Some(m.body),
        _ => None,
    });
    assert_eq!(first.await, "Bob in Games/general: next");
    ann.0.send(Command::SetBotAccess {
        group: g,
        bot: id,
        reads_all: true,
    });
    bob.wait("its new access", |e| match e {
        Event::Group(g) if g.bot(&id).is_some_and(|b| b.reads_all) => Some(()),
        _ => None,
    })
    .await;
    bob.says(games, None, "psst");
    bob.reads("I read that").await;

    // its program starts again when it stops
    bob.says(games, None, "/die");
    tokio::time::sleep(Duration::from_millis(500)).await;
    bob.says(games, None, "/echo again");
    bob.reads("Bob in Games/general: again").await;

    // while the bot is stopped, its messages wait
    bot.stop().await;
    bob.says(games, None, "/echo later");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let bot = Running::start(&dir, &config(&at, &ann, "")).await;
    assert_eq!(bot.link.id, id, "the same bot");
    bob.reads("Bob in Games/general: later").await;
    bot.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_its_owners_use_it_unless_it_is_open() {
    let dir = folder("owners");
    let (_relay, at) = relay().await;
    let (ann, bob) = (Peer::start(&at, &dir, "Ann"), Peer::start(&at, &dir, "Bob"));
    let bot = Running::start(&dir, &config(&at, &ann, "")).await;
    let conv = ConvId::Direct(bot.link.id);
    for p in [&ann, &bob] {
        p.knows(bot.link.id);
        p.says(conv, None, "/echo one");
    }
    ann.reads("Ann in private/-: one").await;
    let nothing = tokio::time::timeout(
        Duration::from_secs(2),
        bob.wait("nothing", |e| match e {
            Event::Message(m) if !m.outgoing => Some(m.body),
            _ => None,
        }),
    );
    assert!(nothing.await.is_err());
    bot.stop().await;

    let bot = Running::start(&dir, &config(&at, &ann, "open = true")).await;
    bob.says(conv, None, "/echo two");
    // by its ID: what it said of itself was turned away with the rest
    bob.wait("an answer", |e| match e {
        Event::Message(m) if m.body.ends_with(" in private/-: two") => Some(()),
        _ => None,
    })
    .await;
    bot.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_says_what_webhooks_are_given() {
    let dir = folder("hooks");
    let (_relay, at) = relay().await;
    let ann = Peer::start(&at, &dir, "Ann");
    let text = format!(
        "name = 'CI'\ndata = 'bot'\nrelay = '{at}'\nowners = ['{}']\n\
         [webhooks]\nlisten = '127.0.0.1:0'\n\
         [[webhooks.to]]\nsecret = 'builds-0123456789'\ngroup = 'Team'\nchannel = 'builds'\n\
         [[webhooks.to]]\nsecret = 'others-0123456789'\ngroup = 'Team'\n",
        identity_to_string(&ann.0.me)
    );
    let bot = Running::start(&dir, &text).await;
    let hooks = bot.hooks.unwrap();
    let answer = http(hooks, "/builds-0123456789", "passed").await;
    assert!(
        answer.starts_with("HTTP/1.1 422") && answer.contains("no group"),
        "{answer}"
    );

    ann.knows(bot.link.id);
    let (name, members) = ("Team".to_string(), vec![bot.link.id]);
    ann.0.send(Command::CreateGroup { name, members });
    let g = ann.group(2).await.id;
    let first = async {
        while !http(hooks, "/others-0123456789", r#"{"content": "hello"}"#)
            .await
            .starts_with("HTTP/1.1 200")
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let first = tokio::time::timeout(Duration::from_secs(30), first).await;
    first.expect("the bot joins the group");
    assert_eq!(ann.reads("hello").await.channel.as_deref(), Some("general"));

    let answer = http(hooks, "/builds-0123456789", "passed").await;
    assert!(answer.contains("no such channel"), "{answer}");
    let name = "builds".to_string();
    ann.0.send(Command::AddChannel { group: g, name });
    let there = async {
        while !http(hooks, "/builds-0123456789", "passed")
            .await
            .contains("200 OK")
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let there = tokio::time::timeout(Duration::from_secs(30), there).await;
    there.expect("the bot learns of the channel");
    assert_eq!(ann.reads("passed").await.channel.as_deref(), Some("builds"));

    let long = http(hooks, "/builds-0123456789", &"x".repeat(9000)).await;
    assert!(
        long.starts_with("HTTP/1.1 422") && long.contains("8000"),
        "{long}"
    );
    bot.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Each kit, from `hearth-bot new` to a button that someone presses. Those of
/// `HEARTH_KITS`, which needs their tools: `python,typescript,go,rust`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Python, Node.js and Go: scripts/kits.sh runs it"]
async fn the_kits_make_bots_that_work() {
    let kits = std::env::var("HEARTH_KITS").unwrap();
    let dir = folder("kits");
    let (_relay, at) = relay().await;
    let ann = Peer::start(&at, &dir, "Ann");
    let link = Invite {
        id: ann.0.me,
        name: "Ann".into(),
        relay: Some(Relay::parse(&at).unwrap()),
    };
    for kit in kits.split(',') {
        let lang = <Lang as clap::ValueEnum>::from_str(kit, true).unwrap();
        let folder = dir.join(kit);
        new(&folder, lang, Some(&link.link())).unwrap();
        let test = lang.test();
        let mut words = test.split(' ');
        let test = tokio::process::Command::new(words.next().unwrap())
            .args(words)
            .current_dir(&folder)
            .output();
        let test = test.await.unwrap();
        let said = String::from_utf8_lossy(&test.stderr);
        let out = String::from_utf8_lossy(&test.stdout);
        assert!(test.status.success(), "{kit}: {out}{said}");

        let text = std::fs::read_to_string(folder.join("bot.toml")).unwrap();
        let bot = Running::start(&folder, &text).await;
        let conv = ConvId::Direct(bot.link.id);
        ann.knows(bot.link.id);
        // what the / menu shows, once the program is built and says it
        let id = bot.link.id;
        let known = |c: &ContactView| c.bot.as_ref().is_some_and(|all| !all.is_empty());
        ann.wait_for(Duration::from_secs(180), "its commands", |e| match e {
            Event::Contact(c) if c.id == id && known(&c) => Some(()),
            _ => None,
        })
        .await;
        // an edit that changes nothing is told to nobody: not twice the same
        ann.says(conv, None, "/roll 99d9999");
        let rolled = |m: &MessageView| m.body.starts_with("🎲 99d9999: ");
        let answer = ann.wait(kit, |e| match e {
            Event::Message(m) if m.conv == conv && rolled(&m) => Some(m),
            _ => None,
        });
        let answer = answer.await;
        let on = ActOn {
            message: answer.id,
            act: [1; 16],
        };
        let act = Act::Press("again:99d9999".into());
        ann.0.send(Command::Act { conv, on, act });
        ann.wait("the edit", |e| match e {
            Event::MessageChanged(m) if m.id == answer.id && m.edited && rolled(&m) => Some(()),
            _ => None,
        })
        .await;
        ann.told("Rolled again").await;
        bot.stop().await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Needs Python with discord.py, and Node.js with discord.js (`sdk/discord`).
#[tokio::test]
#[ignore = "run by scripts/kits.sh"]
async fn bots_for_discord_run_as_they_are() {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/discord");
    let sdk = sdk.canonicalize().unwrap();
    let trial = |program, bot| {
        let trial = tokio::process::Command::new("python3")
            .arg(sdk.join("trial.py"))
            .args([env!("CARGO_BIN_EXE_hearth-bot"), program])
            .arg(sdk.join(bot))
            .output();
        async move { (bot, trial.await.unwrap()) }
    };
    let (python, node) = tokio::join!(trial("python3", "bot.py"), trial("node", "bot.js"));
    for (bot, out) in [python, node] {
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{bot}: {said}");
    }
}

/// As above, on a real relay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "run by scripts/kits.sh"]
async fn a_bot_for_discord_works() {
    let dir = folder("discord");
    let (_relay, at) = relay().await;
    let ann = Peer::start(&at, &dir, "Ann");
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/discord/bot.py");
    let text = format!(
        "name = 'Dice'\ndata = 'bot'\nrelay = '{at}'\nowners = ['{}']\n\
         run = ['{}', 'discord', 'python3', '{}']\n",
        identity_to_string(&ann.0.me),
        env!("CARGO_BIN_EXE_hearth-bot"),
        sdk.display()
    );
    let bot = Running::start(&dir, &text).await;
    let id = bot.link.id;
    ann.knows(id);
    let known = |c: &ContactView| c.bot.as_ref().is_some_and(|all| all.len() > 1);
    ann.wait_for(Duration::from_secs(60), "its commands", |e| match e {
        Event::Contact(c) if c.id == id && known(&c) => Some(()),
        _ => None,
    })
    .await;
    let conv = ConvId::Direct(id);
    ann.says(conv, None, "/roll 2d6 3");
    let rolled = ann.reads("2d6 x3").await;
    let on = ActOn {
        message: rolled.id,
        act: [1; 16],
    };
    let act = Act::Press("again".into());
    ann.0.send(Command::Act { conv, on, act });
    ann.wait("the edit", |e| match e {
        Event::MessageChanged(m) if m.id == rolled.id && m.body.starts_with("Again, @Ann") => {
            Some(())
        }
        _ => None,
    })
    .await;
    // for one person alone: here, they are alone
    ann.says(conv, None, "/secret");
    ann.reads("psst").await;
    bot.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}
