//! The app without its window (desktop). Closing it really closes it: its
//! views, and on Linux the connection to the desktop's display and the
//! graphics card, are freed. The client core runs on, and [`Away`] shows
//! what must reach the user: alerts, calls, the icon near the clock. The
//! window opens again as it was left.

use crate::app::{About, Kept, Left, Quit, Relays, Shortcut, ToRead, Was, ring, whose};
use crate::i18n::say;
use crate::tray::{self, Tray};
use crate::{Launch, daily, updates};
use clos_client::*;
use gpui::*;
use gpui_component::Root;
use rust_i18n::t;
use std::time::Duration;

/// What the app is started with.
pub struct Setup {
    pub launch: Launch,
    pub window: fn(&App) -> WindowOptions,
    /// Gives memory that is no longer used back to the system.
    pub trim: fn(),
    /// Start without the window, unless it has something to ask.
    pub hidden: bool,
}

/// Who listens to the clients: the window, or what stands in for it.
enum Shown {
    /// The app starts or quits.
    Nothing,
    Window(Entity<Relays>),
    Away(Entity<Away>),
}

struct Shell {
    setup: Setup,
    window: Option<AnyWindowHandle>,
    /// A window is about to open.
    opening: bool,
    shown: Shown,
    tray: Tray,
    /// Leaves the display after the window; whether it did.
    leaving: Option<Task<bool>>,
}

impl Global for Shell {}

/// Everything of a window is freed by then.
const FREED: Duration = Duration::from_secs(2);

/// Open the window, and look after the app until it quits.
pub fn run(setup: Setup, cx: &mut App) {
    let hidden = setup.hidden;
    cx.set_quit_mode(QuitMode::Explicit);
    let (tray, asked) = Tray::new(cx);
    cx.set_global(Shell {
        setup,
        window: None,
        opening: false,
        shown: Shown::Nothing,
        tray,
        leaving: None,
    });
    cx.on_window_closed(|cx, id| {
        let window = cx.global::<Shell>().window;
        if window.is_some_and(|w| w.window_id() == id) {
            closed(cx);
        }
    })
    .detach();
    // its shortcut, on macOS, works without a window
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.spawn(async move |cx| {
        while let Ok(asked) = asked.recv().await {
            cx.update(|cx| on_tray(asked, cx));
        }
    })
    .detach();
    updates::follow(cx);
    daily::follow(cx);
    match hidden {
        true => cx.spawn(async move |cx| start_away(cx).await).detach(),
        false => open(None, cx),
    }
}

/// Open the profiles without a window, then go on as if it had been closed.
async fn start_away(cx: &mut AsyncApp) {
    let launch = cx.update(|cx| cx.global::<Shell>().setup.launch.clone());
    let together = Together::default();
    let mut spaces = Vec::new();
    // without a list, the window says why
    for profile in launch.profiles.list().await.unwrap_or_default() {
        let was = open_profile(&profile, &launch, &together, cx).await;
        spaces.push((profile, was));
    }
    cx.update(|cx| {
        let left = Left::started(together, spaces);
        if let Some(settings) = left.together.settings() {
            crate::i18n::saved(settings.language);
        }
        if left.spaces.is_empty() {
            return open(None, cx);
        }
        let goes_on = left.goes_on();
        go_away(left, cx);
        if goes_on {
            disconnect(cx);
            free(cx);
        } else {
            open(None, cx);
        }
    });
}

/// A profile that cannot be opened is left to the window, which says why.
async fn open_profile(
    profile: &str,
    launch: &Launch,
    together: &Together,
    cx: &mut AsyncApp,
) -> Was {
    let passphrase = together.passphrase().or_else(|| launch.passphrase.clone());
    let started = cx.update(|cx| (launch.start)(profile, passphrase.clone(), cx));
    if let Ok(client) = started.await {
        let client = client.with(together);
        cx.update(|cx| (launch.on_start.borrow_mut())(profile, &client, cx));
        while let Ok(e) = client.events.recv().await {
            if let Event::Ready(s) = e {
                client.settle(&s, passphrase);
                return Was::Open(client, Box::new(Kept::started(profile, *s)));
            }
        }
    }
    Was::Closed {
        first: Vec::new(),
        restored: None,
    }
}

/// The user closes the window. Returns whether it closes now; it may wait a
/// moment.
fn may_close(cx: &mut App) -> bool {
    match &cx.global::<Shell>().shown {
        Shown::Window(relays) => relays.clone().update(cx, |r, cx| r.may_close(cx)),
        _ => true,
    }
}

/// Close the window, as its button does.
#[cfg(target_os = "linux")]
pub(crate) fn close(window: &mut Window, cx: &mut App) {
    if may_close(cx) {
        window.remove_window();
    }
}

/// Bring the window forward, or open it again as it was left. `token`: what
/// lets it take the focus, on Wayland.
fn open(token: Option<String>, cx: &mut App) {
    let shell = cx.global_mut::<Shell>();
    if let Some(window) = shell.window {
        let _ = window.update(cx, |_, window, _| window.activate_window());
        return;
    }
    if std::mem::replace(&mut shell.opening, true) {
        return;
    }
    cx.spawn(async move |cx| {
        let opened = match connect(token, cx).await {
            Ok(()) => cx.update(open_window).await,
            Err(e) => Err(e),
        };
        cx.update(|cx| {
            let shell = cx.global_mut::<Shell>();
            shell.opening = false;
            match opened {
                Ok(_) => cx.activate(true),
                Err(e) if matches!(shell.shown, Shown::Away(_)) => {
                    tracing::error!("could not open the window: {e:#}");
                    // the desktop it was started in may be gone: a new start
                    // reaches the one there is now, once this leaves the
                    // profile. Not in the middle of a call
                    if calling(cx).is_none() {
                        cx.quit();
                    }
                }
                Err(e) => {
                    tracing::error!("could not open the window: {e:#}");
                    std::process::exit(1);
                }
            }
        });
    })
    .detach();
}

fn open_window(cx: &mut App) -> Task<anyhow::Result<WindowHandle<Root>>> {
    let shell = cx.global::<Shell>();
    let launch = shell.setup.launch.clone();
    let mut options = (shell.setup.window)(cx);
    if let Shown::Away(away) = &cx.global::<Shell>().shown {
        options.window_bounds = away.read(cx).left.bounds.or(options.window_bounds);
    }
    cx.open_window(options, move |window, cx| {
        let shell = cx.global_mut::<Shell>();
        shell.window = Some(window.window_handle());
        let left = match std::mem::replace(&mut shell.shown, Shown::Nothing) {
            Shown::Away(away) => Some(away.update(cx, |away, _| away.ends())),
            _ => None,
        };
        crate::theme::start(launch.theme, window, cx);
        let view = cx.new(|cx| match left {
            Some(left) => Relays::again(launch, left, window, cx),
            None => Relays::new(launch, window, cx),
        });
        cx.global_mut::<Shell>().shown = Shown::Window(view.clone());
        ring::dismiss_all(cx); // it says who calls
        window.on_window_should_close(cx, |_, cx| may_close(cx));
        crate::framed(view, window, cx)
    })
}

/// Reach the display again, if it was left with the window.
async fn connect(token: Option<String>, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let leaving = cx.update(|cx| cx.global_mut::<Shell>().leaving.take());
    let Some(leaving) = leaving else {
        return Ok(());
    };
    if !leaving.await {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let mut display = GraphicalEnvironment::detect();
        display.activation_token = token;
        let connected = cx.update(|cx| cx.request_windowing(WindowingRequest::Windowed(display)));
        if let Err(e) = connected.await {
            // next time, again
            cx.update(|cx| cx.global_mut::<Shell>().leaving = Some(Task::ready(true)));
            return Err(e);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = token;
    Ok(())
}

/// Leave the display: its connection, and what the graphics card holds for
/// us. Only Linux can.
fn disconnect(cx: &mut App) {
    if cfg!(target_os = "linux") {
        let left = cx.request_windowing(WindowingRequest::Headless);
        let leaving = cx.spawn(async move |_| {
            let left = left.await;
            if let Err(e) = &left {
                tracing::debug!("still on the display: {e:#}");
            }
            left.is_ok()
        });
        cx.global_mut::<Shell>().leaving = Some(leaving);
    }
}

/// The window was closed.
fn closed(cx: &mut App) {
    let shell = cx.global_mut::<Shell>();
    shell.window = None;
    // those of the videos: what they show goes with it
    for window in cx.windows() {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
    let shell = cx.global_mut::<Shell>();
    let left = match std::mem::replace(&mut shell.shown, Shown::Nothing) {
        Shown::Window(relays) => relays.update(cx, |relays, cx| relays.leave(cx)),
        _ => None,
    };
    let Some(left) = left else {
        return cx.quit();
    };
    go_away(left, cx);
    disconnect(cx);
    free(cx);
}

/// No window shows what goes on.
fn go_away(left: Left, cx: &mut App) {
    let away = cx.new(|cx| Away::new(left, cx));
    cx.global_mut::<Shell>().shown = Shown::Away(away.clone());
    away.update(cx, |away, cx| away.explain(cx));
}

/// Give the memory of the window back.
fn free(cx: &App) {
    let (timer, trim) = (
        cx.background_executor().timer(FREED),
        cx.global::<Shell>().setup.trim,
    );
    cx.background_spawn(async move {
        timer.await;
        trim();
    })
    .detach();
}

/// The theme asked for at launch.
pub(crate) fn theme(cx: &App) -> Option<Appearance> {
    cx.global::<Shell>().setup.launch.theme
}

/// The client in a call.
pub(crate) fn calling(cx: &App) -> Option<ClientHandle> {
    match &cx.global::<Shell>().shown {
        Shown::Nothing => None,
        Shown::Window(relays) => relays.read(cx).calling(cx),
        Shown::Away(away) => away.read(cx).left.calling().cloned(),
    }
}

/// Each profile, with its client if it is open.
pub(crate) fn clients(cx: &App) -> Vec<(String, Option<ClientHandle>)> {
    match &cx.global::<Shell>().shown {
        Shown::Nothing => Vec::new(),
        Shown::Window(relays) => relays.read(cx).clients(cx),
        Shown::Away(away) => away.read(cx).left.clients(),
    }
}

/// Whether the icon near the clock is there, when it should.
pub(crate) fn has_icon(cx: &App) -> bool {
    !cx.global::<Shell>().tray.is_missing()
}

fn on_tray(asked: tray::Asked, cx: &mut App) {
    let what = match asked {
        tray::Asked::Open(token) => return open(token, cx),
        tray::Asked::Quit => return cx.quit(),
        tray::Asked::Mute(on) => Command::SetMuted(on),
        tray::Asked::HangUp => Command::LeaveCall,
    };
    if let Some(c) = calling(cx) {
        c.send(what);
    }
}

/// What the icon says from now on.
pub(crate) fn show_tray(shown: Option<tray::Shown>, cx: &mut App) {
    cx.global_mut::<Shell>().tray.show(shown);
}

/// Whether to look for a new version, and through which proxy. `None`: not
/// yet, or not at all.
pub(crate) fn may_update(cx: &App) -> Option<ProxySettings> {
    match &cx.global::<Shell>().shown {
        Shown::Nothing => None,
        Shown::Window(relays) => relays.read(cx).may_update(cx),
        Shown::Away(away) => {
            let settings = away.read(cx).left.together.settings();
            settings.filter(|s| s.updates).map(|s| s.proxy)
        }
    }
}

/// The window, if one shows the app.
pub(crate) fn in_window(cx: &App) -> Option<AnyWindowHandle> {
    let shell = cx.global::<Shell>();
    let shows = matches!(shell.shown, Shown::Window(_));
    shell.window.filter(|_| shows)
}

/// Stands in for the window.
struct Away {
    left: Left,
    /// What it hears: the clients, links, clicks on notifications, and the key
    /// to hold to talk.
    heard: Vec<Task<()>>,
    /// Locks once nobody opened the window for long enough.
    lock: Task<()>,
}

impl Away {
    fn new(left: Left, cx: &mut Context<Self>) -> Self {
        let mut heard = Vec::new();
        for (i, (_, was)) in left.spaces.iter().enumerate() {
            let Was::Open(client, kept) = was else {
                continue;
            };
            client.send(Command::Watch(false));
            let hear = move |this: &mut Self, e, cx: &mut Context<Self>| this.on_event(i, e, cx);
            heard.push(Self::hear(client.events.clone(), hear, cx));
            if let Some(key) = &kept.talk_key {
                let (mut next, client) = (key.follow(), client.clone());
                heard.push(cx.spawn(async move |_, _| {
                    loop {
                        let down = next().await;
                        client.send(Command::Talk(down.unwrap_or(false)));
                        if down.is_none() {
                            break;
                        }
                    }
                }));
            }
        }
        heard.push(Self::hear(crate::notify::responses(cx), Self::on_click, cx));
        let links = cx.global::<Shell>().setup.launch.links.clone();
        heard.push(Self::hear(links, Self::on_link, cx));
        let lock = cx.spawn(async move |this, cx| {
            while let Ok(Some(left)) = this.update(cx, |this, _| this.left.idle(now_millis())) {
                cx.background_executor().timer(left).await;
            }
        });
        Self { left, heard, lock }
    }

    fn hear<T: 'static>(
        from: async_channel::Receiver<T>,
        hear: impl Fn(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(what) = from.recv().await {
                if this.update(cx, |this, cx| hear(this, what, cx)).is_err() {
                    break;
                }
            }
        })
    }

    /// A window takes over: what comes from now on is for it.
    fn ends(&mut self) -> Left {
        // the computer may have slept
        self.left.idle(now_millis());
        self.lock = Task::ready(());
        self.heard.clear();
        std::mem::take(&mut self.left)
    }

    /// Say what the window no longer does, and the first time that the app is
    /// still there, and how to quit.
    fn explain(&mut self, cx: &mut Context<Self>) {
        show_tray(Some(self.left.tray()), cx);
        for i in 0..self.left.spaces.len() {
            let ringing = self.left.at(i).map(|(_, kept)| kept.ringing.clone());
            for (call, from) in ringing.unwrap_or_default() {
                self.rings(i, call, &from, cx); // only the window said so
            }
        }
        if !std::mem::take(&mut self.left.unexplained) {
            return;
        }
        let body = match cx.global::<Shell>().tray.is_there() {
            true => t!("You still get calls and messages. To quit, use its icon near the clock."),
            false => t!(
                "You still get calls and messages. This desktop shows no icon for it: start Clos \
                 again to see its window, and press %{keys} there to quit.",
                keys = crate::app::shortcut_keys(Shortcut::Quit, cx).unwrap_or_default()
            ),
        };
        let title = t!("Clos is still running");
        let mut places = 0..self.left.spaces.len();
        if let Some(i) = places.find(|i| self.left.at(*i).is_some())
            && let Some((client, kept)) = self.left.at(i)
        {
            client.send(Command::SetBackground(Some(true)));
            kept.notices.show(About::App, title, body, cx);
        }
    }

    fn rings(&mut self, i: usize, call: CallId, from: &IdentityKey, cx: &App) {
        let alerts = self.left.together.settings().map(|s| s.alerts);
        let locked = self.left.locked;
        if alerts.is_some_and(|a| a.enabled && !a.do_not_disturb)
            && let Some((_, kept)) = self.left.at(i)
        {
            // only contacts call
            let name = kept.names.get(from).cloned().unwrap_or_default();
            kept.notices.call(call, (!locked).then_some(name), cx);
        }
    }

    fn on_event(&mut self, i: usize, e: Event, cx: &mut Context<Self>) {
        let Some((client, kept)) = self.left.at(i) else {
            return;
        };
        match e {
            Event::Alert(a) => {
                if !a.quiet {
                    client.send(Command::MessageSound);
                }
                let (title, body) = (say(&a.title), say(&a.body));
                let about = About::Conv(a.conv, a.channel);
                kept.notices.show(about, title, body, cx);
            }
            Event::IncomingCall { call, from } => {
                if !kept.ringing.iter().any(|(c, _)| *c == call) {
                    kept.ringing.push((call, from));
                    self.rings(i, call, &from, cx);
                }
            }
            Event::IncomingCallCancelled { call } => kept.answered(call, cx),
            Event::Contact(c) => {
                kept.unread.insert(ConvId::Direct(c.id), c.to_read());
                kept.names.insert(c.id, c.name);
            }
            Event::ContactRemoved(id) => {
                kept.unread.remove(&ConvId::Direct(id));
                kept.names.remove(&id);
            }
            Event::Group(g) => {
                kept.unread.insert(ConvId::Group(g.id), g.to_read());
            }
            Event::GroupRemoved(g) => {
                kept.unread.remove(&ConvId::Group(g));
            }
            Event::Call(c) => {
                kept.muted = c.map(|c| c.muted);
                if kept.muted.is_none() {
                    kept.talk_key = None;
                }
            }
            Event::Notice(_)
            | Event::Error(_)
            | Event::Away { .. }
            | Event::Removed
            | Event::FileSaved { .. }
            | Event::FileScan { .. }
            | Event::FileFailed { .. } => return kept.miss(e),
            Event::DailyBackup(part) => {
                let profile = self.left.spaces[i].0.clone();
                // once this is no longer in use
                return cx.defer(move |cx| daily::part(&profile, part, cx));
            }
            Event::Restored => {
                self.left.restored(i);
                return cx.defer(|cx| open(None, cx));
            }
            _ => return,
        }
        show_tray(Some(self.left.tray()), cx);
    }

    fn on_link(&mut self, link: String, cx: &mut Context<Self>) {
        match link.as_str() {
            crate::uninstall::QUIT => return cx.quit(),
            crate::uninstall::ARGUMENT => self.left.uninstalls = true,
            _ => {}
        }
        match Link::parse(&link) {
            Some(link) => self.left.links.push((link, false)),
            None if link.is_empty() || self.left.uninstalls => {}
            None => tracing::warn!("not a valid invite link"),
        }
        cx.defer(|cx| open(None, cx));
    }

    fn on_click(&mut self, click: SystemNotificationResponse, cx: &mut Context<Self>) {
        let whose = whose(&click.tag);
        let of = whose.and_then(|(profile, place)| Some((self.left.place(profile)?, place)));
        let Some((i, place)) = of else { return };
        let locked = self.left.locked;
        let Some((client, kept)) = self.left.at(i) else {
            return;
        };
        let shows = match kept.notices.at(place) {
            None => return,
            _ if locked => false,
            Some(About::App) => false,
            Some(About::Conv(conv, channel)) => {
                kept.open = Some((conv, channel));
                true
            }
            Some(About::Call(call)) => match click.action_id.as_deref() {
                Some("decline") => {
                    client.send(Command::DeclineCall(call));
                    return kept.answered(call, cx);
                }
                Some("answer") => {
                    client.send(Command::AcceptCall(call));
                    kept.answered(call, cx);
                    true
                }
                _ => true,
            },
        };
        if shows {
            self.left.current = i;
        }
        // once this is no longer in use: the window takes its place
        cx.defer(|cx| open(None, cx));
    }
}
