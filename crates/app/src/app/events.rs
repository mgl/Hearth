//! What the client core tells: every event changes the view here.

use super::*;
use crate::i18n::say;

/// Where an event shows.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Sidebar,
    Main,
    Everywhere,
}

impl ClosApp {
    /// Apply everything pending, then draw what it changed.
    pub(super) fn on_events(
        &mut self,
        events: Vec<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.shown(&events);
        for e in events {
            self.on_event(e, window, cx);
        }
        match shown {
            Shown::Sidebar => self.panes.draw_sidebar(cx),
            Shown::Main => self.panes.draw_main(cx),
            Shown::Everywhere => cx.notify(),
        }
    }

    /// Those that come many times a second change little of the window.
    fn shown(&self, events: &[Event]) -> Shown {
        let of = |e: &Event| match e {
            // who speaks shows around their video too
            // the settings are in neither
            Event::Levels(_) if self.trial.is_some() => Shown::Everywhere,
            Event::Levels(_) if self.on_stage().is_empty() => Shown::Sidebar,
            Event::CallQuality(_) => Shown::Sidebar,
            Event::Typing { .. } => Shown::Everywhere,
            Event::Transfer { .. }
            | Event::Playing(_)
            | Event::Recording(_)
            | Event::GroupProgress(..)
            | Event::Preparing(_) => Shown::Main,
            _ => Shown::Everywhere,
        };
        let mut shown = events.iter().map(of);
        let first = shown.next().unwrap_or(Shown::Everywhere);
        match shown.all(|s| s == first) {
            true => first,
            false => Shown::Everywhere,
        }
    }

    pub(super) fn on_event(&mut self, e: Event, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            Event::Ready(s) => self.on_ready(*s, window, cx),
            Event::Connection(c) => {
                match &c {
                    ConnState::Connected { .. } => {
                        if !matches!(self.conn, ConnState::Connected { .. }) {
                            tracing::debug!("ui: online");
                        }
                        self.trouble = None;
                    }
                    ConnState::Offline { reason, .. } => self.trouble = Some(reason.into()),
                    ConnState::Connecting { .. } => {}
                }
                self.conn = c;
            }
            Event::Profile {
                display_name,
                picture,
            } => {
                self.display_name = display_name;
                self.faces.set_me(picture);
                self.name_known_at_door(window, cx);
            }
            Event::Relay(r) => self.relay = Some(r),
            Event::RelayNames(n) => self.relay_names = n,
            Event::Door(d) => self.door_changed(d, window, cx),
            Event::Members(all) => self.members = all,
            Event::Passphrase(on) => {
                self.passphrase = on;
                cx.emit(Asked::LockChanged);
                if !self.start.shown {
                    return; // the one on screen says it for all
                }
                self.dialog_done(window, cx);
                tracing::debug!("ui: passphrase {}", if on { "set" } else { "removed" });
                window.push_notification(
                    Notification::success(if on {
                        t!("Passphrase set: Clos asks for it at each start.")
                    } else {
                        t!("Passphrase removed.")
                    }),
                    cx,
                );
            }
            Event::Backup(data) => {
                cx.emit(Asked::BackedUp(data));
            }
            #[cfg(not(target_arch = "wasm32"))]
            Event::DailyBackup(part) => crate::daily::part(&self.start.profile, part, cx),
            #[cfg(target_arch = "wasm32")]
            Event::DailyBackup(_) => {}
            Event::OwnDevices(d) => self.own_devices = d,
            Event::Linking(step) => self.linking_changed(step),
            Event::Copied { done, total } => self.on_copied(Some((done, total))),
            Event::Removed => {
                self.removed = true;
                window.push_notification(
                    Notification::warning(t!(
                        "Your main device removed this one: it stays offline."
                    )),
                    cx,
                );
            }
            Event::Restored => {
                self.close_modal(window, cx);
                cx.emit(Asked::Restored);
            }
            Event::NotRestored { here } => cx.emit(Asked::NotRestored { here }),

            Event::Contact(c) => self.on_contact(c, window, cx),
            Event::ContactRemoved(id) => {
                self.contacts.remove(&id);
                self.forget_conversation(ConvId::Direct(id), window, cx);
            }
            Event::Group(g) => self.on_group(g, window, cx),
            Event::GroupRemoved(g) => {
                self.groups.remove(&g);
                self.on_group_progress(g, None);
                self.forget_conversation(ConvId::Group(g), window, cx);
            }
            Event::GroupProgress(g, progress) => self.on_group_progress(g, progress),
            Event::Preparing(files) => self.on_preparing(files, cx),
            Event::Blocked(ids) => self.blocked = ids.into_iter().collect(),

            Event::Message(m) => self.on_message(m, window, cx),
            Event::Answered {
                conv,
                bot,
                on,
                answer,
                ..
            } => self.on_answered((conv, bot), on, answer, window, cx),
            Event::Acted { .. } => {} // for bots
            Event::MessageStatus { conv, id, status } => {
                self.update_message(conv, id, |m| m.status = status);
                // its picture can show now, if it could not while it left
                let left = matches!(self.files.get(&id), Some(FileSlot::Transfer { .. }));
                if left && status == MessageStatus::Sent {
                    self.files.remove(&id);
                }
            }
            Event::MessageChanged(m) => {
                self.acts.changed(m.id);
                self.update_message(m.conv, m.id, |old| *old = m.clone())
            }
            Event::MessageDeleted { conv, id } => self.remove_message(conv, id, window, cx),
            Event::Found { query, messages } => self.on_found(&query, messages, cx),
            Event::History { conv, messages } => self.on_history(conv, messages, cx),
            Event::HistoryCleared(conv) => self.on_history_cleared(conv, window, cx),

            Event::IncomingCall { call, from } => {
                if !self.incoming.iter().any(|(c, _)| *c == call) {
                    self.incoming.push((call, from));
                    self.notify_call(call, &from, window, cx);
                }
            }
            Event::IncomingCallCancelled { call } => self.call_answered(call, cx),
            Event::Call(c) => self.on_call(c, window, cx),
            Event::CallQuality(q) => self.quality = Some(q),
            Event::Levels(levels) => {
                for (who, level) in levels {
                    let shown = self.levels.entry(who).or_default();
                    // it falls slowly: a voice has silences between its words
                    *shown = level.max(*shown * 0.75);
                }
            }
            Event::Trial(trial) => {
                tracing::debug!("ui: microphone trial {trial:?}");
                self.trial = trial;
                if self.call.is_none() {
                    self.levels.clear();
                }
            }

            Event::Alert(a) => {
                let seen = window.is_window_active()
                    && self.reads()
                    && self.current == Some(a.conv)
                    && (a.channel.is_none() || a.channel == self.channel);
                if !seen && !a.quiet {
                    self.client.send(Command::MessageSound);
                }
                if !window.is_window_active() {
                    let about = About::Conv(a.conv, a.channel);
                    self.notices.show(about, say(&a.title), say(&a.body), cx);
                }
            }
            Event::AlertSettings(a) => self.alerts = a,
            Event::Status(s) => self.saying = s,
            Event::Sharing(s) => self.sharing = s,
            Event::Privacy(p) => self.privacy = p,
            Event::TurnedAway(n) => {
                self.turned_away = n;
                if let Some(s) = &mut self.settings {
                    s.turned_away = s.turned_away.max(n);
                }
            }
            Event::Lock(state) => self.lock_changed(state, window, cx),
            Event::Receipts(on) => self.receipts = on,
            Event::SharesTyping(on) => self.shares_typing = on,
            Event::Typing { conv, channel, who } => self.on_typing(conv, channel, who),
            Event::Presence { id, presence } => {
                tracing::debug!("ui: presence {presence:?}");
                self.online.insert(id, presence);
            }
            Event::VoiceSettings(v) => self.voice = v,
            Event::PushToTalk(t) => {
                self.push_to_talk = t;
                self.listen_to_talk_key(cx);
            }
            Event::DeviceChoice(d) => self.devices = d,
            Event::AudioDevices { inputs, outputs } => {
                self.on_sound_devices(inputs, outputs, window, cx)
            }
            Event::Cameras(list) => self.on_cameras(list, window, cx),
            Event::Screens(list) => self.on_screens(list, window, cx),
            Event::ScreenPreview { id, picture } => self.on_screen_preview(id, picture, window, cx),

            Event::Transfer {
                id, done, total, ..
            } => {
                if !matches!(self.files.get(&id), Some(FileSlot::Ready { .. })) {
                    self.transfer(id, done, total, cx);
                    self.remeasure(id);
                }
            }
            Event::File { conv, id, data } => self.on_file(conv, id, data, window, cx),
            Event::MaxFile(max) => self.max_file = Some(max),
            Event::KeepsMessages(secs) => self.keep_messages = Some(secs),
            Event::RelayHealth(h) => self.relay_does(h),
            Event::KeepsFiles(secs) => self.keep_files = Some(secs),
            Event::Away { from, to } => self.tell_away(from, to, window, cx),
            Event::FileSaved { id, .. } => {
                tracing::debug!("ui: file saved");
                if let Some(to) = self.saving.remove(&id) {
                    let to = t!("Saved as %{file}", file = to.display());
                    window.push_notification(Notification::success(to), cx);
                }
                if !matches!(self.files.get(&id), Some(FileSlot::Ready { .. })) {
                    self.files.insert(id, FileSlot::Saved);
                }
                self.remeasure(id);
            }
            Event::FileScan { conv, id, scan } => self.on_scan(conv, id, scan, window, cx),
            Event::FileFailed { id, reason, .. } => {
                self.scans.remove(&id);
                if let Some((of, lookup)) = &mut self.lookup
                    && *of == id
                {
                    *lookup = Lookup::Failed;
                }
                self.saving.remove(&id);
                if self.save_when_ready.remove(&id) {
                    window.push_notification(Notification::error(say(&reason)), cx);
                }
                self.to_play.take_if(|play| *play == id);
                self.forget_file(&id, cx);
                self.asked.remove(&id);
                self.files.insert(id, FileSlot::Failed(reason));
                self.remeasure(id);
            }
            Event::Recording(r) => {
                if self.recording.is_none() && r.is_some() {
                    tracing::debug!("ui: recording");
                }
                if r.is_some() {
                    self.pause_media(cx);
                }
                self.recording = r;
            }
            Event::Playing(p) => {
                // (the end-to-end test waits for this)
                if let Some(v) = p.filter(|v| v.total_ms > 0)
                    && !self.playing.is_some_and(|o| o.id == v.id && o.total_ms > 0)
                {
                    tracing::debug!("ui: voice message playing, {} ms", v.total_ms);
                }
                if p.is_some() {
                    self.pause_media(cx);
                }
                self.playing = p;
            }

            // what they say is not for whoever passes by
            e @ (Event::Notice(_) | Event::Error(_)) if self.lock.on() => self.lock.hold(e),
            Event::Notice(s) => self.tell(Notification::info(say(&s)), window, cx),
            Event::Error(s) => {
                // (a backup may hold others to restore)
                if !matches!(self.modal, Some(Modal::Restore { .. })) {
                    self.dialog_failed(cx);
                }
                self.tell(Notification::error(say(&s)), window, cx)
            }
            #[cfg(target_arch = "wasm32")]
            Event::WakeKey(key) => self.wake_key(key, window, cx),
            #[cfg(target_arch = "wasm32")]
            Event::NoWaking => self.not_woken(window, cx),
            // a computer that is on keeps its connection
            #[cfg(not(target_arch = "wasm32"))]
            Event::WakeKey(_) | Event::NoWaking => {}
        }
    }

    /// Show what the core says, with the name of the relay unless it is the
    /// one on screen.
    pub(super) fn tell(&self, said: Notification, window: &mut Window, cx: &mut App) {
        let said = match self.start.shown {
            true => said,
            false => said.title(self.relay_title()),
        };
        window.push_notification(said, cx);
    }

    /// The whole state, once the profile is open.
    fn on_ready(&mut self, s: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let passphrase = self.start.passphrase.take();
        let settings = self.client.settle(&s, passphrase);
        self.display_name = s.display_name;
        self.relay_names = s.relay_names;
        self.contacts = s.contacts.into_iter().map(|c| (c.id, c)).collect();
        self.groups = s.groups.into_iter().map(|g| (g.id, g)).collect();
        self.blocked = s.blocked.into_iter().collect();
        self.history = s.history.into_iter().collect();
        for h in self.history.values_mut() {
            h.sort_by_key(|m| m.ts);
        }
        self.fold_groups();
        // the conversation of the window before this one, or the most recently
        // active
        #[cfg(not(target_arch = "wasm32"))]
        let kept = self.kept.take();
        #[cfg(not(target_arch = "wasm32"))]
        let left = kept.as_ref().and_then(|k| k.open.clone());
        #[cfg(target_arch = "wasm32")]
        let left = None;
        // those of a window closed since are the latest
        for (place, text) in s.drafts {
            self.drafts.entry(place).or_insert(text.into());
        }
        let left = left.filter(|(conv, channel)| self.has_conv(conv, channel));
        let latest = self
            .history
            .iter()
            .filter_map(|(c, h)| h.last().map(|m| (m.ts, *c, m.channel.clone())))
            .max_by_key(|(ts, _, _)| *ts)
            .map(|(_, conv, channel)| (conv, channel));
        if let Some((conv, channel)) = left.or(latest) {
            self.show(Some(conv), channel, window, cx);
        }
        self.faces.set_me(s.picture);
        self.contacts.values().for_each(|c| self.faces.contact(c));
        self.groups.values().for_each(|g| self.faces.group(g));
        self.saying = s.status;
        self.sharing = s.sharing;
        self.privacy = s.privacy;
        self.turned_away = s.turned_away;
        self.receipts = s.receipts;
        self.shares_typing = s.typing;
        self.volumes = s.volumes.into_iter().collect();
        self.relay = s.relay;
        self.passphrase = s.passphrase;
        self.own_devices = s.own_devices;
        self.removed = s.removed;
        crate::theme::saved(settings.appearance, window, cx);
        crate::i18n::saved(settings.language.clone());
        self.use_settings(settings, window, cx);
        self.start.ready = true;
        self.door_changed(s.door, window, cx);
        self.ask_name(window, cx);
        #[cfg(target_arch = "wasm32")]
        if self.is_set_up() {
            crate::web::keep_profile();
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.tell_missed(kept, window, cx);
        if self.start.shown {
            self.keep_locked(window, cx);
        }
        cx.emit(Asked::Ready);
        tracing::debug!("ui: ready");
    }

    /// The settings of all the relays, which may have changed while another
    /// one was on screen.
    fn use_settings(
        &mut self,
        s: clos_client::Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.voice = s.voice;
        self.push_to_talk = s.push_to_talk;
        self.devices = s.devices;
        self.proxy = s.proxy;
        self.alerts = s.alerts;
        self.preferences = s.preferences;
        self.picker_settings = s.picker;
        self.updates = s.updates;
        self.lock.after = s.auto_lock;
        self.background = s.background;
        self.loudness = s.loudness;
        self.graphics_card = s.graphics_card;
        self.screen_sound = s.screen_sound;
        self.link_previews = s.link_previews;
        self.file_scan = s.file_scan;
        self.apply_preferences(window, cx);
        self.language_changed(window, cx);
    }

    /// The first questions, if they are not answered yet.
    fn ask_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let known = self.start.given || !self.start.ready;
        if self.start.shown && !known && !self.is_set_up() {
            self.open_setup(None, window, cx);
        }
    }

    /// This relay takes the place of another on screen, with its
    /// conversations first where there is room for one thing.
    pub(crate) fn come(&mut self, listing: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.start.shown = true;
        if let Some(s) = self.client.together().settings() {
            self.use_settings(s, window, cx);
        }
        let some = !self.contacts.is_empty() || !self.groups.is_empty();
        self.listing = listing && self.narrow && some;
        match self.current {
            Some(conv) if !self.narrow && !self.is_request(conv) => {
                self.composer.update(cx, |s, cx| s.focus(window, cx))
            }
            _ => window.focus(&self.focus, cx),
        }
        self.look(window, cx);
        self.ask_name(window, cx);
        cx.notify();
    }

    /// Another relay takes its place: it goes on without being seen.
    pub(crate) fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(window, cx);
        self.talk(Held::Here, false);
        (self.picking, self.hovered, self.handled) = (None, None, None);
        self.start.shown = false;
    }

    fn on_contact(&mut self, c: ContactView, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current == Some(ConvId::Direct(c.id));
        let old = self.contacts.get(&c.id);
        let changed = old.is_none_or(|old| old.name != c.name || old.accepted != c.accepted);
        self.faces.contact(&c);
        self.contacts.insert(c.id, c);
        if current && changed {
            // refresh the composer: shown once they are accepted, with their
            // name in its placeholder
            self.show(self.current, self.channel.clone(), window, cx);
        }
    }

    fn on_group(&mut self, g: GroupView, window: &mut Window, cx: &mut Context<Self>) {
        let conv = ConvId::Group(g.id);
        let current = self.current == Some(conv);
        if current
            && let Some(ch) = &self.channel
            && g.channel(ch).is_none()
        {
            let first = g.first_channel();
            self.show(self.current, first, window, cx);
        }
        let taken = g.accepted && self.is_request(conv);
        self.faces.group(&g);
        let (ours, first) = (g.by == self.me, g.first_channel());
        let new = self.groups.insert(g.id, g).is_none();
        if new && ours && std::mem::take(&mut self.waits.creates) {
            self.select(Some(conv), first, window, cx);
        }
        if taken && current {
            self.show(self.current, self.channel.clone(), window, cx);
        }
    }

    fn forget_conversation(&mut self, conv: ConvId, window: &mut Window, cx: &mut Context<Self>) {
        self.history.remove(&conv);
        if self.current == Some(conv) {
            self.show(None, None, window, cx);
        }
    }

    fn on_message(&mut self, m: MessageView, window: &mut Window, cx: &mut Context<Self>) {
        let is_current =
            self.current == Some(m.conv) && (m.channel.is_none() || m.channel == self.channel);
        if !m.outgoing && m.attachment.as_ref().is_some_and(|a| a.is_voice()) {
            tracing::debug!("ui: voice message received");
        }
        if is_current {
            let n = self.visible.len();
            self.visible.push(m.clone());
            self.list.splice(n..n, 1);
            if m.outgoing {
                self.draw_once_slow(cx);
                self.list.scroll_to_end();
            } else {
                self.mark_read(window, cx);
            }
        }
        self.history.entry(m.conv).or_default().push(m);
    }

    /// The call in progress began, changed or ended.
    fn on_call(&mut self, c: Option<CallView>, window: &mut Window, cx: &mut Context<Self>) {
        if c.is_none() {
            self.levels.clear();
            self.quality = None;
            self.talk(Held::Here, false);
        }
        let error = |c: &Option<CallView>| c.as_ref().and_then(|c| c.audio_error.clone());
        if let Some(e) = error(&c).filter(|e| error(&self.call).as_ref() != Some(e)) {
            let e = t!("Audio unavailable: %{error}", error = e);
            window.push_notification(Notification::error(e), cx);
        }
        self.set_call(c, window, cx);
        self.listen_to_talk_key(cx);
    }
}
