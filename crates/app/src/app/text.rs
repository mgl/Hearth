//! The text of a message: it can be selected, on its own or with those around
//! it, and its links open.

use super::*;
use gpui::{
    Bounds, CursorStyle, Element, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    LayoutId, LongPressEvent, MouseButton, MouseDownEvent, MouseUpEvent, Point, StyledText,
    TextLayout, fill, point,
};
use gpui_base::{TextSelection, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

/// The link under the last right click or long press, and where that was.
pub(super) type Aimed = Rc<RefCell<Option<(Point<Pixels>, SharedString)>>>;

type Open = Rc<dyn Fn(&str, &mut Window, &mut App)>;
type Uncover = Rc<dyn Fn(&mut App)>;

pub(super) struct Words {
    id: ElementId,
    text: SharedString,
    styled: StyledText,
    /// Its place among the texts selected together.
    order: u64,
    links: Vec<Range<usize>>,
    open: Open,
    /// Passages that a click shows.
    covers: Vec<Range<usize>>,
    uncover: Uncover,
    aimed: Aimed,
}

/// Kept from one frame to the next.
struct Kept {
    handle: TextSelectionHandle,
    /// The link where the button went down, or after them the passage covered.
    pressed: Rc<Cell<Option<usize>>>,
    _drawn: Subscription,
}

impl Words {
    pub(super) fn new(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        order: usize,
        aimed: Aimed,
    ) -> Self {
        let text = text.into();
        Self {
            id: id.into(),
            styled: StyledText::new(text.clone()),
            text,
            order: order as u64,
            links: Vec::new(),
            open: Rc::new(|_, _, _| {}),
            covers: Vec::new(),
            uncover: Rc::new(|_| {}),
            aimed,
        }
    }

    pub(super) fn styled(mut self, style: impl FnOnce(StyledText) -> StyledText) -> Self {
        self.styled = style(self.styled);
        self
    }

    pub(super) fn links(
        mut self,
        links: Vec<Range<usize>>,
        open: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.links = links;
        self.open = Rc::new(open);
        self
    }

    pub(super) fn covers(
        mut self,
        covers: Vec<Range<usize>>,
        uncover: impl Fn(&mut App) + 'static,
    ) -> Self {
        self.covers = covers;
        self.uncover = Rc::new(uncover);
        self
    }

    fn listen(&self, pressed: Rc<Cell<Option<usize>>>, hitbox: &Hitbox, window: &mut Window) {
        let layout = self.styled.layout().clone();
        let links = self.links.len();
        let targets: Vec<_> = self.links.iter().chain(&self.covers).cloned().collect();
        let targets = Rc::new(targets);
        let link_at = {
            let targets = targets.clone();
            move |at| {
                let at = layout.index_for_position(at).ok()?;
                targets.iter().position(|l| l.contains(&at))
            }
        };
        if hitbox.is_hovered(window) {
            let over = link_at(window.mouse_position()).is_some();
            window.set_cursor_style(
                match over {
                    true => CursorStyle::PointingHand,
                    false => CursorStyle::IBeam,
                },
                hitbox,
            );
        }
        window.on_mouse_event({
            let (hitbox, link_at, pressed) = (hitbox.clone(), link_at.clone(), pressed.clone());
            let (aimed, targets, text) = (self.aimed.clone(), targets.clone(), self.text.clone());
            move |e: &MouseDownEvent, phase, window, _| {
                if !phase.capture() || !hitbox.is_hovered(window) {
                    return;
                }
                let link = link_at(e.position);
                match e.button {
                    MouseButton::Left => pressed.set(link),
                    MouseButton::Right => {
                        let link = link.filter(|l| *l < links);
                        let link = link.map(|l| text[targets[l].clone()].to_string().into());
                        *aimed.borrow_mut() = link.map(|l| (e.position, l));
                    }
                    _ => {}
                }
            }
        });
        // a long press, before it opens the menu
        window.on_mouse_event({
            let (hitbox, link_at) = (hitbox.clone(), link_at.clone());
            let (aimed, targets, text) = (self.aimed.clone(), targets.clone(), self.text.clone());
            move |e: &LongPressEvent, phase, window, _| {
                if phase.capture() && hitbox.is_hovered(window) {
                    let link = link_at(e.start_position).filter(|l| *l < links);
                    let link = link.map(|l| text[targets[l].clone()].to_string().into());
                    *aimed.borrow_mut() = link.map(|l| (e.start_position, l));
                }
            }
        });
        let (hitbox, text) = (hitbox.clone(), self.text.clone());
        let (open, uncover) = (self.open.clone(), self.uncover.clone());
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
            if !phase.bubble() || e.button != MouseButton::Left {
                return;
            }
            let Some(link) = pressed.take() else { return };
            // not if its text was being selected
            if hitbox.is_hovered(window)
                && link_at(e.position) == Some(link)
                && !TextSelection::has_selection(window, cx)
            {
                match link < links {
                    true => open(&text[targets[link].clone()], window, cx),
                    false => uncover(cx),
                }
            }
        });
    }
}

/// What to fill behind the text between two of its places.
fn behind(layout: &TextLayout, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
    let ends = [range.start, range.end].map(|i| layout.position_for_index(i));
    let [Some(start), Some(end)] = ends else {
        return Vec::new();
    };
    let (all, line) = (layout.bounds(), layout.line_height());
    let part =
        |left, top, right, bottom| Bounds::from_corners(point(left, top), point(right, bottom));
    if start.y == end.y {
        return vec![part(start.x, start.y, end.x, end.y + line)];
    }
    vec![
        part(start.x, start.y, all.right(), start.y + line),
        part(all.left(), start.y + line, all.right(), end.y),
        part(all.left(), end.y, end.x, end.y + line),
    ]
}

impl Element for Words {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, TextSelectionHandle, Rc<Cell<Option<usize>>>);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.styled.request_layout(None, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled
            .prepaint(None, inspector, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let id = id.expect("it has one");
        let (handle, pressed) = window.with_element_state(id, |kept: Option<Kept>, window| {
            let kept = kept.unwrap_or_else(|| {
                let handle = TextSelectionHandle::new(self.text.clone(), cx);
                Kept {
                    _drawn: handle.refresh_window_on_change(window, cx),
                    handle,
                    pressed: Rc::default(),
                }
            });
            ((kept.handle.clone(), kept.pressed.clone()), kept)
        });
        handle.set_fallback_copy_text(self.text.clone(), cx);
        let place = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_text_bounds(vec![bounds])
            .with_rendered_element(&handle, window, cx)
            .with_document_order(self.order);
        handle.register(place, window, cx);
        (hitbox, handle, pressed)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        (hitbox, handle, pressed): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled.layout().clone();
        let run = TextSelectionRun::new(self.text.clone(), layout.clone(), bounds);
        let selected = handle.update_runs(&[run], cx);
        let color = cx.theme().selection;
        for range in selected.ranges().iter().flatten() {
            for part in behind(&layout, range) {
                window.paint_quad(fill(part, color));
            }
        }
        self.listen(pressed.clone(), hitbox, window);
        self.styled
            .paint(None, inspector, bounds, &mut (), &mut (), window, cx);
    }
}
