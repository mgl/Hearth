//! The app without its window (desktop). Closing it really closes it: its
//! views, and on Linux the connection to the desktop's display and the
//! graphics card, are freed. The client core runs on, and [`Away`] shows
//! what must reach the user: alerts, calls, the icon near the clock. The
//! window opens again as it was left.

use crate::app::{About, COMMAND_KEY, Left, Quit, Relays, ToRead, Was, whose};
use crate::i18n::say;
use crate::tray::{self, Tray};
use crate::{Launch, updates};
use gpui::*;
use gpui_component::Root;
use hearth_client::*;
use rust_i18n::t;
use std::time::Duration;

/// What the app is started with.
pub struct Setup {
    pub launch: Launch,
    pub window: fn(&App) -> WindowOptions,
    /// Gives memory that is no longer used back to the system.
    pub trim: fn(),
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
    open(None, cx);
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
                    eprintln!("Hearth: could not open the window: {e:#}");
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
        let view = match left {
            Some(left) => {
                crate::theme::follow(window, cx);
                cx.new(|cx| Relays::again(launch, left, window, cx))
            }
            None => {
                crate::theme::start(launch.theme, window, cx);
                cx.new(|cx| Relays::new(launch, window, cx))
            }
        };
        cx.global_mut::<Shell>().shown = Shown::Window(view.clone());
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
    let left = match std::mem::replace(&mut shell.shown, Shown::Nothing) {
        Shown::Window(relays) => relays.update(cx, |relays, cx| relays.leave(cx)),
        _ => None,
    };
    let Some(left) = left else {
        return cx.quit();
    };
    let away = cx.new(|cx| Away::new(left, cx));
    cx.global_mut::<Shell>().shown = Shown::Away(away.clone());
    away.update(cx, |away, cx| away.explain(cx));
    disconnect(cx);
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

/// The client in a call.
fn calling(cx: &App) -> Option<ClientHandle> {
    match &cx.global::<Shell>().shown {
        Shown::Nothing => None,
        Shown::Window(relays) => relays.read(cx).calling(cx),
        Shown::Away(away) => away.read(cx).left.calling().cloned(),
    }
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
                "You still get calls and messages. To quit, open it again and press %{key}+Q.",
                key = COMMAND_KEY
            ),
        };
        let title = t!("Hearth is still running");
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
                client.send(Command::MessageSound);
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
            | Event::FileFailed { .. } => return kept.miss(e),
            Event::Restored => {
                self.left.restored(i);
                return cx.defer(|cx| open(None, cx));
            }
            _ => return,
        }
        show_tray(Some(self.left.tray()), cx);
    }

    fn on_link(&mut self, link: String, cx: &mut Context<Self>) {
        match Link::parse(&link) {
            Some(link) => self.left.links.push(link),
            None if link.is_empty() => {}
            None => tracing::warn!("not a valid invite link: {link}"),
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
