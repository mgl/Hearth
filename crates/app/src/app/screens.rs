//! Choosing what to show of this computer, where the system has no dialog of
//! its own for that: its screens and its windows, each with a small picture of
//! what it shows now.

use super::dialogs::{DialogExt, note};
use super::*;
use gpui::{ObjectFit, RenderImage, img};
use gpui_component::dialog::{Dialog, DialogFooter};

/// Height of the small picture of a screen or a window.
const PICTURE_H: f32 = 112.;
/// The names of windows are as long as their programs like.
const NAME: usize = 80;

/// What there is to choose from, while the dialog is open.
#[derive(Default)]
pub(super) struct Screens {
    /// The dialog is open.
    choosing: bool,
    /// `None` until the system has said.
    list: Option<Vec<ScreenView>>,
    pictures: HashMap<String, Arc<RenderImage>>,
    chosen: Option<String>,
}

impl Screens {
    /// The list as it is now. Gives back the pictures of what is gone, which
    /// is no longer chosen either.
    fn set(&mut self, list: Vec<ScreenView>) -> Vec<Arc<RenderImage>> {
        let gone = |id: &String| !list.iter().any(|s| s.id == *id);
        let pictures = self.pictures.extract_if(|id, _| gone(id));
        let pictures = pictures.map(|(_, p)| p).collect();
        self.chosen = self.chosen.take().filter(|id| !gone(id));
        self.list = Some(list);
        pictures
    }

    /// A picture of one of the list. Gives back the one it replaces, or
    /// itself when it is of nothing in the list.
    fn show(&mut self, id: String, picture: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        let listed = |l: &Vec<ScreenView>| l.iter().any(|s| s.id == id);
        if !self.list.as_ref().is_some_and(listed) {
            return Some(picture);
        }
        self.pictures.insert(id, picture)
    }

    /// Screens, then windows, each in the order of the list.
    fn parts(&self) -> [Vec<(usize, &ScreenView)>; 2] {
        let all = self.list.iter().flatten().enumerate();
        let (windows, screens) = all.partition(|(_, s)| s.window);
        [screens, windows]
    }
}

/// The two lines under the picture of the `nth` of `of` screens or windows: a
/// window by its title, then its program; a screen by its number, then its
/// model and its size.
fn lines(s: &ScreenView, nth: usize, of: usize) -> (String, String) {
    if s.window {
        return (s.name.chars().take(NAME).collect(), s.about.clone());
    }
    let title = match of {
        1 => t!("Entire screen"),
        _ => t!("Screen %{number}", number = nth + 1),
    };
    let about = [s.name.as_str(), s.about.as_str()];
    let about: Vec<_> = about.into_iter().filter(|a| !a.is_empty()).collect();
    (title.into(), about.join(" · "))
}

/// What a screen reader says of a card.
fn told(title: &str, about: &str, minimized: bool) -> String {
    let minimized = minimized.then(|| t!("Minimized"));
    let about = (!about.is_empty()).then_some(Cow::Borrowed(about));
    let parts = [Some(Cow::Borrowed(title)), about, minimized];
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

impl ClosApp {
    /// Open the dialog, and have the screens and windows watched meanwhile.
    pub(super) fn choose_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_modal(Modal::ShareScreen, window, cx);
        self.screens.choosing = true;
        self.client.send(Command::ListScreens);
    }

    /// The dialog is closing, with something `shared` or not.
    pub(super) fn screen_chosen(&mut self, shared: bool, window: &mut Window, cx: &mut App) {
        if !self.screens.choosing {
            return;
        }
        if !shared {
            // ends the watch; nothing was shown while the dialog was open
            self.client.send(Command::ShowScreen(None));
        }
        for (_, picture) in std::mem::take(&mut self.screens).pictures {
            cx.drop_image(picture, Some(window));
        }
    }

    /// Handles [`Event::Screens`].
    pub(super) fn on_screens(&mut self, list: Vec<ScreenView>, window: &mut Window, cx: &mut App) {
        // one may still come once the dialog is closed
        if self.screens.choosing {
            for picture in self.screens.set(list) {
                cx.drop_image(picture, Some(window));
            }
        }
    }

    /// Handles [`Event::ScreenPreview`].
    pub(super) fn on_screen_preview(
        &mut self,
        id: String,
        picture: Picture,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.screens.choosing {
            return;
        }
        let Some(picture) = stage::to_image(picture) else {
            return;
        };
        if let Some(old) = self.screens.show(id, picture) {
            cx.drop_image(old, Some(window));
        }
    }

    /// Show what is chosen. Returns whether something was.
    pub(super) fn share_chosen(&mut self) -> bool {
        let chosen = self.screens.chosen.clone().filter(|_| self.call.is_some());
        if let Some(id) = &chosen {
            let choice = ScreenChoice::This(id.clone());
            self.client.send(Command::ShowScreen(Some(choice)));
        }
        chosen.is_some()
    }

    pub(super) fn share_dialog(&self, dialog: Dialog, p: Pal, cx: &mut Context<Self>) -> Dialog {
        let ready = self.screens.chosen.is_some() && self.call.is_some();
        let options = h_flex()
            .flex_wrap()
            .justify_between()
            .gap_3()
            .child(self.screen_look(cx))
            .child(self.sound_switch(cx));
        let share = Self::accept_button(t!("Share"), cx)
            .primary()
            .disabled(!ready);
        let footer = DialogFooter::new()
            .child(Self::cancel_button(t!("Cancel"), cx))
            .child(share);
        dialog
            .titled(t!("Share a screen or a window"))
            .when(!self.narrow, |d| d.w(px(680.)))
            .body(
                v_flex()
                    .gap_4()
                    .child(self.render_screens(p, cx))
                    .child(options),
            )
            .footer(footer)
    }

    fn render_screens(&self, p: Pal, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let list = v_flex()
            .id("screens")
            .max_h(px(440.))
            .overflow_y_scrollbar()
            // room for the scroll bar, and for the edge of the cards
            .pl_2()
            .pr_4()
            .gap_4();
        if self.call.is_none() {
            return list.child(note(t!("That call has ended."), p));
        }
        let Some(all) = &self.screens.list else {
            return list.child(note(t!("Looking…"), p));
        };
        if all.is_empty() {
            return list.child(note(t!("There is nothing to share."), p));
        }
        let columns = if self.narrow { 2 } else { 3 };
        let titles = [t!("Screens"), t!("Windows")];
        let parts = titles.into_iter().zip(self.screens.parts());
        list.children(
            parts
                .filter(|(_, part)| !part.is_empty())
                .map(|(title, part)| {
                    let of = part.len();
                    let cards = (part.into_iter().enumerate())
                        .map(|(nth, (i, s))| self.share_card(i, s, lines(s, nth, of), p, cx));
                    v_flex()
                        .gap_1p5()
                        .child(section_title(title, p))
                        // the pictures start where the title does
                        .child(
                            div()
                                .mx(px(-8.))
                                .grid()
                                .grid_cols(columns)
                                .gap_2()
                                .children(cards),
                        )
                }),
        )
    }

    /// A screen or a window: a click chooses it, a second one shows it.
    fn share_card(
        &self,
        i: usize,
        s: &ScreenView,
        (title, about): (String, String),
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = s.id.clone();
        let chosen = self.screens.chosen.as_ref() == Some(&s.id);
        let picture = self.screens.pictures.get(&s.id).cloned();
        // nothing to look at yet, or nothing that is still true
        let veiled = picture.is_none() || s.minimized;
        let what = if s.window { I::AppWindow } else { I::Monitor };
        v_flex()
            .id(("share", i))
            .pressable(Role::Button, told(&title, &about, s.minimized), p)
            .min_w_0()
            .gap_1p5()
            .p_1p5()
            .rounded(p.radius)
            .border_2()
            .cursor_pointer()
            .map(|d| match chosen {
                true => d.border_color(p.primary).bg(p.primary.opacity(0.12)),
                false => d
                    .border_color(gpui::transparent_black())
                    .hover(|s| s.bg(p.muted)),
            })
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.screens.chosen = Some(id.clone());
                if e.click_count() >= 2 && this.submit_modal(window, cx) {
                    window.close_dialog(cx);
                }
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(PICTURE_H))
                    .rounded(p.radius)
                    .overflow_hidden()
                    .border_1()
                    .border_color(p.border)
                    .bg(p.card)
                    .children(picture.map(|i| {
                        img(i)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .when(s.minimized, |d| d.opacity(0.3))
                    }))
                    .when(veiled, |d| {
                        d.child(
                            v_flex()
                                .absolute()
                                .inset_0()
                                .items_center()
                                .justify_center()
                                .gap_1()
                                .text_xs()
                                .text_color(p.muted_fg)
                                .child(icon(what, 28., p.muted_fg))
                                .when(s.minimized, |d| d.child(t!("Minimized"))),
                        )
                    }),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(title))
                    .when(!about.is_empty(), |d| {
                        let line = div().text_xs().text_color(p.muted_fg).truncate();
                        d.child(line.child(about))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(id: &str, window: bool) -> ScreenView {
        ScreenView {
            id: id.into(),
            name: id.to_uppercase(),
            window,
            about: String::new(),
            minimized: false,
        }
    }

    fn picture() -> Arc<RenderImage> {
        let p = Picture {
            width: 1,
            height: 1,
            bgra: vec![0; 4],
        };
        stage::to_image(p).unwrap()
    }

    #[test]
    fn what_is_gone_takes_its_picture_and_the_choice_with_it() {
        let mut s = Screens::default();
        // nothing is listed yet: the picture is of nothing
        let early = picture();
        assert!(Arc::ptr_eq(
            &s.show("a".into(), early.clone()).unwrap(),
            &early
        ));
        assert!(s.set(vec![view("a", true), view("b", true)]).is_empty());
        let (a, b) = (picture(), picture());
        assert!(s.show("a".into(), a.clone()).is_none());
        assert!(s.show("b".into(), b.clone()).is_none());
        let unknown = picture();
        assert!(Arc::ptr_eq(
            &s.show("c".into(), unknown.clone()).unwrap(),
            &unknown
        ));
        // a new picture takes the place of the one before
        let newer = picture();
        assert!(Arc::ptr_eq(&s.show("a".into(), newer.clone()).unwrap(), &a));
        s.chosen = Some("a".into());
        assert!(s.set(vec![view("a", true), view("b", true)]).is_empty());
        assert_eq!(s.chosen.as_deref(), Some("a"));
        let gone = s.set(vec![view("b", true)]);
        assert!(gone.len() == 1 && Arc::ptr_eq(&gone[0], &newer));
        assert_eq!(s.chosen, None);
        assert!(s.pictures.contains_key("b") && s.pictures.len() == 1);
    }

    #[test]
    fn screens_come_before_windows() {
        let mut s = Screens::default();
        assert!(s.parts().iter().all(Vec::is_empty));
        let list = vec![view("w1", true), view("s1", false), view("w2", true)];
        s.set(list);
        let ids = |part: &Vec<(usize, &ScreenView)>| -> Vec<(usize, String)> {
            part.iter().map(|(i, s)| (*i, s.id.clone())).collect()
        };
        let [screens, windows] = s.parts();
        assert_eq!(ids(&screens), [(1, "s1".to_string())]);
        assert_eq!(
            ids(&windows),
            [(0, "w1".to_string()), (2, "w2".to_string())]
        );
    }

    #[test]
    fn a_card_is_told_whole() {
        assert_eq!(told("A", "", false), "A");
        assert_eq!(told("A", "Firefox", false), "A, Firefox");
        assert_eq!(told("A", "Firefox", true), "A, Firefox, Minimized");
        assert_eq!(told("A", "", true), "A, Minimized");
    }

    #[test]
    fn a_window_has_its_title_and_a_screen_its_number() {
        let mut w = view("w", true);
        w.name = "é".repeat(NAME + 5);
        w.about = "Firefox".into();
        assert_eq!(lines(&w, 0, 3), ("é".repeat(NAME), "Firefox".to_string()));
        let mut s = view("s", false);
        assert_eq!(lines(&s, 0, 1), ("Entire screen".into(), "S".into()));
        assert_eq!(lines(&s, 1, 2), ("Screen 2".into(), "S".into()));
        s.about = "1920 × 1080".into();
        assert_eq!(
            lines(&s, 0, 2),
            ("Screen 1".into(), "S · 1920 × 1080".into())
        );
        s.name.clear();
        assert_eq!(lines(&s, 0, 2), ("Screen 1".into(), "1920 × 1080".into()));
        s.about.clear();
        assert_eq!(lines(&s, 0, 2), ("Screen 1".into(), String::new()));
    }
}
