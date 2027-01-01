//! What outlives the window (desktop), for one relay: enough to tell what
//! happens without it, and to open it again as it was. [`super::Left`] has
//! that of all of them.

use super::lock::hold;
use super::*;
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct Kept {
    pub notices: Notices,
    pub ringing: Vec<(CallId, IdentityKey)>,
    pub names: HashMap<IdentityKey, String>,
    pub unread: HashMap<ConvId, u32>,
    /// In a call: whether our microphone is muted.
    pub muted: Option<bool>,
    pub talk_key: Option<TalkKey>,
    /// To tell in the window.
    missed: Vec<Event>,
    /// Files going to the folder chosen for all of them.
    saving: HashMap<MsgId, PathBuf>,
    /// Whether the system asks for fewer animations, once ours says so.
    system_still: Option<bool>,
    /// The open conversation, and its channel.
    pub open: Option<(ConvId, Option<String>)>,
    drafts: HashMap<(ConvId, Option<String>), SharedString>,
    collapsed: BTreeSet<GroupId>,
    /// Whether anything comes from its relay.
    pub receives: bool,
}

impl Kept {
    /// Of a profile that was opened without a window.
    pub fn started(profile: &str, s: Snapshot) -> Self {
        let contacts = s.contacts.iter();
        let groups = s.groups.iter();
        Self {
            notices: Notices::new(profile.to_string()),
            names: contacts.clone().map(|c| (c.id, c.name.clone())).collect(),
            unread: to_read(contacts, groups),
            receives: !s.display_name.is_empty() && s.relay.is_some() && !s.removed,
            ..Self::default()
        }
    }

    pub fn answered(&mut self, call: CallId, cx: &App) {
        self.ringing.retain(|(c, _)| *c != call);
        self.notices.dismiss(|a| *a == About::Call(call), cx);
    }

    /// Tell this in the window.
    pub fn miss(&mut self, e: Event) {
        if matches!(
            &e,
            Event::FileScan {
                scan: Scan::Started,
                ..
            }
        ) {
            return;
        }
        // where files were asked for one by one, nothing says it either
        if !matches!(&e, Event::FileSaved { id, .. } if !self.saving.contains_key(id)) {
            hold(&mut self.missed, e);
        }
    }

    pub fn unread(&self) -> u32 {
        self.unread.values().sum()
    }
}

fn to_read<'a>(
    contacts: impl Iterator<Item = &'a ContactView>,
    groups: impl Iterator<Item = &'a GroupView>,
) -> HashMap<ConvId, u32> {
    contacts
        .map(|c| (ConvId::Direct(c.id), c.to_read()))
        .chain(groups.map(|g| (ConvId::Group(g.id), g.to_read())))
        .collect()
}

impl HearthApp {
    /// The window is closed: what must be kept.
    pub(super) fn leave(&mut self, cx: &mut Context<Self>) -> (ClientHandle, Kept) {
        self._pumps.clear();
        self.talk(Held::Here, false); // its release would go unseen
        // the text of a message being changed is not a draft
        if !matches!(self.composing, Some(Composing::Edit(_))) {
            self.keep_draft(cx);
        }
        let contacts = self.contacts.values();
        let groups = self.groups.values();
        let kept = Kept {
            notices: std::mem::take(&mut self.notices),
            ringing: std::mem::take(&mut self.incoming),
            names: contacts.clone().map(|c| (c.id, c.name.clone())).collect(),
            unread: to_read(contacts, groups),
            muted: self.call.as_ref().map(|c| c.muted),
            talk_key: self.hotkey.take().map(|(key, _)| key),
            missed: std::mem::take(&mut self.lock.held),
            saving: std::mem::take(&mut self.saving),
            system_still: self.system_still,
            open: self.current.map(|c| (c, self.channel.take())),
            drafts: std::mem::take(&mut self.drafts),
            collapsed: std::mem::take(&mut self.collapsed),
            receives: self.receives(),
        };
        (self.client.clone(), kept)
    }

    /// Go on from what was kept; the core then tells everything again.
    pub(crate) fn resume(&mut self, mut kept: Kept, cx: &mut Context<Self>) {
        self.notices = std::mem::take(&mut kept.notices);
        self.drafts = std::mem::take(&mut kept.drafts);
        self.collapsed = std::mem::take(&mut kept.collapsed);
        // told already
        self.incoming = std::mem::take(&mut kept.ringing);
        if let Some(key) = kept.talk_key.take() {
            self.hear_talk_key(key, cx);
        }
        self.saving = std::mem::take(&mut kept.saving);
        self.system_still = kept.system_still;
        self.kept = Some(kept);
        self.client.send(Command::Watch(true));
    }

    /// Whether things still reach this device. Nothing does once it was
    /// removed.
    pub(super) fn receives(&self) -> bool {
        self.is_set_up() && !self.removed
    }

    /// What happened meanwhile and was only to be told in a window.
    pub(super) fn tell_missed(
        &mut self,
        kept: Option<Kept>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for e in kept.into_iter().flat_map(|k| k.missed) {
            self.on_event(e, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_window_would_have_said_waits_for_it() {
        let mut kept = Kept::default();
        let (conv, id) = (ConvId::Direct([1; 32]), Default::default());
        let saved = || Event::FileSaved { conv, id };
        kept.miss(saved());
        assert!(kept.missed.is_empty());
        kept.saving.insert(id, "a".into());
        kept.miss(saved());
        kept.miss(Event::Error("b".to_string().into()));
        assert_eq!(kept.missed.len(), 2);
    }
}
