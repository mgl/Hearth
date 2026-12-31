//! What tells the user something happened: notifications of the system.

use super::*;
use gpui::{SystemNotification, SystemNotificationAction, SystemNotificationResponse};

/// What a system notification is about.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum About {
    Conv(ConvId, Option<String>),
    Call(CallId),
    /// The app itself.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code))]
    App,
}

/// The notifications shown for a profile. The tag of one is its place, after
/// the profile's name.
#[derive(Default)]
pub(crate) struct Notices {
    profile: String,
    shown: Vec<About>,
}

impl Notices {
    pub fn new(profile: String) -> Self {
        let shown = Vec::new();
        Self { profile, shown }
    }

    /// Whose they are.
    #[cfg(target_arch = "wasm32")]
    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn show(
        &mut self,
        about: About,
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        cx: &App,
    ) {
        self.show_with(about, title.into(), body.into(), Vec::new(), cx);
    }

    /// `from`: nothing while the app is locked, as who calls is not for
    /// whoever passes by.
    pub fn call(&mut self, call: CallId, from: Option<String>, cx: &App) {
        let body = t!("Incoming call").into();
        let Some(from) = from else {
            let about = About::Call(call);
            return self.show_with(about, "Hearth".into(), body, Vec::new(), cx);
        };
        let actions = [("answer", t!("Answer")), ("decline", t!("Decline"))]
            .map(|(id, label)| SystemNotificationAction {
                id: id.into(),
                label: label.into(),
            })
            .to_vec();
        self.show_with(About::Call(call), from.into(), body, actions, cx);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn is_call(&self, place: usize) -> bool {
        matches!(self.shown.get(place), Some(About::Call(_)))
    }

    fn show_with(
        &mut self,
        about: About,
        title: SharedString,
        body: SharedString,
        actions: Vec<SystemNotificationAction>,
        cx: &App,
    ) {
        tracing::debug!("ui: notification");
        let place = self.place(about);
        let n = SystemNotification {
            tag: self.tag(place),
            title,
            body,
            actions,
        };
        #[cfg(not(target_arch = "wasm32"))]
        if self.is_call(place) && ring::shows() {
            return ring::show(n, cx);
        }
        crate::notify::show(n, cx);
    }

    /// The relay, then the place. See [`whose`].
    fn tag(&self, place: usize) -> SharedString {
        format!("{}-{place}", self.profile).into()
    }

    /// One for each conversation, about its last message.
    fn place(&mut self, about: About) -> usize {
        let same = |a: &About| match (a, &about) {
            (About::Conv(a, _), About::Conv(b, _)) => a == b,
            _ => *a == about,
        };
        match self.shown.iter().position(same) {
            Some(i) => {
                self.shown[i] = about;
                i
            }
            None => {
                self.shown.push(about);
                self.shown.len() - 1
            }
        }
    }

    pub fn dismiss(&self, about: impl Fn(&About) -> bool, cx: &App) {
        if let Some(i) = self.shown.iter().position(about) {
            #[cfg(not(target_arch = "wasm32"))]
            ring::dismiss(self.tag(i), cx);
            crate::notify::dismiss(&self.tag(i), cx);
        }
    }

    /// What the one at that place is about.
    pub fn at(&self, place: usize) -> Option<About> {
        self.shown.get(place).cloned()
    }
}

/// The profile that shows the notification with that tag, and its place there.
pub(crate) fn whose(tag: &str) -> Option<(&str, usize)> {
    let (profile, place) = tag.rsplit_once('-')?;
    Some((profile, place.parse().ok()?))
}

/// Unread messages that count: those of muted conversations do not. A request
/// counts for one: a stranger does not choose what we see there.
pub(crate) trait ToRead {
    fn to_read(&self) -> u32;
}

fn to_read(muted: bool, accepted: bool, unread: u32) -> u32 {
    match (muted, accepted) {
        (true, _) => 0,
        (_, true) => unread,
        (_, false) => unread.min(1),
    }
}

impl ToRead for ContactView {
    fn to_read(&self) -> u32 {
        to_read(self.muted, self.accepted, self.unread)
    }
}

impl ToRead for GroupView {
    fn to_read(&self) -> u32 {
        to_read(self.muted, self.accepted, self.unread)
    }
}

impl HearthApp {
    pub(super) fn notify_call(
        &mut self,
        call: CallId,
        from: &IdentityKey,
        window: &Window,
        cx: &App,
    ) {
        if window.is_window_active() || self.alerts.do_not_disturb {
            return;
        }
        window.request_attention();
        if !self.alerts.enabled {
            return;
        }
        let from = (!self.lock.on()).then(|| self.name_of(from));
        self.notices.call(call, from, cx);
    }

    /// Whether it is still there.
    pub(super) fn has_conv(&self, conv: &ConvId, channel: &Option<String>) -> bool {
        match (conv, channel) {
            (ConvId::Direct(p), _) => self.contacts.contains_key(p),
            (ConvId::Group(g), None) => self.groups.contains_key(g),
            (ConvId::Group(g), Some(c)) => {
                self.groups.get(g).is_some_and(|g| g.channels.contains(c))
            }
        }
    }

    /// The user clicked the notification at that place.
    pub(super) fn on_notification(
        &mut self,
        place: usize,
        r: SystemNotificationResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lock.on() {
            come_forward(window);
            return;
        }
        let Some(about) = self.notices.at(place) else {
            return;
        };
        match about {
            About::Call(call) if r.action_id.as_deref() == Some("decline") => {
                self.answer(call, false, cx);
                return;
            }
            About::Call(call) if r.action_id.as_deref() == Some("answer") => {
                self.answer(call, true, cx)
            }
            About::Call(_) | About::App => {}
            About::Conv(conv, channel) => {
                if self.has_conv(&conv, &channel) {
                    self.select(Some(conv), channel, window, cx);
                }
            }
        }
        cx.emit(Asked::Show);
        come_forward(window);
    }

    pub(super) fn unread(&self) -> u32 {
        let contacts = self.contacts.values().map(ToRead::to_read);
        contacts
            .chain(self.groups.values().map(ToRead::to_read))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_has_one_notification_and_a_click_finds_it() {
        let mut notices = Notices::new("ab-c".into());
        let (group, friend) = (ConvId::Group([1; 16]), ConvId::Direct([1; 32]));
        let conv = |c, channel: &str| About::Conv(c, Some(channel.into()));
        assert_eq!(notices.place(conv(group, "a")), 0);
        assert_eq!(notices.place(About::Conv(friend, None)), 1);
        assert_eq!(notices.place(About::App), 2);
        assert_eq!(notices.place(conv(group, "b")), 0);
        assert!(notices.at(0) == Some(conv(group, "b")));
        assert!(notices.at(2) == Some(About::App));
        assert!(notices.at(3).is_none());
        assert_eq!(whose(&notices.tag(2)), Some(("ab-c", 2)));
        assert_eq!(whose(&Notices::default().tag(1)), Some(("", 1)));
        assert!(whose("x").is_none() && whose("a-b").is_none());
    }

    #[test]
    fn muted_messages_do_not_count_and_a_request_counts_for_one() {
        assert_eq!(to_read(false, true, 5), 5);
        assert_eq!(to_read(true, true, 5), 0);
        assert_eq!(to_read(false, false, 5), 1);
        assert_eq!(to_read(false, false, 0), 0);
    }
}
