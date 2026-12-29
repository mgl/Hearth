//! What tells the user something happened: notifications of the system, and
//! the count in the window's title.

use super::*;
use gpui::{SystemNotification, SystemNotificationAction, SystemNotificationResponse};

/// What a system notification is about.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum About {
    Conv(ConvId, Option<String>),
    Call(CallId),
}

impl HearthApp {
    pub(super) fn notify(
        &mut self,
        about: About,
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        actions: Vec<SystemNotificationAction>,
        cx: &App,
    ) {
        // one for each conversation, about its last message
        let same = |a: &About| match (a, &about) {
            (About::Conv(a, _), About::Conv(b, _)) => a == b,
            _ => *a == about,
        };
        let tag = match self.notified.iter().position(same) {
            Some(i) => {
                self.notified[i] = about;
                i
            }
            None => {
                self.notified.push(about);
                self.notified.len() - 1
            }
        };
        tracing::debug!("ui: notification");
        let n = SystemNotification {
            tag: tag.to_string().into(),
            title: title.into(),
            body: body.into(),
            actions,
        };
        crate::notify::show(n, cx);
    }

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
        if self.lock.on() {
            // who calls is not for whoever passes by
            let about = About::Call(call);
            self.notify(about, "Hearth", t!("Incoming call"), Vec::new(), cx);
            return;
        }
        let actions = [("answer", t!("Answer")), ("decline", t!("Decline"))]
            .map(|(id, label)| SystemNotificationAction {
                id: id.into(),
                label: label.into(),
            })
            .to_vec();
        let (about, name) = (About::Call(call), self.name_of(from));
        self.notify(about, name, t!("Incoming call"), actions, cx);
    }

    pub(super) fn dismiss(&self, about: impl Fn(&About) -> bool, cx: &App) {
        if let Some(i) = self.notified.iter().position(about) {
            crate::notify::dismiss(&i.to_string(), cx);
        }
    }

    pub(super) fn on_notification(
        &mut self,
        r: SystemNotificationResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lock.on() {
            window.activate_window();
            return;
        }
        let about = r.tag.parse().ok().and_then(|i: usize| self.notified.get(i));
        let Some(about) = about.cloned() else { return };
        match about {
            About::Call(call) if r.action_id.as_deref() == Some("decline") => {
                self.answer(call, false, cx);
                return;
            }
            About::Call(call) if r.action_id.as_deref() == Some("answer") => {
                self.answer(call, true, cx)
            }
            About::Call(_) => {}
            About::Conv(conv, channel) => {
                let known = match (&conv, &channel) {
                    (ConvId::Direct(p), _) => self.contacts.contains_key(p),
                    (ConvId::Group(g), None) => self.groups.contains_key(g),
                    (ConvId::Group(g), Some(c)) => {
                        self.groups.get(g).is_some_and(|g| g.channels.contains(c))
                    }
                };
                if known {
                    self.select(Some(conv), channel, window, cx);
                }
            }
        }
        window.activate_window();
    }

    /// The open conversation is read, if someone looks at it.
    pub(super) fn mark_read(&self, window: &Window, cx: &App) {
        if let Some(conv) = self
            .current
            .filter(|_| self.reads() && window.is_window_active())
        {
            self.client.send(Command::MarkRead(conv));
            self.dismiss(|a| matches!(a, About::Conv(c, _) if *c == conv), cx);
        }
    }

    /// Unread messages in the window's title, muted conversations aside. A
    /// request counts for one: a stranger does not choose what we see there.
    pub(super) fn show_badge(&mut self, window: &mut Window) {
        let of = |accepted, unread: u32| if accepted { unread } else { unread.min(1) };
        let contacts = self.contacts.values();
        let contacts = contacts.map(|c| (c.muted, of(c.accepted, c.unread)));
        let groups = self.groups.values();
        let groups = groups.map(|g| (g.muted, of(g.accepted, g.unread)));
        let n = contacts
            .chain(groups)
            .filter_map(|(muted, n)| (!muted).then_some(n))
            .sum();
        if std::mem::replace(&mut self.badge, n) != n {
            window.set_window_title(&match n {
                0 => "Hearth".into(),
                n => format!("({n}) Hearth"),
            });
        }
    }
}
