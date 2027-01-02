//! The profiles of the user ([`clos_client::desks`]), in a dialog: open
//! another one in a window of its own, make one, rename or delete one.
//!
//! Each runs in an app of its own: this one only starts them, and changes
//! nothing of one that runs but its name.

use super::*;
use clos_client::desks::{Desk, Desks, Refused};
use std::time::Duration;

/// How often the list is read again while it shows: another app may open or
/// close a profile.
const LOOK: Duration = Duration::from_secs(2);

/// What the dialog shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    List,
    /// The profile to rename.
    Rename(String),
    /// The one to delete, once the user says so again.
    Remove(String),
}

pub(super) struct DesksDialog {
    all: Desks,
    /// The profile of this app.
    here: String,
    list: Vec<Desk>,
    step: Step,
    /// The name of one more.
    new: Entity<InputState>,
    /// The new name of the one to rename.
    name: Entity<InputState>,
    error: Option<SharedString>,
    /// A profile is being deleted.
    going: bool,
    /// The user went to another profile: the dialog has no more to show.
    done: bool,
    _look: Task<()>,
}

impl DesksDialog {
    /// What the dialog opens with.
    pub(super) fn field(&self) -> &Entity<InputState> {
        &self.new
    }

    fn desk(&self, id: &str) -> Option<&Desk> {
        self.list.iter().find(|d| d.id == id)
    }
}

/// What a profile is called on screen.
fn shown(desk: &Desk) -> SharedString {
    match desk.name.is_empty() {
        true => t!("Main profile").into(),
        false => desk.name.clone().into(),
    }
}

fn told(refused: Refused) -> SharedString {
    match refused {
        Refused::NoName => t!("Give the profile a name."),
        Refused::Taken => t!("Another profile has this name."),
        Refused::Open => t!("This profile is open: quit Clos in its window first."),
        Refused::First | Refused::Gone => t!("This profile is no longer there."),
        Refused::Disk(e) => t!("Could not change the profiles: %{error}", error = e),
    }
    .into()
}

impl Relays {
    /// The button of the rail that opens the dialog.
    pub(super) fn desks_button(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        crate::desk::here()?;
        let open = Button::new("profiles")
            .icon(I::CircleUser)
            .quiet(p)
            .size(px(RELAY))
            .tooltip(t!("Profiles"))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_desks(window, cx)));
        Some(v_flex().flex_none().items_center().py_3().child(open))
    }

    pub(super) fn open_desks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((all, here)) = crate::desk::here() else {
            return;
        };
        let look = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                let Ok(Some(all)) = this.update(cx, |this, _| match &this.modal {
                    Some(Modal::Desks(d)) => Some(d.all.clone()),
                    _ => None,
                }) else {
                    return;
                };
                // the disk may be slow
                let list = cx.background_executor().spawn(async move { all.list() });
                let list = list.await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(Modal::Desks(d)) = &mut this.modal
                        && d.list != list
                    {
                        d.list = list;
                        cx.notify();
                    }
                });
            }
        });
        let dialog = DesksDialog {
            list: all.list(),
            all,
            here,
            step: Step::List,
            new: field_of(t!("Work, games…"), None, window, cx),
            name: field_of("", None, window, cx),
            error: None,
            going: false,
            done: false,
            _look: look,
        };
        self.open_dialog(Modal::Desks(dialog), window, cx);
    }

    fn desks(&mut self) -> Option<&mut DesksDialog> {
        match &mut self.modal {
            Some(Modal::Desks(d)) => Some(d),
            _ => None,
        }
    }

    /// The Enter key: what the step on screen is for, but a deletion.
    /// Returns whether the dialog is to close.
    pub(super) fn submit_desks(
        &mut self,
        d: &mut DesksDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match d.step.clone() {
            // nothing typed: Enter is not a wish for a profile without a name
            Step::List if typed(&d.new, cx).is_empty() => {}
            Step::List => Self::add_desk(d, window, cx),
            Step::Rename(id) => self.rename_desk(d, &id, window, cx),
            Step::Remove(_) => {}
        }
        d.done
    }

    /// Make the profile that was named, and open it.
    fn add_desk(d: &mut DesksDialog, window: &mut Window, cx: &mut Context<Self>) {
        let added = d.all.add(&typed(&d.new, cx)).and_then(|id| {
            d.list = d.all.list();
            d.new.update(cx, |s, cx| s.set_value("", window, cx));
            Ok(d.all.open(&id)?)
        });
        d.done = added.is_ok();
        d.error = added.err().map(told);
    }

    fn rename_desk(
        &mut self,
        d: &mut DesksDialog,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match d.all.rename(id, &typed(&d.name, cx)) {
            Ok(()) => {
                d.list = d.all.list();
                d.step = Step::List;
                d.error = None;
                if id == d.here {
                    // the window, and the icon at its next change
                    crate::desk::named(d.all.name(id));
                    self.set_title(window);
                    window.refresh();
                }
            }
            Err(e) => d.error = Some(told(e)),
        }
    }

    /// Do `act` with the dialog, which shows what changed.
    fn in_desks(
        cx: &mut Context<Self>,
        act: impl Fn(&mut DesksDialog, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _: &ClickEvent, window, cx| {
            if let Some(Modal::Desks(mut d)) = this.modal.take() {
                act(&mut d, window, cx);
                match d.done {
                    true => window.close_dialog(cx),
                    false => this.modal = Some(Modal::Desks(d)),
                }
            }
            cx.notify();
        })
    }

    /// Delete the profile for good, off this thread: it may hold many files.
    fn remove_desk(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.desks() else { return };
        let Step::Remove(id) = d.step.clone() else {
            return;
        };
        if d.going {
            return;
        }
        d.going = true;
        d.error = None;
        let all = d.all.clone();
        cx.spawn(async move |this, cx| {
            let erasing = cx.background_executor();
            let erased = erasing.spawn(async move { (all.erase(&id), all.list()) });
            let (erased, list) = erased.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(d) = this.desks() {
                    d.going = false;
                    d.list = list;
                    d.step = Step::List;
                    d.error = erased.err().map(told);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_desks(
        &self,
        d: &DesksDialog,
        dialog: Dialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let close = Button::new("dlg-cancel")
            .label(t!("Close"))
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.modal = None;
                window.close_dialog(cx);
                cx.notify();
            }));
        let back = Self::in_desks(cx, |d, _, _| {
            d.step = Step::List;
            d.error = None;
        });
        let back = Button::new("dlg-back")
            .label(t!("Back"))
            .outline()
            .disabled(d.going)
            .on_click(back);
        match &d.step {
            Step::List => dialog
                .titled(t!("Profiles"))
                .body(self.desk_list(d, p, cx))
                .footer(DialogFooter::new().child(close)),
            Step::Rename(id) => {
                let id = id.clone();
                let rename = cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if let Some(Modal::Desks(mut d)) = this.modal.take() {
                        this.rename_desk(&mut d, &id, window, cx);
                        this.modal = Some(Modal::Desks(d));
                    }
                    cx.notify();
                });
                dialog
                    .titled(t!("Rename the profile"))
                    .body(
                        v_flex()
                            .gap_2()
                            .child(entry(
                                t!("Name (only on this computer)"),
                                Input::new(&d.name),
                                p,
                            ))
                            .children(refusal(d.error.clone(), p)),
                    )
                    .footer(
                        DialogFooter::new().child(back.tab_index(1)).child(
                            Button::new("dlg-ok")
                                .label(t!("Rename"))
                                .primary()
                                .on_click(rename),
                        ),
                    )
            }
            Step::Remove(id) => {
                let name = d.desk(id).map(shown).unwrap_or_default();
                let remove = Button::new("dlg-ok")
                    .label(t!("Delete"))
                    .danger()
                    .loading(d.going)
                    .disabled(d.going)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.remove_desk(cx)));
                dialog
                    .titled(t!("Delete the profile “%{name}”?", name = name))
                    .body(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().text_color(p.danger).child(said(t!(
                                "Its identities, contacts, groups and messages go from this \
                                 computer, on all its relays. Nobody can bring them back without \
                                 a backup and its passphrase, or another of your devices."
                            ))))
                            .children(refusal(d.error.clone(), p)),
                    )
                    .footer(DialogFooter::new().child(back).child(remove))
            }
        }
    }

    fn desk_list(&self, d: &DesksDialog, p: Pal, cx: &mut Context<Self>) -> Div {
        let why = t!(
            "Each profile has its own relays, contacts, settings and passphrase, and opens in \
             its own window. Nothing links one to another."
        );
        let rows: Vec<_> = d
            .list
            .iter()
            .enumerate()
            .map(|(i, desk)| {
                let name = shown(desk);
                let here = desk.id == d.here;
                let state = match (here, desk.open) {
                    (true, _) => t!("This window"),
                    (false, true) => t!("Open in another window"),
                    (false, false) => t!("Closed"),
                };
                let id = desk.id.clone();
                let open = (!here).then(|| {
                    let label = match desk.open {
                        true => t!("Show"),
                        false => t!("Open"),
                    };
                    let id = id.clone();
                    Button::new(("profile-open", i))
                        .label(label)
                        .small()
                        .outline()
                        .on_click(Self::in_desks(cx, move |d, _, _| {
                            let opened = d.all.open(&id).map_err(|e| told(e.into()));
                            d.done = opened.is_ok();
                            d.error = opened.err();
                        }))
                });
                let rename = {
                    let (id, now) = (id.clone(), desk.name.clone());
                    Button::new(("profile-rename", i))
                        .icon(I::Pencil)
                        .quiet(p)
                        .tooltip(t!("Rename “%{name}”", name = name))
                        .on_click(Self::in_desks(cx, move |d, window, cx| {
                            d.step = Step::Rename(id.clone());
                            d.error = None;
                            d.name.update(cx, |s, cx| {
                                s.set_value(now.clone(), window, cx);
                                s.focus(window, cx);
                            });
                        }))
                };
                // the first holds the others; one that runs is deleted by nobody
                let remove = (!desk.id.is_empty()).then(|| {
                    Button::new(("profile-remove", i))
                        .icon(I::Trash)
                        .quiet(p)
                        .when(here || desk.open, |b| b.opacity(0.4))
                        .disabled(here || desk.open)
                        .tooltip(match here || desk.open {
                            true => t!("Quit Clos in its window to delete “%{name}”", name = name),
                            false => t!("Delete “%{name}”…", name = name),
                        })
                        .on_click(Self::in_desks(cx, move |d, _, _| {
                            d.step = Step::Remove(id.clone());
                            d.error = None;
                        }))
                });
                h_flex()
                    .gap_3()
                    .child(emblem(&name, 32.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(p.fg)
                                    .when(here, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .truncate()
                                    .child(name),
                            )
                            .child(small(state, p).truncate()),
                    )
                    .children(open)
                    .child(h_flex().flex_none().child(rename).children(remove))
            })
            .collect();
        let add = Button::new("profile-add")
            .label(t!("Create and open"))
            .primary()
            .on_click(Self::in_desks(cx, |d, window, cx| {
                Self::add_desk(d, window, cx)
            }));
        let new = h_flex()
            .gap_2()
            .items_end()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(entry(t!("New profile"), Input::new(&d.new), p)),
            )
            .child(add.flex_none());
        v_flex()
            .gap_4()
            .child(note(why, p))
            .child(card(rows, p))
            .child(new)
            .children(refusal(d.error.clone(), p))
    }
}
