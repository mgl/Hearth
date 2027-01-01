//! The icon near the clock (desktop): the notification area on Windows, the
//! menu bar on macOS, and on Linux the desktops that show such icons
//! (StatusNotifierItem).

use crate::i18n::counted;
use gpui::App;
use rust_i18n::t;

/// What the icon shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shown {
    pub unread: u32,
    /// In a call: whether our microphone is muted.
    pub muted: Option<bool>,
}

/// What the user asks of it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Asked {
    /// The window; with what lets it take the focus, on Wayland.
    Open(Option<String>),
    Mute(bool),
    HangUp,
    Quit,
}

/// [`Shown`], in the user's language.
#[derive(Clone, PartialEq, Debug)]
struct Said {
    tip: String,
    /// There is something to read.
    news: bool,
    menu: Vec<(String, Asked)>,
}

impl Said {
    fn new(shown: Shown) -> Self {
        let mut tip = "Hearth".to_string();
        if shown.unread > 0 {
            let n = u64::from(shown.unread);
            tip += " · ";
            tip += &counted("1 unread message", "%{count} unread messages", n);
        }
        let mut menu = vec![(t!("Open Hearth").to_string(), Asked::Open(None))];
        if let Some(muted) = shown.muted {
            let mute = if muted { t!("Unmute") } else { t!("Mute") };
            menu.push((mute.into(), Asked::Mute(!muted)));
            menu.push((t!("Hang up").into(), Asked::HangUp));
        }
        menu.push((t!("Quit Hearth").into(), Asked::Quit));
        Self {
            tip,
            news: shown.unread > 0,
            menu,
        }
    }
}

/// The app's mark, `size` pixels wide, with a dot when there is something to
/// read. RGBA.
///
/// The mark is drawn on a grid of 16, twice as large: at 16, 32 or 64 pixels
/// every edge falls on a pixel, and Windows, which shows it 16 wide on a plain
/// screen, halves it without blurring it.
fn picture(size: u32, news: bool) -> Vec<u8> {
    let mark = image::load_from_memory(include_bytes!("../icons/tray.png"));
    let mark = mark.expect("our own picture").into_rgba8();
    let filter = match size.is_multiple_of(16) {
        true => image::imageops::Nearest,
        false => image::imageops::Triangle,
    };
    let mut icon = match mark.width() == size {
        true => mark,
        false => image::imageops::resize(&mark, size, size, filter),
    };
    if news {
        let full = size as f32;
        let (radius, gap) = (full * 0.2, full * 0.06);
        // at the top, clear of the door of the mark
        let (across, down) = (full - radius, radius);
        for (x, y, pixel) in icon.enumerate_pixels_mut() {
            let (dx, dy) = (x as f32 + 0.5 - across, y as f32 + 0.5 - down);
            let from = dx.hypot(dy);
            // apart from the mark, by nothing: any color may be behind
            let kept = (from - radius - gap + 0.5).clamp(0., 1.);
            pixel.0[3] = (f32::from(pixel.0[3]) * kept) as u8;
            let dot = (radius - from + 0.5).clamp(0., 1.);
            if dot > 0. {
                pixel.0 = [239, 68, 68, (dot * 255.) as u8];
            }
        }
    }
    icon.into_raw()
}

pub struct Tray {
    said: Option<Said>,
    icon: imp::Icon,
}

impl Tray {
    /// Shown once told what to show. What the user asks comes through the
    /// receiver.
    pub fn new(cx: &App) -> (Self, async_channel::Receiver<Asked>) {
        let (tx, rx) = async_channel::unbounded();
        let (said, icon) = (None, imp::Icon::new(tx, cx));
        (Self { said, icon }, rx)
    }

    /// Whether the user sees it, as far as we know.
    pub fn is_there(&self) -> bool {
        self.said.is_some() && self.icon.is_there()
    }

    /// Whether the user should see it and does not.
    pub fn is_missing(&self) -> bool {
        self.said.is_some() && !self.icon.is_there()
    }

    /// `None` removes it.
    pub fn show(&mut self, shown: Option<Shown>) {
        let said = shown.map(Said::new);
        if said != self.said {
            self.said.clone_from(&said);
            self.icon.show(said);
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Asked, Said, picture};
    use async_channel::{Receiver, Sender};
    use gpui::{App, AppContext};
    use ksni::menu::StandardItem;
    use ksni::{Category, Handle, MenuItem, ToolTip, TrayMethods};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub struct Icon {
        said: Sender<Option<Said>>,
        there: Arc<AtomicBool>,
    }

    impl Icon {
        pub fn new(asked: Sender<Asked>, cx: &App) -> Self {
            let (said, rx) = async_channel::unbounded();
            let there = Arc::<AtomicBool>::default();
            cx.background_spawn(follow(rx, asked, there.clone()))
                .detach();
            Self { said, there }
        }

        pub fn is_there(&self) -> bool {
            self.there.load(Ordering::Relaxed)
        }

        pub fn show(&mut self, said: Option<Said>) {
            let _ = self.said.try_send(said);
        }
    }

    async fn follow(rx: Receiver<Option<Said>>, asked: Sender<Asked>, there: Arc<AtomicBool>) {
        let mut shown: Option<Handle<Item>> = None;
        while let Ok(said) = rx.recv().await {
            let Some(said) = said else {
                if let Some(shown) = shown.take() {
                    shown.shutdown().await;
                }
                there.store(false, Ordering::Relaxed);
                continue;
            };
            if let Some(shown) = &shown {
                shown.update(|item| item.said = said).await;
                continue;
            }
            // unless told otherwise
            there.store(true, Ordering::Relaxed);
            let item = Item {
                said,
                asked: asked.clone(),
                there: there.clone(),
            };
            // what shows the icons may start after the app, or start again
            match item.assume_sni_available(true).spawn().await {
                Ok(handle) => shown = Some(handle),
                Err(e) => {
                    there.store(false, Ordering::Relaxed);
                    tracing::info!("no icon near the clock: {e}");
                }
            }
        }
    }

    struct Item {
        said: Said,
        asked: Sender<Asked>,
        there: Arc<AtomicBool>,
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "app.hearth.Hearth".into()
        }

        fn title(&self) -> String {
            "Hearth".into()
        }

        fn category(&self) -> Category {
            Category::Communications
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                title: self.said.tip.clone(),
                ..Default::default()
            }
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let icon = |size: u32| {
                let mut data = picture(size, self.said.news);
                for pixel in data.as_chunks_mut::<4>().0 {
                    pixel.rotate_right(1); // ARGB
                }
                let size = size as i32;
                ksni::Icon {
                    width: size,
                    height: size,
                    data,
                }
            };
            [22, 32, 64].map(icon).into()
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let item = |(label, asked): &(String, Asked)| {
                let asked = asked.clone();
                let activate = Box::new(move |this: &mut Self, token: Option<String>| {
                    let asked = match &asked {
                        Asked::Open(_) => Asked::Open(token),
                        asked => asked.clone(),
                    };
                    let _ = this.asked.try_send(asked);
                });
                StandardItem {
                    // `_` would mark a shortcut
                    label: label.replace('_', "__"),
                    activate,
                    ..Default::default()
                }
                .into()
            };
            self.said.menu.iter().map(item).collect()
        }

        fn activate(&mut self, _: i32, _: i32, token: Option<String>) {
            let _ = self.asked.try_send(Asked::Open(token));
        }

        fn tray_available(&self) {
            self.there.store(true, Ordering::Relaxed);
        }

        fn tray_unavailable(&self, e: ksni::Error) -> bool {
            tracing::debug!("no icon near the clock for now: {e}");
            self.there.store(false, Ordering::Relaxed);
            true
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use super::{Asked, Said, picture};
    use async_channel::Sender;
    use gpui::App;
    use std::sync::{Arc, Mutex};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    /// Wide enough for any scale; the system makes it smaller.
    const SIZE: u32 = if cfg!(windows) { 32 } else { 64 };

    /// What each line of the menu asks, by its place, which is its id.
    type Menus = Arc<Mutex<Vec<Asked>>>;

    pub struct Icon {
        icon: Option<TrayIcon>,
        menu: Menus,
    }

    impl Icon {
        pub fn new(asked: Sender<Asked>, _: &App) -> Self {
            let menu = Menus::default();
            let (tx, lines) = (asked.clone(), menu.clone());
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
                let line = e.id.0.parse::<usize>().ok();
                let asked = line.and_then(|i| lines.lock().unwrap().get(i).cloned());
                if let Some(asked) = asked {
                    let _ = tx.try_send(asked);
                }
            })));
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                {
                    let _ = asked.try_send(Asked::Open(None));
                }
            }));
            Self { icon: None, menu }
        }

        pub fn is_there(&self) -> bool {
            self.icon.is_some()
        }

        pub fn show(&mut self, said: Option<Said>) {
            let Some(said) = said else {
                self.icon = None;
                return;
            };
            if let Err(e) = self.try_show(&said) {
                tracing::warn!("no icon near the clock: {e}");
            }
        }

        fn try_show(&mut self, said: &Said) -> Result<(), Box<dyn std::error::Error>> {
            let menu = Menu::new();
            for (i, (label, _)) in said.menu.iter().enumerate() {
                // `&` would mark a shortcut
                let label = label.replace('&', "&&");
                menu.append(&MenuItem::with_id(i.to_string(), label, true, None))?;
            }
            *self.menu.lock().unwrap() = said.menu.iter().map(|(_, asked)| asked.clone()).collect();
            let picture = tray_icon::Icon::from_rgba(picture(SIZE, said.news), SIZE, SIZE)?;
            if let Some(icon) = &self.icon {
                icon.set_menu(Some(Box::new(menu)));
                icon.set_tooltip(Some(&said.tip))?;
                // the menu bar of macOS has no colors
                #[cfg(target_os = "macos")]
                icon.set_icon_templated(Some(picture))?;
                #[cfg(windows)]
                icon.set_icon(Some(picture))?;
                return Ok(());
            }
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip(&said.tip)
                // there, a click on such an icon opens its menu
                .with_menu_on_left_click(cfg!(target_os = "macos"));
            #[cfg(target_os = "macos")]
            let icon = icon.with_icon_templated(picture);
            #[cfg(windows)]
            let icon = icon.with_icon(picture);
            self.icon = Some(icon.build()?);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(unread: u32, muted: Option<bool>) -> Vec<Asked> {
        let said = Said::new(Shown { unread, muted });
        said.menu.into_iter().map(|(_, asked)| asked).collect()
    }

    #[test]
    fn the_menu_has_the_controls_of_a_call_only_during_one() {
        assert_eq!(asked(0, None), [Asked::Open(None), Asked::Quit]);
        for muted in [false, true] {
            assert_eq!(
                asked(0, Some(muted)),
                [
                    Asked::Open(None),
                    Asked::Mute(!muted),
                    Asked::HangUp,
                    Asked::Quit
                ]
            );
        }
    }

    #[test]
    fn a_dot_shows_that_there_is_something_to_read() {
        for size in [22, 32, 64] {
            let (plain, news) = (picture(size, false), picture(size, true));
            assert_eq!(plain.len(), (size * size * 4) as usize);
            assert_eq!(news.len(), plain.len());
            let at = |p: &[u8], x: u32, y: u32| {
                let i = ((y * size + x) * 4) as usize;
                [p[i], p[i + 1], p[i + 2], p[i + 3]]
            };
            let (across, down) = (size - size / 5, size / 5);
            assert_eq!(at(&news, across, down), [239, 68, 68, 255], "{size}");
            assert_ne!(at(&plain, across, down), at(&news, across, down));
            // the door, at the right of the middle, stays
            for (x, y) in [(size * 3 / 4, size / 2), (size / 2, size * 2 / 3)] {
                assert_eq!(at(&news, x, y), at(&plain, x, y), "{size}");
            }
        }
    }

    #[test]
    fn the_mark_keeps_whole_pixels_where_windows_shows_it() {
        // on the grid of 16: the wall at the left, the room, the door, the gap
        // above it
        let small = picture(16, false);
        let light = |picture: &[u8], size: usize, x: usize, y: usize| {
            let red = picture[(y * size + x) * 4];
            assert!(!(60..200).contains(&red), "blurred at {x}, {y}: {red}");
            red >= 200
        };
        let at = |x, y| light(&small, 16, x, y);
        assert!(at(3, 8), "the wall");
        assert!(!at(8, 8), "the room");
        assert!(at(12, 7), "the door");
        assert!(!at(12, 5), "the gap above the door");
        // and twice as large, the same picture
        let large = picture(32, false);
        for (x, y) in [(3, 8), (8, 8), (12, 7), (12, 5)] {
            assert_eq!(light(&large, 32, x * 2, y * 2), at(x, y));
        }
    }
}
