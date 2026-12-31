//! Links that add a contact or join a group.
//!
//! They lead to a page of the website, since most messengers make nothing of
//! a `hearth://` link. That page opens the app, or says how to get it. What
//! the link says is after its `#`, which browsers send to no server: whoever
//! hosts the page learns neither who invites nor how to join.

use super::{Command, Relay};
use hearth_crypto::sender_key::GroupId;
use hearth_crypto::{identity_to_string, parse_identity};
use hearth_proto::{IdentityKey, hex};
use serde::{Deserialize, Serialize};

/// The address of the website, `HEARTH_SITE` when this is compiled.
const SITE: &str = match option_env!("HEARTH_SITE") {
    Some(site) if !site.is_empty() => site,
    _ => "https://mgl.github.io/Hearth/",
};
/// How the links that the system opens in the app begin.
const APP: &str = "hearth://";

/// The address of a page of the website.
pub fn page(path: &str) -> String {
    format!("{}/{path}", SITE.trim_end_matches('/'))
}

/// A link that anyone can open: it leads to the website.
fn shared(path: &str) -> String {
    page(&format!("invite/#{path}"))
}

/// What a link says, whether it opens the app or leads to a page. Any page: the
/// website may have had another address when the link was made.
fn said(link: &str) -> Option<&str> {
    let link = link.trim();
    link.strip_prefix(APP).or_else(|| {
        let (_, said) = link.strip_prefix("https://")?.split_once('#')?;
        Some(said)
    })
}

/// What a friend needs to reach you, shared as a link:
/// `<website>/invite/#add/<ID>?relay=<host:port>&pin=<hex>&name=<name>`, or
/// `hearth://add/…` for the app alone. Opened, or pasted in the app, it adds
/// the contact and, for a profile without a relay yet, joins theirs
/// ([`Command::AcceptInvite`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub id: IdentityKey,
    pub name: String,
    pub relay: Option<Relay>,
}

impl Invite {
    const PREFIX: &str = "add/";

    pub fn link(&self) -> String {
        let id = identity_to_string(&self.id);
        let mut q = Query::new(shared(&format!("{}{id}", Self::PREFIX)));
        q.relay(self.relay.as_ref());
        q.name(&self.name);
        q.link
    }

    /// An invite link, or a bare ID (an invite without a relay or a name).
    pub fn parse(s: &str) -> Option<Self> {
        let Some(said) = said(s) else {
            return parse_identity(s.trim()).map(|id| Self {
                id,
                name: String::new(),
                relay: None,
            });
        };
        let (id, params) = Params::parse(said.strip_prefix(Self::PREFIX)?)?;
        Some(Self {
            id: parse_identity(id)?,
            name: params.name,
            relay: params.relay,
        })
    }
}

/// What it takes to join a group, shared as a link:
/// `<website>/invite/#join/<group>/<secret>?admin=<ID>&relay=…&pin=…&name=…`,
/// or `hearth://join/…`. The administrators it names are asked ([`Command::JoinGroup`]), and any of
/// them lets in whoever has the secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInvite {
    pub group: GroupId,
    pub link: [u8; 16],
    pub name: String,
    pub admins: Vec<IdentityKey>,
    pub relay: Option<Relay>,
}

impl GroupInvite {
    const PREFIX: &str = "join/";
    /// Administrators named in a link: enough for one to be online, and few
    /// enough for the link to stay short.
    pub const ADMINS: usize = 3;

    pub fn link(&self) -> String {
        let (group, link) = (hex(&self.group), hex(&self.link));
        let mut q = Query::new(shared(&format!("{}{group}/{link}", Self::PREFIX)));
        for a in self.admins.iter().take(Self::ADMINS) {
            q.param("admin", &identity_to_string(a));
        }
        q.relay(self.relay.as_ref());
        q.name(&self.name);
        q.link
    }

    pub fn parse(s: &str) -> Option<Self> {
        let (path, params) = Params::parse(said(s)?.strip_prefix(Self::PREFIX)?)?;
        let (group, link) = path.split_once('/')?;
        if !(1..=Self::ADMINS).contains(&params.admins.len()) {
            return None;
        }
        Some(Self {
            group: unhex(group)?,
            link: unhex(link)?,
            name: params.name,
            admins: params.admins,
            relay: params.relay,
        })
    }
}

/// What makes a new device one of ours, shown as a QR code by the main one:
/// `hearth://device/<code>?relay=<host:port>&pin=<hex>`. It holds the secret
/// code, so it is only read off a screen: [`Link::parse`] does not take it,
/// and no app opens it from another.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceLink {
    /// As [`super::LinkStep::Code`] gives it.
    pub code: String,
    pub relay: Relay,
}

impl DeviceLink {
    const PREFIX: &str = "hearth://device/";

    pub fn link(&self) -> String {
        let mut q = Query::new(format!("{}{}", Self::PREFIX, self.code));
        q.relay(Some(&self.relay));
        q.link
    }

    pub fn parse(s: &str) -> Option<Self> {
        let (code, params) = Params::parse(s.trim().strip_prefix(Self::PREFIX)?)?;
        hearth_crypto::link::LinkCode::parse(code)?;
        Some(Self {
            code: code.to_string(),
            relay: params.relay?,
        })
    }
}

/// Any link that Hearth opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Contact(Invite),
    Group(GroupInvite),
}

impl Link {
    pub fn parse(s: &str) -> Option<Self> {
        let contact = || Invite::parse(s).map(Link::Contact);
        GroupInvite::parse(s).map(Link::Group).or_else(contact)
    }

    /// The relay where those it is about are.
    pub fn relay(&self) -> Option<&Relay> {
        match self {
            Self::Contact(i) => i.relay.as_ref(),
            Self::Group(i) => i.relay.as_ref(),
        }
    }

    /// What to share it as.
    pub fn link(&self) -> String {
        match self {
            Self::Contact(i) => i.link(),
            Self::Group(i) => i.link(),
        }
    }

    pub fn open(self) -> Command {
        match self {
            Self::Contact(i) => Command::AcceptInvite(i),
            Self::Group(i) => Command::JoinGroup(i),
        }
    }
}

/// A link being written.
struct Query {
    link: String,
    sep: char,
}

impl Query {
    fn new(link: String) -> Self {
        Self { link, sep: '?' }
    }

    fn param(&mut self, key: &str, value: &str) {
        self.link.push(self.sep);
        self.link.push_str(key);
        self.link.push('=');
        self.link.push_str(&encode(value));
        self.sep = '&';
    }

    fn relay(&mut self, relay: Option<&Relay>) {
        if let Some(r) = relay {
            self.param("relay", &r.addr);
            for p in &r.pins {
                self.param("pin", &hex(p));
            }
        }
    }

    fn name(&mut self, name: &str) {
        if !name.is_empty() {
            self.param("name", name);
            // messengers leave a dot at the end out of the link
            if self.link.ends_with('.') {
                self.link.pop();
                self.link.push_str("%2E");
            }
        }
    }
}

/// What follows the `?` of a link.
struct Params {
    name: String,
    relay: Option<Relay>,
    admins: Vec<IdentityKey>,
}

impl Params {
    /// The path of a link without its prefix, and its parameters.
    fn parse(rest: &str) -> Option<(&str, Self)> {
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (mut name, mut addr) = (String::new(), None);
        let (mut pins, mut admins) = (Vec::new(), Vec::new());
        for (k, v) in query.split('&').filter_map(|kv| kv.split_once('=')) {
            let v = decode(v)?;
            match k {
                "name" => name = v,
                "relay" => addr = Some(v),
                "pin" => pins.push(v),
                "admin" => admins.push(parse_identity(&v)?),
                _ => {}
            }
        }
        let relay = match addr {
            Some(a) => {
                let (addr, pins) =
                    crate::net::parse_server(&format!("{a}#{}", pins.join(","))).ok()?;
                Some(Relay { addr, pins })
            }
            None if pins.is_empty() => None,
            None => return None,
        };
        let params = Self {
            name,
            relay,
            admins,
        };
        Some((path, params))
    }
}

fn unhex(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u128::from_str_radix(s, 16).ok()?;
    Some(n.to_be_bytes())
}

/// Percent-encodes all but the URL's unreserved characters.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b':' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                let hex = [bytes.next()?, bytes.next()?];
                u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
            }
            b => b,
        });
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invite_link_round_trips() {
        let id = hearth_crypto::Identity::generate().public;
        let full = Invite {
            id,
            name: "Zoé & co/100%".into(),
            relay: Some(Relay {
                addr: "[::1]:7443".into(),
                pins: vec![[0xab; 32], [1; 32]],
            }),
        };
        let relay = full.relay.as_ref().unwrap();
        assert_eq!(
            relay.to_string(),
            format!("[::1]:7443#{},{}", "ab".repeat(32), "01".repeat(32))
        );
        assert_eq!(
            crate::net::parse_server(&relay.to_string()).unwrap(),
            (relay.addr.clone(), relay.pins.clone())
        );
        let link = full.link();
        assert!(link.starts_with(&page("invite/#add/")), "{link}");
        assert!(link.contains("?relay=%5B::1%5D:7443&pin=abab"), "{link}");
        assert!(
            link.ends_with("&name=Zo%C3%A9%20%26%20co%2F100%25"),
            "{link}"
        );
        assert_eq!(Invite::parse(&format!(" {link}\n")), Some(full.clone()));
        assert_eq!(Link::parse(&link).unwrap().relay(), full.relay.as_ref());
        assert_eq!(Relay::parse(&relay.to_string()), full.relay);
        assert_eq!(Relay::parse("no port"), None);
        let bare = Invite {
            id,
            name: String::new(),
            relay: None,
        };
        assert_eq!(
            bare.link(),
            page(&format!("invite/#add/{}", identity_to_string(&id)))
        );
        assert_eq!(Invite::parse(&bare.link()), Some(bare.clone()));
        // a bare ID is an invite with nothing else
        assert_eq!(
            Invite::parse(&hearth_crypto::identity_to_string(&id)),
            Some(bare)
        );
        // the same for the app alone, or from another address of the website
        let (_, said) = link.split_once('#').unwrap();
        for start in ["hearth://", "https://hearth.example/app/?lang=fr#"] {
            let link = format!("{start}{said}");
            assert_eq!(Invite::parse(&link), Some(full.clone()), "{link}");
        }
        // a dot at the end would be left out by who makes the link clickable
        let jr = Invite {
            name: "Sam Jr.".into(),
            ..full
        };
        assert!(jr.link().ends_with("&name=Sam%20Jr%2E"));
        assert_eq!(Invite::parse(&jr.link()), Some(jr));
        // unknown parameters are ignored, a relay without pins is trusted on first use
        let link = format!(
            "hearth://add/{}?v=2&relay=r.example:7443",
            hearth_crypto::identity_to_string(&id)
        );
        let r = Invite::parse(&link).unwrap().relay.unwrap();
        assert_eq!((r.addr.as_str(), r.pins.len()), ("r.example:7443", 0));
    }

    #[test]
    fn a_page_is_on_the_website() {
        let page = page("start/relay/");
        let path = page.strip_prefix("https://").unwrap();
        assert!(
            path.ends_with("/start/relay/") && !path.contains("//"),
            "{page}"
        );
        if option_env!("HEARTH_SITE").is_none_or(str::is_empty) {
            assert_eq!(page, "https://mgl.github.io/Hearth/start/relay/");
        }
    }

    #[test]
    fn a_broken_invite_is_refused() {
        let id = hearth_crypto::identity_to_string(&hearth_crypto::Identity::generate().public);
        for bad in [
            format!("hearth://add/{id}?relay=host:1%0D/%0D"),
            format!("hearth://add/{id}?relay=my%20host:1"),
            String::new(),
            format!("http://hearth.example/invite/#add/{id}"),
            format!("https://hearth.example/invite/add/{id}"),
            format!("https://hearth.example/invite/#{id}"),
            "https://hearth.example/invite/#add/".into(),
            "hearth://add/".into(),
            "hearth://add/notanid".into(),
            // `0` is not a base58 digit: `x` could still decode to a key
            format!("{id}0"),
            format!("hearth://add/{id}?name=%E9"),
            format!("hearth://add/{id}?name=%4"),
            format!("hearth://add/{id}?name=%zz"),
            format!("hearth://add/{id}?relay=r:1&pin=abcd"),
            format!("hearth://add/{id}?pin={}", "ab".repeat(32)),
            format!("hearth://add/{id}?relay="),
        ] {
            assert_eq!(Invite::parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_group_link_round_trips() {
        let id = || hearth_crypto::Identity::generate().public;
        let full = GroupInvite {
            group: [0xab; 16],
            link: [1; 16],
            name: "Zoé & co".into(),
            admins: vec![id(), id()],
            relay: Some(Relay {
                addr: "r.example:7443".into(),
                pins: vec![[7; 32]],
            }),
        };
        let link = full.link();
        let start = format!(
            "invite/#join/{}/{}?admin=",
            "ab".repeat(16),
            "01".repeat(16)
        );
        let start = page(&start);
        assert!(link.starts_with(&start), "{link}");
        assert_eq!(
            GroupInvite::parse(&format!(" {link}\n")),
            Some(full.clone())
        );
        let parsed = Link::parse(&link).unwrap();
        assert_eq!(parsed.link(), link);
        assert_eq!(parsed.relay(), full.relay.as_ref());
        assert_eq!(parsed, Link::Group(full.clone()));
        let crowd = GroupInvite {
            admins: (0..9).map(|_| id()).collect(),
            relay: None,
            ..full
        };
        let kept = GroupInvite::parse(&crowd.link()).unwrap().admins;
        assert_eq!(kept, crowd.admins[..GroupInvite::ADMINS]);
        let contact = Invite::parse(&identity_to_string(&kept[0])).unwrap();
        let parsed = Link::parse(&contact.link()).unwrap();
        assert_eq!(parsed.link(), contact.link());
        assert_eq!(parsed, Link::Contact(contact));

        let (g, admin) = ("ab".repeat(16), identity_to_string(&kept[0]));
        for bad in [
            format!("hearth://join/{g}/{g}"),
            format!("hearth://join/{g}?admin={admin}"),
            format!("hearth://join/{g}/{}?admin={admin}", &g[1..]),
            format!("hearth://join/{g}/+{}?admin={admin}", &g[1..]),
            format!("hearth://join/{g}/{g}?admin=nobody"),
            format!(
                "hearth://join/{g}/{g}?{}",
                format!("admin={admin}&").repeat(4)
            ),
            format!("hearth://add/{g}/{g}?admin={admin}"),
        ] {
            assert_eq!(Link::parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_device_link_round_trips_and_no_app_opens_it() {
        let code = hearth_crypto::link::LinkCode::generate().text().to_string();
        let full = DeviceLink {
            code: code.clone(),
            relay: Relay {
                addr: "r.example:7443".into(),
                pins: vec![[7; 32]],
            },
        };
        let link = full.link();
        assert!(DeviceLink::parse(&format!(" {link}\n")) == Some(full));
        assert_eq!(Link::parse(&link), None);
        let shared = link.replace("hearth://", "https://hearth.example/#");
        assert!(DeviceLink::parse(&shared).is_none(), "{shared}");
        for bad in [
            format!("hearth://device/{code}"),
            format!("hearth://device/{}?relay=r:1", &code[1..]),
            format!("hearth://add/{code}?relay=r:1"),
            code,
        ] {
            assert!(DeviceLink::parse(&bad).is_none(), "{bad}");
        }
    }
}
