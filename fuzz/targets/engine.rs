//! The client's engine and three peers who send it anything, once decrypted:
//! invites, group changes, calls, files. Whatever they send and we do, its
//! groups, history and voice channels stay sound (`Bench::check`).
#![no_main]

use hearth_client::commands::{BotCommand, Kind, Opt};
use hearth_client::fuzz::{
    Admin, Beat, Bench, BotAccess, Card, Change, DirectContent, FileRef, GroupContent, GroupDelta,
    GroupState, Message, Own, Part, Said, Wish,
};
use hearth_client::parts::{
    Act, ActOn, Answer, Button, Card as Around, Choice, Does, Field, Form, Look, Menu, Parts,
    Question, Row,
};
use hearth_client::{
    Access, Audience, Callers, Channel, Command, ConvAlerts, ConvId, GroupId, GroupInvite,
    IdentityKey, Inviters, Pin, Presence, Preview, Privacy, Reply, Role, Sharing, Status, Tell,
};
use hearth_crypto::media::{MediaKey, ProofKey};
use hearth_crypto::sender_key::OwnSenderKey;
use hearth_proto::encode;
use libfuzzer_sys::{Corpus, fuzz_target};
use std::cell::RefCell;
use std::collections::HashMap;
use tokio::runtime::Runtime;

const NAMES: [&str; 4] = [
    "general",
    "",
    " \u{202e}\n",
    "🔥 a much longer name than any channel may have",
];

const MAX_STEPS: usize = 48;

thread_local! {
    // one for all runs: creating a profile on disk takes far longer than a run
    static WORLD: RefCell<(Runtime, Bench)> = RefCell::new((
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap(),
        Bench::new("fuzz"),
    ));
}

/// Mostly small, sometimes the largest.
fn number(n: u8) -> u64 {
    if n >= 240 {
        u64::MAX - u64::from(255 - n)
    } else {
        n.into()
    }
}

fn file(n: u8) -> FileRef {
    FileRef {
        parts: vec![Part {
            blob: [1; 16],
            key: [1; 32],
        }],
        size: number(n),
        name: NAMES[usize::from(n % 4)].into(),
        mime: "image/png".into(),
        dims: Some((1, 1)),
        duration_ms: None,
    }
}

/// Everyone, or those with some of the first roles.
fn access(n: u8) -> Access {
    match n & 3 {
        0 | 1 => Access::Everyone,
        2 => Access::Only((0..u32::from(n >> 2 & 3)).collect()),
        _ => Access::Only([number(n) as u32].into()),
    }
}

fn change(n: u8, name: String) -> Change {
    let on = n & 1 == 0;
    match (n >> 1) % 7 {
        0 => Change::Edit(name),
        1 => Change::Delete,
        2 => Change::React {
            emoji: "👍".into(),
            on,
        },
        3 => Change::React { emoji: name, on },
        4 => Change::Pin { on, at: number(n) },
        5 => Change::Parts {
            parts: on.then(|| parts(&name, n)),
            body: name,
        },
        _ => Change::Preview(Preview {
            url: name.clone(),
            title: name.clone(),
            text: name,
            picture: None,
        }),
    }
}

/// What a bot puts under a message.
fn parts(name: &str, b: u8) -> Parts {
    let key = NAMES[usize::from(b & 3)].to_string();
    let button = |does| Button {
        label: name.into(),
        look: Look::Primary,
        does,
        off: b & 16 != 0,
    };
    let choice = |value: &str| Choice {
        value: value.into(),
        label: name.into(),
        about: name.into(),
    };
    let field = Field {
        name: name.into(),
        value: name.into(),
        short: b & 8 == 0,
    };
    let around = Around {
        title: name.into(),
        color: Some(b),
        fields: vec![field; usize::from(b >> 6)],
    };
    let menu = Menu {
        key: NAMES[usize::from(b >> 2 & 3)].into(),
        hint: name.into(),
        options: NAMES.iter().map(|n| choice(n)).collect(),
        least: b >> 6,
        most: b >> 4 & 3,
        off: false,
    };
    let buttons = vec![
        button(Does::Tell(key)),
        button(Does::Open(format!("https://{name}"))),
    ];
    Parts {
        card: (b & 32 == 0).then_some(around),
        rows: vec![Row::Buttons(buttons), Row::Menu(menu)],
    }
}

/// What someone does with it.
fn act(key: String, name: &str, b: u8) -> Act {
    match b >> 2 & 3 {
        0 | 1 => Act::Press(key),
        2 => Act::Choose {
            key,
            values: vec![NAMES[usize::from(b >> 6)].into()],
        },
        _ => Act::Fill {
            answers: vec![(key.clone(), name.into())],
            key,
        },
    }
}

/// What a bot answers to that.
fn answer(key: String, name: String, b: u8) -> Option<Answer> {
    match b >> 2 & 3 {
        0 => None,
        1 => Some(Answer::Aside(name)),
        _ => Some(Answer::Ask(Form {
            questions: vec![Question {
                key: key.clone(),
                label: name.clone(),
                hint: name.clone(),
                value: name.clone(),
                required: b < 128,
                long: b & 64 == 0,
            }],
            key,
            title: name,
        })),
    }
}

// Four bytes per step, as in `session`: what, by whom and where, and two
// details. Few peers, groups, messages and calls, so that steps meet.
fuzz_target!(|steps: &[u8]| -> Corpus {
    // what follows the last step would only take mutations
    if steps.len() > 4 * MAX_STEPS {
        return Corpus::Reject;
    }
    WORLD.with_borrow_mut(|(runtime, bench)| {
        let _in = runtime.enter();
        bench.reset();
        let me = bench.me();
        let everyone = [[1; 32], [2; 32], [3; 32], me];
        let mut keys: HashMap<(IdentityKey, GroupId), OwnSenderKey> = HashMap::new();
        for &[what, who, a, b] in steps.as_chunks().0.iter() {
            let from = everyone[usize::from(who % 3)];
            let other = everyone[usize::from(a % 4)];
            // a group we are in, or one the peers name
            let known = bench.groups();
            let n = usize::from(who >> 2 & 3);
            let group = known.get(n).copied().unwrap_or([n as u8; 16]);
            let some: Vec<_> = (0..8)
                .filter(|i| a >> i & 1 == 1)
                .map(|i| everyone[i % 4])
                .collect();
            let (id, call) = ([a % 4; 16], [a % 2; 32]);
            let (name, ts) = (NAMES[usize::from(b % 4)].to_string(), number(b));
            let mut say = |bench: &mut Bench, c| {
                let key = keys
                    .entry((from, group))
                    .or_insert_with(OwnSenderKey::generate);
                let m = bench.sealed_by(key, group, from, &encode(&c).unwrap());
                bench.group_message(m);
            };
            match what % 32 {
                0 | 1 => {
                    let message = Message {
                        reply: (b % 2 == 0).then(|| Reply {
                            to: [a >> 2 & 3; 16],
                            quote: (b % 4 == 0).then(|| name.clone()),
                        }),
                        file: (what % 32 == 1).then(|| file(b)),
                        lifetime: (b % 3 == 0).then_some(b.into()),
                        ..Message::text(id, ts, name)
                    };
                    bench.direct(from, DirectContent::Message(message))
                }
                2 if a % 2 == 0 => bench.direct(
                    from,
                    DirectContent::Profile {
                        name,
                        picture: None,
                        status: None,
                    },
                ),
                2 if b % 4 == 1 => bench.direct(
                    from,
                    DirectContent::Member {
                        group,
                        name,
                        picture: Some(vec![b; 4].into()),
                        status: None,
                        hello: a & 2 == 0,
                    },
                ),
                2 if b % 8 == 3 => bench.direct(
                    from,
                    DirectContent::Join {
                        group,
                        link: [a; 16],
                    },
                ),
                2 if b % 8 == 7 => bench.direct(from, DirectContent::JoinRefused { group }),
                2 if b % 4 == 0 => bench.direct(from, DirectContent::Restored),
                2 => bench.direct(from, DirectContent::Lifetime((b > 0).then_some(b.into()))),
                3 | 4 => {
                    let state = GroupState {
                        id: group,
                        // theirs, and anyone's
                        admins: [(from, true), (other, who & 16 == 0)]
                            .map(|(id, active)| Admin {
                                id,
                                changes: ts,
                                active,
                            })
                            .into_iter()
                            .rev()
                            .skip(usize::from(who >> 5 & 1))
                            .collect(),
                        picture: None,
                        link: (b % 5 == 0).then_some([a; 16]),
                        members: some,
                        channels: (0..=b % 2)
                            .map(|i| Channel {
                                read: access(a >> (4 * i)),
                                write: access(b >> (4 * i)),
                                name: NAMES[usize::from(b.wrapping_add(i) % 4)].into(),
                            })
                            .collect(),
                        rooms: vec![name.as_str().into(); usize::from(a % 3)],
                        roles: (0..b >> 6)
                            .map(|i| Role {
                                id: u32::from(i % 2),
                                name: name.clone(),
                                color: a,
                                moderates: i == 0,
                                by_bots: i == 1,
                            })
                            .collect(),
                        holders: [(from, [0, 1].into()), (other, [u32::from(a % 3)].into())].into(),
                        banned: vec![everyone[usize::from(b >> 4 & 3)]; usize::from(b >> 7)],
                        bots: vec![
                            BotAccess {
                                id: other,
                                reads_all: b & 8 == 0,
                            };
                            usize::from(b >> 5 & 3)
                        ],
                        name,
                        secret: [who >> 6; 32],
                        lifetime: (b % 3 == 0).then_some(b.into()),
                        past: a < 128,
                        gone: vec![[a; 4]; usize::from(a % 2)],
                        era: 0,
                    };
                    let old = bench.state_of(&group);
                    let delta = old.and_then(|old| GroupDelta::between(old, &state));
                    match (b % 8, delta) {
                        (5, _) => bench.own(Own::Group(state)),
                        (6, Some(d)) => bench.direct(from, DirectContent::GroupChanged(d)),
                        (7, Some(d)) => say(bench, GroupContent::Changed(Box::new(d))),
                        _ => bench.direct(from, DirectContent::GroupState(state)),
                    }
                }
                5 if b % 4 == 0 => {
                    let keys: Vec<_> = (0..4)
                        .filter(|i| a >> i & 1 == 1)
                        .map(|i| [from[0] | i << 4; 32])
                        .collect();
                    bench.has_devices(from, (b >> 2).into(), &keys)
                }
                5 if b % 4 == 1 => {
                    let conv = [ConvId::Group(group), ConvId::Direct(other)][usize::from(who >> 7)];
                    let at = number(b >> 2);
                    let did = |command| Own::Did {
                        command: Box::new(command),
                        at,
                    };
                    bench.own(match a >> 2 & 15 {
                        8 => Own::Expelled {
                            group,
                            member: other,
                        },
                        0 => did(Command::MarkRead(conv)),
                        1 => did(Command::Block(other)),
                        2 => did(Command::LeaveGroup(group)),
                        3 => did(Command::AddContact { id: other, name }),
                        4 => Own::Call(call),
                        5 => {
                            let room = (b & 4 == 0).then_some(name);
                            Own::Voice { group, room }
                        }
                        6 => Own::HeardGroup {
                            group,
                            from: other,
                            content: GroupContent::Message {
                                channel: name.clone(),
                                message: Message::text(id, ts, name),
                            },
                        },
                        _ => {
                            let message = Message::text(id, ts, name);
                            let content = encode(&DirectContent::Message(message)).unwrap();
                            match b & 4 == 0 {
                                true => Own::Sent {
                                    peer: other,
                                    content,
                                },
                                false => Own::Heard {
                                    from: other,
                                    content,
                                },
                            }
                        }
                    })
                }
                5 => bench.direct(from, DirectContent::GroupLeave { group }),
                6 => {
                    let key = keys
                        .entry((from, group))
                        .or_insert_with(OwnSenderKey::generate)
                        .distribution(group, &me);
                    bench.direct(from, DirectContent::SenderKey(key))
                }
                7 | 8 if b % 4 == 0 => {
                    let change = change(b >> 2, name);
                    match what % 32 {
                        7 => bench.direct(from, DirectContent::Change { id, change }),
                        _ => say(bench, GroupContent::Change { id, change }),
                    }
                }
                7 | 8 => {
                    let message = Message {
                        file: (what % 32 == 8).then(|| file(b)),
                        ..Message::text(id, ts, name.clone())
                    };
                    let channel = name;
                    say(
                        bench,
                        match b & 64 == 0 {
                            true => GroupContent::Message { channel, message },
                            false => GroupContent::Forwarded { channel, message },
                        },
                    )
                }
                9 if b % 4 == 1 => {
                    let status = Status {
                        text: name,
                        until: (a % 2 == 0).then_some(ts),
                    };
                    bench.direct(from, DirectContent::Status(Some(status)))
                }
                9 if b % 4 == 2 => {
                    // on time, whatever the rest is
                    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
                    let beat = Beat {
                        at: if a < 128 { now + ts % 8 } else { ts },
                        presence: [Presence::Offline, Presence::Busy, Presence::Online]
                            [usize::from(a % 3)],
                        ask: b >= 128,
                    };
                    bench.direct(from, DirectContent::Presence { key: [a; 32], beat })
                }
                9 if b % 4 == 3 => bench.command(Command::SetSharing(Sharing {
                    with: [Audience::Nobody, Audience::Contacts, Audience::Groups]
                        [usize::from(a % 3)],
                    invisible: a >= 128,
                })),
                9 if b % 8 == 2 => bench.command(Command::SetPrivacy(Privacy {
                    requests: a < 128,
                    groups: [Inviters::Contacts, Inviters::Ask, Inviters::Nobody]
                        [usize::from(a % 3)],
                    calls: [Callers::Contacts, Callers::Chosen][usize::from(a >> 2 & 1)],
                })),
                9 if b % 8 == 6 => {
                    let (id, on) = (other, a < 128);
                    bench.command(Command::LetCall { id, on })
                }
                9 => bench.direct(from, DirectContent::CallInvite { call }),
                10 if b % 4 == 3 => bench.direct(from, DirectContent::NotJoining { group }),
                10 => bench.direct(from, DirectContent::CallCancel { call }),
                11 => bench.direct(from, DirectContent::CallDecline { call }),
                12 => {
                    let proof = (a > 0).then_some(ProofKey {
                        key: [2; 32],
                        place: a / 8,
                        of: a,
                    });
                    let secret = [1; 32];
                    let (epoch, key) = (b.into(), MediaKey { secret, proof });
                    bench.direct(from, DirectContent::CallKey { call, epoch, key })
                }
                13 => {
                    let room = (a % 2 == 0).then_some(name);
                    bench.direct(from, DirectContent::VoicePresence { group, room })
                }
                // what we do
                14 => bench.command(Command::CreateGroup {
                    name,
                    members: some,
                }),
                15 => bench.command(Command::AddGroupMembers {
                    group,
                    members: some,
                }),
                16 => bench.command(Command::RemoveGroupMember {
                    group,
                    member: other,
                }),
                17 => bench.command(match b % 4 {
                    0 => Command::SetGroupLink { group, on: a < 128 },
                    1 => Command::JoinGroup(GroupInvite {
                        group,
                        link: [a; 16],
                        name,
                        admins: vec![from],
                        relay: None,
                    }),
                    _ => Command::SetGroupAdmin {
                        group,
                        member: other,
                        admin: b < 128,
                    },
                }),
                18 => bench.command(match b % 3 {
                    0 => Command::AddChannel { group, name },
                    1 => Command::RemoveChannel { group, name },
                    _ => Command::RenameGroup { group, name },
                }),
                19 => bench.command(Command::LeaveGroup(group)),
                20 if b % 4 == 0 => {
                    let conv = [ConvId::Group(group), ConvId::Direct(from)][usize::from(who >> 7)];
                    bench.command(match change(b >> 2, name) {
                        Change::Edit(body) => Command::EditMessage { conv, id, body },
                        Change::Delete => Command::DeleteMessage { conv, id },
                        Change::React { emoji, on } => Command::React {
                            conv,
                            id,
                            emoji,
                            on,
                        },
                        Change::Pin { on, .. } => Command::PinMessage { conv, id, on },
                        Change::Parts { body, parts } => Command::SetParts {
                            conv,
                            id,
                            body,
                            parts,
                        },
                        Change::Preview(p) => Command::Forward {
                            conv,
                            id,
                            to: ConvId::Group(group),
                            channel: Some(p.title),
                        },
                    });
                }
                24 => {
                    let group = (b % 2 == 0).then_some(group);
                    let ids = vec![id, [b >> 2 & 3; 16]];
                    bench.direct(from, DirectContent::Read { group, ids });
                }
                25 => {
                    let conv = [ConvId::Group(group), ConvId::Direct(from)][usize::from(a % 2)];
                    let channel = (b & 8 == 0).then_some(name.clone());
                    let from = (b & 16 == 0).then_some(id);
                    bench.command(match b % 4 {
                        0 => Command::SetReceipts(a & 2 == 0),
                        1 => Command::MarkRead(conv),
                        2 => Command::ReadChannel(group, name),
                        _ => Command::MarkUnread {
                            conv,
                            channel,
                            from,
                        },
                    });
                }
                20 => {
                    let conv = [ConvId::Group(group), ConvId::Direct(from)][usize::from(a % 2)];
                    bench.command(Command::SendText {
                        conv,
                        channel: None,
                        body: name,
                        reply: None,
                    })
                }
                // who moderates, and what they do
                26 => match b % 4 {
                    0 => say(
                        bench,
                        GroupContent::Remove {
                            ids: vec![id, [b >> 2 & 3; 16]],
                        },
                    ),
                    1 => bench.command(Command::RemoveMessage { group, id }),
                    2 => bench.command(Command::BanGroupMember {
                        group,
                        member: other,
                        messages: b < 128,
                    }),
                    _ => bench.direct(
                        from,
                        DirectContent::Expel {
                            group,
                            member: other,
                            ban: b < 128,
                        },
                    ),
                },
                27 => {
                    let said = Said {
                        from: other,
                        channel: name.clone(),
                        message: Message {
                            file: (a >= 128).then(|| file(b)),
                            lifetime: (b % 3 == 0).then_some(b.into()),
                            ..Message::text(id, ts, name.clone())
                        },
                        edited: a & 64 == 0,
                        reactions: vec![(name.clone(), some)],
                        pin: (b % 2 == 0).then_some(Pin {
                            on: true,
                            by: from,
                            at: ts,
                        }),
                        preview: (b % 5 == 0).then(|| Preview {
                            url: name.clone(),
                            title: name.clone(),
                            text: String::new(),
                            picture: None,
                        }),
                        forwarded: b % 7 == 0,
                    };
                    let messages = vec![said; 1 + usize::from(a >> 5 & 1)];
                    bench.direct(from, DirectContent::Past { group, messages })
                }
                // what an administrator settles
                28 => bench.command(match a % 9 {
                    0 => Command::AddRoom { group, name },
                    1 => Command::RemoveRoom { group, name },
                    2 => Command::SetRoomAccess {
                        group,
                        name,
                        enter: access(b),
                    },
                    3 => Command::SetChannelAccess {
                        group,
                        name,
                        read: access(b),
                        write: access(b >> 4),
                    },
                    4 => Command::SetRole {
                        group,
                        id: (b < 128).then_some(u32::from(b >> 2 & 3)),
                        name,
                        color: b,
                        moderates: a < 128,
                        by_bots: a % 2 == 0,
                    },
                    5 => Command::RemoveRole {
                        group,
                        id: u32::from(b & 3),
                    },
                    6 => Command::GiveRole {
                        group,
                        id: u32::from(b & 3),
                        member: from,
                        on: b < 128,
                    },
                    7 => Command::UnbanGroupMember {
                        group,
                        member: from,
                    },
                    _ => Command::GivePast { group, on: b < 128 },
                }),
                // bots: theirs, and us as one
                29 => {
                    let command = BotCommand {
                        name: NAMES[usize::from(b >> 2 & 3)].into(),
                        about: name.clone(),
                        options: vec![
                            Opt {
                                name: name.clone(),
                                about: name.clone(),
                                kind: match b % 3 {
                                    0 => Kind::Text,
                                    1 => Kind::Person,
                                    _ => Kind::Choice(vec![name.clone(); 2]),
                                },
                                required: b < 128,
                            };
                            usize::from(b >> 6)
                        ],
                    };
                    let on = ActOn {
                        message: id,
                        act: [b >> 4 & 3; 16],
                    };
                    let conv =
                        [ConvId::Group(group), ConvId::Direct(from)][usize::from(b >> 2 & 1)];
                    let key = NAMES[usize::from(b & 3)].to_string();
                    match a % 20 {
                        8 | 9 => {
                            let parts = parts(&name, b);
                            let channel = Some("general".into());
                            bench.command(Command::SendParts {
                                conv,
                                channel,
                                body: name,
                                reply: None,
                                parts,
                            })
                        }
                        10 => bench.command(Command::SetParts {
                            conv,
                            id,
                            parts: (b < 128).then(|| parts(&name, b)),
                            body: name,
                        }),
                        11 => {
                            let message = Message {
                                parts: Some(parts(&name, b)),
                                ..Message::text(id, ts, name.clone())
                            };
                            let channel = "general".into();
                            bench.direct(from, DirectContent::Message(message.clone()));
                            say(bench, GroupContent::Message { channel, message })
                        }
                        12 => bench.command(Command::Act {
                            conv,
                            on,
                            act: act(key, &name, b),
                        }),
                        13 | 14 => {
                            let group = (b < 128).then_some(group);
                            let act = act(key, &name, b);
                            bench.direct(from, DirectContent::Act { group, on, act })
                        }
                        15 | 16 => {
                            let answer = answer(key, name, b);
                            match a % 40 < 20 {
                                true => bench.direct(from, DirectContent::Answer { on, answer }),
                                false => bench.command(Command::Answer {
                                    to: from,
                                    on,
                                    answer: answer.unwrap_or(Answer::Aside(String::new())),
                                }),
                            }
                        }
                        17 => {
                            let wish = Wish {
                                role: u32::from(b & 3),
                                member: other,
                                on: b < 128,
                            };
                            bench.direct(from, DirectContent::Wish { group, wish })
                        }
                        0 | 1 => bench.direct(from, DirectContent::Bot(vec![command])),
                        2 => bench.command(Command::ActAsBot(vec![command])),
                        3 => bench.command(Command::SetBotAccess {
                            group,
                            bot: from,
                            reads_all: b < 128,
                        }),
                        n => {
                            let content = match n {
                                4 => GroupContent::Remove { ids: vec![id] },
                                _ => GroupContent::Message {
                                    channel: name.clone(),
                                    message: Message::text(id, ts, name),
                                },
                            };
                            bench.direct(from, DirectContent::ToBot { group, content })
                        }
                    }
                }
                30 | 31 => {
                    let commands = vec![BotCommand {
                        name: name.clone(),
                        about: name.clone(),
                        options: Vec::new(),
                    }];
                    let commands = (b % 8 < 4).then_some(commands);
                    let cards = vec![Card {
                        id: other,
                        name: name.clone(),
                        commands: commands.clone(),
                    }];
                    let status = (b % 2 == 0).then(|| Status {
                        text: name.clone(),
                        until: Some(ts),
                    });
                    match (what % 32, a >> 2 & 3) {
                        (30, 0) => bench.direct(from, DirectContent::WhichGroup { group }),
                        (30, _) => bench.direct(from, DirectContent::Cards { group, cards }),
                        (_, 0) => say(bench, GroupContent::Status(status)),
                        (_, 1) => say(bench, GroupContent::Cards(cards)),
                        (_, 2) => say(bench, GroupContent::Voice(Some(name))),
                        _ => say(
                            bench,
                            GroupContent::Member {
                                name,
                                picture: None,
                                status,
                                commands,
                            },
                        ),
                    }
                }
                21 if a % 2 == 0 => bench.command(Command::AddContact { id: from, name }),
                21 => bench.command(Command::RemoveContact(from)),
                23 if a % 4 == 0 => bench.command(Command::Block(from)),
                23 if a % 4 == 1 => bench.command(Command::Accept(ConvId::Direct(from))),
                23 if a % 4 == 2 => bench.command(Command::Accept(ConvId::Group(group))),
                23 => {
                    let conv = [ConvId::Group(group), ConvId::Direct(from)][usize::from(a % 8 / 4)];
                    let on = a % 16 < 8;
                    bench.command(match a / 16 % 4 {
                        3 => Command::SetLifetime {
                            conv,
                            secs: on.then_some(b.into()),
                        },
                        0 => Command::SetConvAlerts {
                            conv,
                            alerts: ConvAlerts {
                                messages: on.then_some(Tell::Mentions),
                                everyone: (b % 2 == 0).then_some(on),
                            },
                        },
                        1 => Command::PinConv { conv, pinned: on },
                        _ => Command::ClearHistory(conv),
                    });
                }
                22 if a % 4 == 0 => bench.command(Command::JoinRoom { group, room: name }),
                22 if a % 4 == 1 => bench.command(Command::JoinVoice(group)),
                22 => bench.command(Command::AcceptCall(call)),
                _ => bench.command(Command::LeaveCall),
            }
            bench.check();
        }
        bench.check_saved();
    });
    Corpus::Keep
});
