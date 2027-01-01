//! A private relay: who is let in, who asks, and who leaves.

mod common;

use common::Peer;
use hearth_crypto::identity::Identity;
use hearth_crypto::prims::sha256;
use hearth_crypto::token::{Grant, Request};
use hearth_proto::*;
use hearth_server::admin::{self, Ask, Told};
use hearth_server::{Config, ServerHandle};

async fn relay(private: bool) -> ServerHandle {
    let config = Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        private,
        name: "Chess club".into(),
        ..Default::default()
    };
    hearth_server::start(config).await.unwrap()
}

fn outside(state: Outside) -> ServerMsg {
    let name = "Chess club".into();
    ServerMsg::Outside { name, state }
}

fn standing(m: &ServerMsg) -> Option<Standing> {
    match m {
        ServerMsg::Welcome { standing, .. } => *standing,
        m => panic!("{m:?}"),
    }
}

async fn ask(p: &mut Peer, name: &str) {
    let (name, note) = (name.into(), " It is me,\n from school ".into());
    p.send(&ClientMsg::AskToJoin { name, note }).await;
    assert_eq!(p.next().await, outside(Outside::Waiting));
}

/// Someone whom the relay let in.
async fn member(relay: &ServerHandle, name: &str, what: Decision) -> Peer {
    let mut p = Peer::knock(relay.addr, Identity::generate()).await;
    assert_eq!(p.welcome, outside(Outside::Unknown));
    ask(&mut p, name).await;
    relay.decide(p.id.public, what).await.unwrap();
    p.welcome = p.next().await;
    p
}

async fn entry(p: &mut Peer, key: [u8; 32]) -> Token {
    let request = Request::new(1).unwrap();
    let blinded = request.blinded.clone();
    p.send(&ClientMsg::GetEntries { req: 3, blinded }).await;
    let granted = p.next().await;
    let ServerMsg::Tokens {
        evaluated, proof, ..
    } = granted
    else {
        panic!("{granted:?}");
    };
    let grant = Grant { evaluated, proof };
    request.finish(&key, &grant).unwrap().remove(0)
}

fn key(m: &ServerMsg) -> [u8; 32] {
    match m {
        ServerMsg::Entry { key } => *key,
        m => panic!("{m:?}"),
    }
}

#[tokio::test]
async fn someone_asks_waits_and_is_let_in() {
    let relay = relay(true).await;
    let mut p = Peer::knock(relay.addr, Identity::generate()).await;
    assert_eq!(p.welcome, outside(Outside::Unknown));
    let nobody = ClientMsg::AskToJoin {
        name: " \n".into(),
        note: String::new(),
    };
    p.send(&nobody).await;
    let code = ErrorCode::BadRequest;
    assert_eq!(p.sync().await, [ServerMsg::Error { req: 0, code }]);
    ask(&mut p, "Zoé").await;
    let all = relay.members();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].standing, Standing::Waiting);
    assert_eq!(
        (&all[0].name[..], &all[0].note[..]),
        ("Zoé", "It is me, from school")
    );
    // they come back later: it still waits
    let id = p.into_identity();
    let mut p = Peer::knock(relay.addr, id).await;
    assert_eq!(p.welcome, outside(Outside::Waiting));
    relay.decide(p.id.public, Decision::Accept).await.unwrap();
    assert_eq!(standing(&p.next().await), Some(Standing::Member));
    p.publish().await;
    relay.shutdown().await;
}

#[tokio::test]
async fn someone_refused_hears_it_and_cannot_ask_again() {
    let relay = relay(true).await;
    let mut p = Peer::knock(relay.addr, Identity::generate()).await;
    ask(&mut p, "Eve").await;
    relay.decide(p.id.public, Decision::Refuse).await.unwrap();
    assert_eq!(p.next().await, outside(Outside::Refused));
    let again = ClientMsg::AskToJoin {
        name: "Eve".into(),
        note: String::new(),
    };
    p.send(&again).await;
    assert_eq!(p.sync().await, []);
    assert_eq!(relay.members()[0].standing, Standing::Refused);
    let nobody = relay.decide([9; 32], Decision::Accept).await;
    assert_eq!(nobody, Err(ErrorCode::NotFound));
    relay.shutdown().await;
}

#[tokio::test]
async fn nothing_else_is_done_for_a_stranger() {
    let relay = relay(true).await;
    let knock = || Peer::knock(relay.addr, Identity::generate());
    // what only members may ask, and a frame too long to be a request
    let (req, after) = (1, None);
    let long = ClientMsg::AskToJoin {
        name: "Eve".into(),
        note: "a".repeat(10_000),
    };
    for msg in [ClientMsg::GetMembers { req, after }, long] {
        let mut p = knock().await;
        p.send(&msg).await;
        assert!(p.closed().await, "{msg:?}");
    }
    // tickets and entries cannot be tried one after the other
    let (mut p, mut anon) = (knock().await, Peer::knock_anonymously(relay.addr).await);
    let (nonce, mac) = ([1; 32], [2; 32]);
    for _ in 0..5 {
        p.send(&ClientMsg::Vouched { ticket: [8; 32] }).await;
        let token = Token { nonce, mac };
        anon.send(&ClientMsg::Enter { token }).await;
    }
    assert!(p.closed().await && anon.closed().await);
    assert!(relay.members().is_empty());
    relay.shutdown().await;
}

#[tokio::test]
async fn a_flood_of_strangers_leaves_room_for_the_members() {
    let mut config = Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        private: true,
        name: "Chess club".into(),
        ..Default::default()
    };
    config.connections.per_ip = 8;
    config.connections.requests = 3;
    config.connections.requests_per_ip = 4;
    let relay = hearth_server::start(config.clone()).await.unwrap();
    let knock = || Peer::knock(relay.addr, Identity::generate());
    let bob = member(&relay, "Bob", Decision::Accept).await;
    let mut crowd = Vec::new();
    for i in 0..4 {
        let mut p = knock().await;
        match i {
            3 => assert_eq!(p.welcome, outside(Outside::Crowded)),
            _ => ask(&mut p, "Eve").await,
        }
        crowd.push(p);
    }
    // half of what this address may open
    let mut more = knock().await;
    assert_eq!(more.welcome, outside(Outside::Crowded));
    assert!(more.closed().await);
    let bob = Peer::with(relay.addr, bob.into_identity()).await;
    assert_eq!(standing(&bob.welcome), Some(Standing::Member));
    // one address asks so many times a day, even once they are answered
    let eve = crowd[0].id.public;
    relay.decide(eve, Decision::Refuse).await.unwrap();
    let last = crowd.last_mut().unwrap();
    assert_eq!(last.next().await, outside(Outside::Unknown));
    let (name, note) = ("Eve".into(), String::new());
    last.send(&ClientMsg::AskToJoin { name, note }).await;
    let code = ErrorCode::NetworkLimit;
    assert_eq!(last.sync().await, [ServerMsg::Error { req: 0, code }]);
    relay.shutdown().await;
}

#[tokio::test]
async fn an_operator_answers_from_their_app() {
    let relay = relay(true).await;
    let mut op = member(&relay, "Ada", Decision::Operator).await;
    assert_eq!(standing(&op.welcome), Some(Standing::Operator));
    assert_eq!(op.next().await, ServerMsg::Asking { waiting: 0 });
    let mut p = Peer::knock(relay.addr, Identity::generate()).await;
    ask(&mut p, "Bob").await;
    assert_eq!(op.next().await, ServerMsg::Asking { waiting: 1 });
    op.send(&ClientMsg::GetMembers {
        req: 1,
        after: None,
    })
    .await;
    let ServerMsg::Members { members, more, .. } = op.next().await else {
        panic!("no members");
    };
    assert_eq!((members.len(), more), (2, false));
    let decide = |who, what| ClientMsg::Decide { req: 2, who, what };
    op.send(&decide(p.id.public, Decision::Accept)).await;
    let answers = op.sync().await;
    assert!(
        answers.contains(&ServerMsg::Decided { req: 2 }),
        "{answers:?}"
    );
    assert_eq!(standing(&p.next().await), Some(Standing::Member));
    // nobody else may, nor an operator about themselves
    p.send(&decide(op.id.public, Decision::Refuse)).await;
    let code = ErrorCode::NotOperator;
    assert_eq!(p.sync().await, [ServerMsg::Error { req: 2, code }]);
    p.send(&ClientMsg::GetMembers {
        req: 2,
        after: None,
    })
    .await;
    assert_eq!(p.sync().await, [ServerMsg::Error { req: 2, code }]);
    p.send(&ClientMsg::RefuseAll { req: 2 }).await;
    assert_eq!(p.sync().await, [ServerMsg::Error { req: 2, code }]);
    let mut eve = Peer::knock(relay.addr, Identity::generate()).await;
    ask(&mut eve, "Eve").await;
    assert_eq!(op.sync().await, [ServerMsg::Asking { waiting: 1 }]);
    op.send(&ClientMsg::RefuseAll { req: 4 }).await;
    let answers = op.sync().await;
    assert!(
        answers.contains(&ServerMsg::Decided { req: 4 }),
        "{answers:?}"
    );
    assert_eq!(eve.next().await, outside(Outside::Refused));
    op.send(&decide(op.id.public, Decision::Accept)).await;
    let code = ErrorCode::BadRequest;
    assert_eq!(op.sync().await, [ServerMsg::Error { req: 2, code }]);
    relay.shutdown().await;
}

#[tokio::test]
async fn an_anonymous_connection_shows_an_entry() {
    let relay = relay(true).await;
    let mut p = member(&relay, "Bob", Decision::Accept).await;
    let mut anon = Peer::knock_anonymously(relay.addr).await;
    let made_with = key(&anon.welcome);
    let good = entry(&mut p, made_with).await;
    let mut forged = good.clone();
    forged.mac[0] ^= 1;
    anon.send(&ClientMsg::Enter { token: forged }).await;
    assert_eq!(key(&anon.next().await), made_with);
    let enter = ClientMsg::Enter { token: good };
    anon.send(&enter).await;
    assert_eq!(standing(&anon.next().await), None);
    anon.send(&ClientMsg::GetTokenKey { req: 5 }).await;
    assert!(matches!(anon.next().await, ServerMsg::TokenKey { .. }));
    // once only
    let mut again = Peer::knock_anonymously(relay.addr).await;
    again.send(&enter).await;
    assert_eq!(key(&again.next().await), made_with);
    // anything else, and it is gone
    again.send(&ClientMsg::GetTokenKey { req: 5 }).await;
    assert!(again.closed().await);
    relay.shutdown().await;
}

#[tokio::test]
async fn someone_removed_is_out_and_the_others_show_a_new_entry() {
    let relay = relay(true).await;
    let mut kept = member(&relay, "Bob", Decision::Accept).await;
    let mut gone = member(&relay, "Eve", Decision::Accept).await;
    let mut anon = Peer::knock_anonymously(relay.addr).await;
    let before = key(&anon.welcome);
    let token = entry(&mut kept, before).await;
    anon.send(&ClientMsg::Enter { token }).await;
    standing(&anon.next().await);
    let saved = entry(&mut gone, before).await;
    relay
        .decide(gone.id.public, Decision::Refuse)
        .await
        .unwrap();
    assert!(gone.closed().await);
    let gone = Peer::knock(relay.addr, gone.into_identity()).await;
    assert_eq!(gone.welcome, outside(Outside::Refused));
    // what they had saved is void
    let mut late = Peer::knock_anonymously(relay.addr).await;
    let after = key(&late.welcome);
    assert_ne!(after, before);
    late.send(&ClientMsg::Enter { token: saved }).await;
    assert_eq!(key(&late.next().await), after);
    // the others are asked again, and go on
    assert_eq!(key(&anon.next().await), after);
    let token = entry(&mut kept, after).await;
    let mut forged = token.clone();
    forged.mac[0] ^= 1;
    for (token, asked_again) in [(forged.clone(), true), (token, false), (forged, false)] {
        anon.send(&ClientMsg::Enter { token }).await;
        let again = ServerMsg::Entry { key: after };
        let expected = asked_again.then_some(again);
        assert_eq!(anon.sync().await, Vec::from_iter(expected));
    }
    // and may come back
    relay
        .decide(gone.id.public, Decision::Accept)
        .await
        .unwrap();
    relay.shutdown().await;
}

#[tokio::test]
async fn a_member_vouches_for_their_devices() {
    let relay = relay(true).await;
    let mut main = member(&relay, "Bob", Decision::Accept).await;
    let ticket = [7; 32];
    let named = Identity::generate();
    let mine = |devices: Vec<IdentityKey>, ticket| ClientMsg::MyDevices { devices, ticket };
    let hash = Some(sha256(&[&ticket]));
    main.send(&mine(vec![named.public], hash)).await;
    assert_eq!(main.sync().await, []);
    let named = Peer::with(relay.addr, named).await;
    assert_eq!(standing(&named.welcome), Some(Standing::Member));
    let mut guest = Peer::knock(relay.addr, Identity::generate()).await;
    let wrong = ClientMsg::Vouched { ticket: [8; 32] };
    guest.send(&wrong).await;
    let code = ErrorCode::BadToken;
    assert_eq!(guest.next().await, ServerMsg::Error { req: 0, code });
    guest.send(&ClientMsg::Vouched { ticket }).await;
    standing(&guest.next().await);
    // the operators see one person
    let all = relay.members();
    assert_eq!((all.len(), all[0].devices), (1, 2));
    // a device taken off the list is out, the guest is still copying
    main.send(&mine(vec![], None)).await;
    assert_eq!(main.sync().await, []);
    let mut named = named;
    assert!(named.closed().await);
    assert_eq!(guest.sync().await, []);
    let mut late = Peer::knock(relay.addr, Identity::generate()).await;
    late.send(&ClientMsg::Vouched { ticket }).await;
    assert_eq!(late.next().await, ServerMsg::Error { req: 0, code });
    // all leave with their owner
    relay
        .decide(main.id.public, Decision::Refuse)
        .await
        .unwrap();
    assert!(main.closed().await && guest.closed().await);
    relay.shutdown().await;
}

#[tokio::test]
async fn those_who_were_there_stay_when_the_relay_becomes_private() {
    let dir = std::env::temp_dir().join(format!("hearth-private-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let open = Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        data: Some(dir.clone()),
        name: "Chess club".into(),
        ..Default::default()
    };
    let relay = hearth_server::start(open.clone()).await.unwrap();
    let mut old = Peer::new(relay.addr).await;
    old.publish().await;
    let mut passer = Peer::new(relay.addr).await;
    let mut anon = Peer::anonymous(relay.addr).await;
    let private = Config {
        private: true,
        ..open.clone()
    };
    relay.reload(&private).unwrap();
    key(&anon.next().await);
    assert!(old.closed().await && passer.closed().await);
    let old = Peer::with(relay.addr, old.into_identity()).await;
    assert_eq!(standing(&old.welcome), Some(Standing::Member));
    let passer = Peer::knock(relay.addr, passer.into_identity()).await;
    assert_eq!(passer.welcome, outside(Outside::Unknown));
    let gone = old.into_identity();
    relay.decide(gone.public, Decision::Refuse).await.unwrap();
    relay.shutdown().await;
    // all is remembered, and nobody comes back in by a restart
    let relay = hearth_server::start(private.clone()).await.unwrap();
    let out = Peer::knock(relay.addr, gone).await;
    assert_eq!(out.welcome, outside(Outside::Refused));
    let mut waits = Peer::knock(relay.addr, passer.into_identity()).await;
    // the commands on the machine itself
    ask(&mut waits, "Zoé").await;
    let (who, what) = (short_code(&waits.id.public), Decision::Operator);
    let decided = admin::ask(&private, Ask::Decide { who, what }).await;
    assert_eq!(decided.unwrap(), Told::Decided("Zoé".into()));
    assert_eq!(standing(&waits.next().await), Some(Standing::Operator));
    let told = admin::ask(&private, Ask::Members).await.unwrap();
    let Told::Members { private: true, all } = told else {
        panic!("{told:?}");
    };
    assert_eq!(all, relay.members());
    let (who, what) = ("0000-0000".into(), Decision::Accept);
    assert!(
        admin::ask(&private, Ask::Decide { who, what })
            .await
            .is_err()
    );
    let out = admin::ask(
        &private,
        Ask::Decide {
            who: short_code(&waits.id.public),
            what: Decision::Refuse,
        },
    );
    out.await.unwrap();
    let mut waits = Peer::knock(relay.addr, waits.into_identity()).await;
    relay.reload(&open).unwrap();
    assert_eq!(standing(&waits.next().await), None);
    relay.shutdown().await;
    std::fs::remove_dir_all(&dir).unwrap();
}
