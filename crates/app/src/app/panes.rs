//! The two halves of the window, each drawn again only when what it shows
//! may have changed.
//!
//! `cx.notify()` on [`HearthApp`] draws both. What changes many times a
//! second draws one: the videos and the pointer over a message, the main
//! pane; who is speaking, the sidebar.

use super::*;
use gpui::{StyleRefinement, WeakEntity};
use gpui_base::cached_unless_a11y;

/// Half of the window: a view of its own, drawn by the app.
struct Pane {
    app: WeakEntity<HearthApp>,
    draw: fn(&HearthApp, Pal, &mut Context<HearthApp>) -> Div,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let drawn = self.app.update(cx, |app, cx| (self.draw)(app, p, cx));
        drawn.unwrap_or_else(|_| div())
    }
}

pub(super) struct Panes {
    sidebar: Entity<Pane>,
    main: Entity<Pane>,
}

impl Panes {
    pub(super) fn new(
        search: &Entity<InputState>,
        composer: &Entity<TextareaState>,
        cx: &mut Context<HearthApp>,
    ) -> Self {
        let (this, app) = (cx.entity(), cx.weak_entity());
        let sidebar = cx.new(|cx| {
            cx.observe(&this, |_, _, cx| cx.notify()).detach();
            // text fields are not views: nothing else tells of what is typed
            cx.observe(search, |_, _, cx| cx.notify()).detach();
            let draw = HearthApp::render_sidebar;
            let app = app.clone();
            Pane { app, draw }
        });
        let main = cx.new(|cx| {
            cx.observe(&this, |_, _, cx| cx.notify()).detach();
            cx.observe(composer, |_, _, cx| cx.notify()).detach();
            let draw = HearthApp::render_main;
            Pane { app, draw }
        });
        Self { sidebar, main }
    }

    /// Both, side by side, or in a narrow window the sidebar or the other.
    pub(super) fn render(&self, sidebar_alone: Option<bool>, window: &Window) -> Div {
        let pane = |of: &Entity<Pane>, style| cached_unless_a11y(of.clone().into(), style, window);
        let main = StyleRefinement::default().flex_1().min_w_0().h_full();
        let sidebar = StyleRefinement::default();
        let sidebar = match sidebar_alone {
            Some(_) => sidebar.size_full(),
            None => sidebar.w(px(SIDEBAR_W)).h_full().flex_none(),
        };
        h_flex()
            .size_full()
            .items_start()
            .when(sidebar_alone != Some(false), |d| {
                d.child(pane(&self.sidebar, sidebar))
            })
            .when(sidebar_alone != Some(true), |d| {
                d.child(pane(&self.main, main))
            })
    }

    pub(super) fn draw_sidebar(&self, cx: &mut App) {
        self.sidebar.update(cx, |_, cx| cx.notify());
    }

    pub(super) fn draw_main(&self, cx: &mut App) {
        self.main.update(cx, |_, cx| cx.notify());
    }
}
