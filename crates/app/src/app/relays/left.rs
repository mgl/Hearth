//! What outlives the window (desktop), for all the relays: closing it leaves
//! this behind, and the next one starts from it.

use super::lock::{Idle, locks_after};
use super::*;
use crate::tray;
use gpui::WindowBounds;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct Left {
    pub bounds: Option<WindowBounds>,
    /// The user was not told yet that the app goes on without its window.
    pub unexplained: bool,
    pub together: Together,
    /// The profiles, in their order.
    pub spaces: Vec<(String, Was)>,
    pub current: usize,
    /// Links to follow, once they can be.
    pub links: Vec<(Link, bool)>,
    /// The user asked to uninstall: the window says the rest.
    pub uninstalls: bool,
    /// The passphrase is asked for again.
    pub locked: bool,
    pub(super) idle: Idle,
}

/// Where a profile was.
pub(crate) enum Was {
    Open(ClientHandle, Box<Kept>),
    /// It waits for its passphrase, or could not be opened: what it starts
    /// with once it is, and the passphrase of the backup it took.
    Closed {
        first: Vec<Command>,
        restored: Option<String>,
    },
}

impl Left {
    /// What the profiles opened without a window leave to it.
    pub fn started(together: Together, spaces: Vec<(String, Was)>) -> Self {
        let mut idle = Idle::default();
        idle.used();
        Self {
            together,
            spaces,
            idle,
            ..Self::default()
        }
    }

    /// Whether the app has a use without its window, and nothing to ask in
    /// it.
    pub fn goes_on(&self) -> bool {
        let settings = self.together.settings();
        settings.is_some_and(|s| s.background != Some(false))
            && self.open().count() == self.spaces.len()
            && self.open().any(|(_, kept)| kept.receives)
    }

    pub fn clients(&self) -> Vec<(String, Option<ClientHandle>)> {
        let client = |was: &Was| match was {
            Was::Open(client, _) => Some(client.clone()),
            Was::Closed { .. } => None,
        };
        let spaces = self.spaces.iter();
        spaces.map(|(p, was)| (p.clone(), client(was))).collect()
    }

    pub fn open(&self) -> impl Iterator<Item = (&ClientHandle, &Kept)> {
        self.spaces.iter().filter_map(|(_, was)| match was {
            Was::Open(client, kept) => Some((client, &**kept)),
            Was::Closed { .. } => None,
        })
    }

    /// The relay at that place, if its profile is open.
    pub fn at(&mut self, i: usize) -> Option<(&ClientHandle, &mut Kept)> {
        match &mut self.spaces.get_mut(i)?.1 {
            Was::Open(client, kept) => Some((client, kept)),
            Was::Closed { .. } => None,
        }
    }

    pub fn place(&self, profile: &str) -> Option<usize> {
        self.spaces.iter().position(|(p, _)| p == profile)
    }

    /// Another profile took the place of this one: it is to be opened.
    pub fn restored(&mut self, i: usize) {
        if self.spaces.len() == 1 {
            self.together.start_over();
        }
        let (first, restored) = (Vec::new(), None);
        self.spaces[i].1 = Was::Closed { first, restored };
    }

    /// Whose microphone is in use.
    pub fn calling(&self) -> Option<&ClientHandle> {
        let mut open = self.open();
        open.find_map(|(client, kept)| kept.muted.map(|_| client))
    }

    /// Lock if it is time, or say how long is left.
    pub fn idle(&mut self, now: u64) -> Option<Duration> {
        let after = locks_after(&self.together).filter(|_| !self.locked)?;
        let left = self.idle.left(after, self.calling().is_some(), now);
        if left.is_none() {
            self.locked = true;
            for (client, _) in self.open() {
                client.send(Command::Lock);
            }
        }
        left
    }

    pub fn tray(&self) -> tray::Shown {
        tray::Shown {
            unread: self.open().map(|(_, kept)| kept.unread()).sum(),
            muted: self.open().find_map(|(_, kept)| kept.muted),
        }
    }
}

impl Relays {
    /// Whether something goes on that only a window sees to the end: profiles
    /// that open, or come back from a backup.
    fn is_busy(&self, cx: &App) -> bool {
        let opens = |s: &Space| {
            let boot = s.boot.read(cx);
            boot.is_busy() || boot.app().is_some_and(|a| !a.read(cx).start.ready)
        };
        let listing = self.spaces.is_empty() && self.failed.is_none();
        listing || self.restoring.is_some() || self.spaces.iter().any(opens)
    }

    fn goes_on(&self, cx: &App) -> bool {
        let settings = self.opener.together.settings();
        settings.is_some_and(|s| s.background != Some(false))
            && self.apps(cx).iter().any(|a| a.read(cx).receives())
    }

    /// The user closes the window. Returns whether it may close now, or else
    /// closes it as soon as it can.
    pub(crate) fn may_close(&mut self, cx: &App) -> bool {
        self.closing = self.is_busy(cx);
        !self.closing
    }

    /// Close the window that waited for this.
    pub(super) fn close_when_done(&mut self, window: &mut Window, cx: &App) {
        if self.closing && !self.is_busy(cx) {
            window.remove_window();
        }
    }

    /// The window is closed: what must be kept, or nothing if the app is to
    /// quit.
    pub(crate) fn leave(&mut self, cx: &mut App) -> Option<Left> {
        if !self.goes_on(cx) {
            return None;
        }
        self._heard = Vec::new();
        let settings = self.opener.together.settings();
        let locked = self.locked(cx);
        let spaces = std::mem::take(&mut self.spaces).into_iter();
        let spaces = spaces.map(|s| {
            let was = match s.app(cx).cloned() {
                Some(app) => {
                    let (client, kept) = app.update(cx, |app, cx| app.leave(cx));
                    Was::Open(client, Box::new(kept))
                }
                None => s.boot.update(cx, |boot, _| boot.leave()),
            };
            (s.profile, was)
        });
        Some(Left {
            // a video may have taken the whole screen
            bounds: self.bounds.map(|b| match b {
                WindowBounds::Fullscreen(b) => WindowBounds::Windowed(b),
                b => b,
            }),
            unexplained: settings.is_some_and(|s| s.background.is_none()),
            together: self.opener.together.clone(),
            spaces: spaces.collect(),
            current: self.current,
            links: std::mem::take(&mut self.links),
            uninstalls: std::mem::take(&mut self.uninstalls),
            locked,
            idle: std::mem::take(&mut self.idle),
        })
    }

    /// The relays in a window opened after another one was closed, as they
    /// were left.
    pub(crate) fn again(
        launch: crate::Launch,
        left: Left,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = Self::empty(launch, left.together.clone(), window, cx);
        // once the window has its content, where dialogs and notices go
        cx.defer_in(window, |this, window, cx| this.resume(left, window, cx));
        this
    }

    fn resume(&mut self, left: Left, window: &mut Window, cx: &mut Context<Self>) {
        for (profile, was) in left.spaces {
            let (name, opener) = (profile.clone(), self.opener.clone());
            let boot = cx.new(|cx| Boot::again(name, opener, was, window, cx));
            self.add_space(profile, boot, window, cx);
        }
        self.links.extend(left.links);
        self.uninstalls |= left.uninstalls;
        self.show(left.current, false, window, cx);
        if left.locked {
            self.lock(window, cx);
        } else {
            crate::updates::remind(window, cx);
        }
    }

    /// Whether to look for a new version, and through which proxy. Not before
    /// the first settings are saved: they say if it may.
    pub(crate) fn may_update(&self, cx: &App) -> Option<ProxySettings> {
        let set_up = |a: &Entity<ClosApp>| a.read(cx).is_set_up();
        let settings = self.opener.together.settings()?;
        (settings.updates && self.apps(cx).iter().any(set_up)).then_some(settings.proxy)
    }

    pub(crate) fn clients(&self, cx: &App) -> Vec<(String, Option<ClientHandle>)> {
        let client = |s: &Space| {
            let app = s.app(cx)?.read(cx);
            app.start.ready.then(|| app.client.clone())
        };
        let spaces = self.spaces.iter();
        spaces.map(|s| (s.profile.clone(), client(s))).collect()
    }

    pub(crate) fn calling(&self, cx: &App) -> Option<ClientHandle> {
        let (_, app) = self.in_call(cx)?;
        Some(app.read(cx).client.clone())
    }

    /// Have the icon near the clock say what the window does.
    pub(super) fn show_tray(&self, cx: &mut App) {
        let shown = self.goes_on(cx).then(|| {
            let call = self.in_call(cx);
            tray::Shown {
                unread: self.unread,
                muted: call.and_then(|(_, a)| Some(a.read(cx).call.as_ref()?.muted)),
            }
        });
        crate::background::show_tray(shown, cx);
    }
}
