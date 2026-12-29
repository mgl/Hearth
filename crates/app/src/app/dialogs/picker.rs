//! A list of people in a dialog. It may be long: it scrolls by itself, draws
//! what shows, and is searched by name.

use super::*;
use gpui_component::input::Enter;
use gpui_component::{VirtualListScrollHandle, v_virtual_list};
use std::rc::Rc;

/// From that many people on, they can be searched.
const SEARCHED: usize = 10;

pub(in crate::app) struct Picker {
    search: Entity<InputState>,
    scroll: VirtualListScrollHandle,
}

/// Those of `people` whose name holds every word of `query`, by name.
fn matching(people: Vec<(IdentityKey, String)>, query: &str) -> Vec<IdentityKey> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let people = people
        .into_iter()
        .map(|(id, name)| (name.to_lowercase(), id));
    let mut found: Vec<_> = people
        .filter(|(name, _)| words.iter().all(|w| name.contains(w)))
        .collect();
    found.sort();
    found.into_iter().map(|(_, id)| id).collect()
}

impl Picker {
    pub(in crate::app) fn new(window: &mut Window, cx: &mut Context<HearthApp>) -> Self {
        let search = HearthApp::text_input(t!("Search"), None, window, cx);
        let scroll = VirtualListScrollHandle::new();
        let top = scroll.clone();
        // text fields are not views: nothing else tells of what is typed
        cx.subscribe(&search, move |_, _, e: &InputEvent, cx| {
            if let InputEvent::Change = e {
                top.set_offset(gpui::point(px(0.), px(0.)));
                cx.notify();
            }
        })
        .detach();
        Self { search, scroll }
    }

    /// Those of `people` who are searched for, by name.
    pub(super) fn among(&self, people: Vec<(IdentityKey, String)>, cx: &App) -> Vec<IdentityKey> {
        matching(people, &self.search.read(cx).value())
    }

    /// `shown`, out of `total`, each drawn by `draw` in a row `row` high.
    pub(super) fn list<R: IntoElement>(
        &self,
        shown: Vec<IdentityKey>,
        total: usize,
        row: f32,
        p: Pal,
        cx: &mut Context<HearthApp>,
        draw: impl Fn(&HearthApp, IdentityKey, &mut Context<HearthApp>) -> R + 'static,
    ) -> Div {
        const MOST: f32 = 286.;
        let search = (total >= SEARCHED).then(|| {
            Input::new(&self.search)
                .prefix(icon(I::Search, 14., p.muted_fg))
                .cleanable(true)
        });
        let row = scaled_px(row, cx);
        let height = (row * shown.len() as f32).min(px(MOST));
        let nobody = shown.is_empty() && total > 0;
        let sizes = Rc::new(vec![gpui::size(px(0.), row); shown.len()]);
        let list = v_virtual_list(cx.entity(), "people", sizes, move |this, range, _, cx| {
            let people = shown[range].iter();
            people
                .map(|id| div().w_full().h(row).pr_3().child(draw(this, *id, cx)))
                .collect()
        });
        v_flex()
            .gap_2()
            // Enter is not for the dialog while someone is searched for
            .capture_action(|_: &Enter, _, cx| cx.stop_propagation())
            .children(search)
            .when(nobody, |d| d.child(note(t!("Nobody has that name."), p)))
            .child(
                div()
                    .relative()
                    .h(height)
                    .child(list.track_scroll(&self.scroll))
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::matching;

    #[test]
    fn people_are_found_by_any_word_in_order() {
        let names = ["Zoé Martin", "alice martin", "Bob"];
        let people = || {
            (0..3)
                .map(|i| ([i as u8; 32], names[i].to_string()))
                .collect()
        };
        let found = |q| -> Vec<u8> { matching(people(), q).iter().map(|id| id[0]).collect() };
        assert_eq!(found(""), [1, 2, 0]);
        assert_eq!(found("MART"), [1, 0]);
        assert_eq!(found("martin zo"), [0]);
        assert!(found("carol").is_empty());
    }
}
