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

impl HearthApp {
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
        self.show_badge(window);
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
            Event::Levels(_) if self.on_stage().is_empty() => Shown::Sidebar,
            Event::CallQuality(_) => Shown::Sidebar,
            Event::Transfer { .. } | Event::Playing(_) | Event::Recording(_) => Shown::Main,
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
                    ConnState::Connected { .. } => self.trouble = None,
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
            }
            Event::Relay(r) => self.relay = Some(r),
            Event::Passphrase(on) => {
                self.passphrase = on;
                self.count_idle(window, cx);
                tracing::debug!("ui: passphrase {}", if on { "set" } else { "removed" });
                window.push_notification(
                    Notification::success(if on {
                        t!("Passphrase set: Hearth asks for it at each start.")
                    } else {
                        t!("Passphrase removed.")
                    }),
                    cx,
                );
            }
            Event::Backup(data) => {
                let mime = "application/octet-stream";
                self.write_file("hearth-backup.hearth", mime, Arc::new(data), window, cx);
            }
            Event::OwnDevices(d) => self.own_devices = d,
            Event::Linking(step) => self.linking_changed(step),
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
                #[cfg(not(target_arch = "wasm32"))]
                cx.emit(Restored);
                #[cfg(target_arch = "wasm32")]
                crate::web::reload();
            }

            Event::Contact(c) => self.on_contact(c, window, cx),
            Event::ContactRemoved(id) => {
                self.contacts.remove(&id);
                self.forget_conversation(ConvId::Direct(id), window, cx);
            }
            Event::Group(g) => self.on_group(g, window, cx),
            Event::GroupRemoved(g) => {
                self.groups.remove(&g);
                self.forget_conversation(ConvId::Group(g), window, cx);
            }
            Event::Blocked(ids) => self.blocked = ids.into_iter().collect(),

            Event::Message(m) => self.on_message(m, window, cx),
            Event::MessageStatus { conv, id, status } => {
                self.update_message(conv, id, |m| m.status = status)
            }
            Event::MessageChanged(m) => self.update_message(m.conv, m.id, |old| *old = m.clone()),
            Event::MessageDeleted { conv, id } => self.remove_message(conv, id, window, cx),
            Event::Found { text, messages } => self.on_found(&text, messages, cx),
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
            Event::Levels(l) => self.levels.extend(l),

            Event::Alert(a) => {
                let seen = window.is_window_active()
                    && self.reads()
                    && self.current == Some(a.conv)
                    && (a.channel.is_none() || a.channel == self.channel);
                if !seen {
                    self.client.send(Command::MessageSound);
                }
                if !window.is_window_active() {
                    let about = About::Conv(a.conv, a.channel);
                    self.notify(about, say(&a.title), say(&a.body), Vec::new(), cx);
                }
            }
            Event::AlertSettings(a) => self.alerts = a,
            Event::Status(s) => self.saying = s,
            Event::Sharing(s) => self.sharing = s,
            Event::Privacy(p) => self.privacy = p,
            Event::TurnedAway(n) => self.turned_away = n,
            Event::Lock(state) => self.lock_changed(state, window, cx),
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
            Event::Screens(list) => self.screens = Some(list),

            Event::Transfer {
                id, done, total, ..
            } => {
                if !matches!(self.files.get(&id), Some(FileSlot::Ready { .. })) {
                    self.files.insert(id, FileSlot::Transfer { done, total });
                    self.remeasure(id);
                }
            }
            Event::File { conv, id, data } => self.on_file(conv, id, data, window, cx),
            Event::MaxFile(max) => self.max_file = Some(max),
            Event::KeepsMessages(secs) => self.keep_messages = Some(secs),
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
            Event::FileFailed { id, reason, .. } => {
                self.saving.remove(&id);
                if self.save_when_ready.remove(&id) {
                    window.push_notification(Notification::error(say(&reason)), cx);
                }
                self.files.insert(id, FileSlot::Failed(reason));
                self.remeasure(id);
            }
            Event::Recording(r) => {
                if self.recording.is_none() && r.is_some() {
                    tracing::debug!("ui: recording");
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
                self.playing = p;
            }

            // what they say is not for whoever passes by
            e @ (Event::Notice(_) | Event::Error(_)) if self.lock.on() => self.lock.hold(e),
            Event::Notice(s) => window.push_notification(Notification::info(say(&s)), cx),
            Event::Error(s) => window.push_notification(Notification::error(say(&s)), cx),
        }
    }

    /// The whole state, once the profile is open.
    fn on_ready(&mut self, s: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        self.display_name = s.display_name;
        self.contacts = s.contacts.into_iter().map(|c| (c.id, c)).collect();
        self.groups = s.groups.into_iter().map(|g| (g.id, g)).collect();
        self.blocked = s.blocked.into_iter().collect();
        self.history = s.history.into_iter().collect();
        for h in self.history.values_mut() {
            h.sort_by_key(|m| m.ts);
        }
        self.fold_groups();
        // reopen the most recently active conversation
        let latest = self
            .history
            .iter()
            .filter_map(|(c, h)| h.last().map(|m| (m.ts, *c, m.channel.clone())))
            .max_by_key(|(ts, _, _)| *ts);
        if let Some((_, conv, channel)) = latest {
            self.show(Some(conv), channel, window, cx);
        }
        self.voice = s.voice;
        self.push_to_talk = s.push_to_talk;
        self.faces.set_me(s.picture);
        self.contacts.values().for_each(|c| self.faces.contact(c));
        self.groups.values().for_each(|g| self.faces.group(g));
        self.devices = s.devices;
        self.proxy = s.proxy;
        self.alerts = s.alerts;
        self.preferences = s.preferences;
        self.apply_preferences(window, cx);
        self.picker_settings = s.picker;
        self.saying = s.status;
        self.sharing = s.sharing;
        self.privacy = s.privacy;
        self.turned_away = s.turned_away;
        self.volumes = s.volumes.into_iter().collect();
        self.relay = s.relay;
        self.passphrase = s.passphrase;
        self.lock.after = s.auto_lock;
        self.count_idle(window, cx);
        self.own_devices = s.own_devices;
        self.removed = s.removed;
        self.updates = s.updates;
        self.graphics_card = s.graphics_card;
        self.screen_sound = s.screen_sound;
        crate::theme::saved(s.appearance, window, cx);
        if crate::i18n::saved(s.language) {
            self.language_changed(window, cx);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.look_for_updates(window, cx);
        if !self.is_set_up() {
            self.open_setup(window, cx);
        }
        tracing::debug!("ui: ready");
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
            && !g.channels.contains(ch)
        {
            let first = g.channels.first().cloned();
            self.show(self.current, first, window, cx);
        }
        let taken = g.accepted && self.is_request(conv);
        self.faces.group(&g);
        self.groups.insert(g.id, g);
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
            self.arrived = Some(m.id);
            self.list.splice(n..n, 1);
            if m.outgoing {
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
            self.lock.used();
        }
        let error = |c: &Option<CallView>| c.as_ref().and_then(|c| c.audio_error.clone());
        if let Some(e) = error(&c).filter(|e| error(&self.call).as_ref() != Some(e)) {
            let e = t!("Audio unavailable: %{error}", error = e);
            window.push_notification(Notification::error(e), cx);
        }
        self.set_call(c, window);
        self.listen_to_talk_key(cx);
    }
}
