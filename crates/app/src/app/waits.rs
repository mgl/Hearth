//! What takes a while says so, and how far it is: a dialog whose button
//! turns until it is done, a line above the composer. Nothing says so before
//! it has lasted a second ([`is_slow`]).

use super::*;
use gpui_component::progress::Progress;
use hearth_client::{GroupProgress, GroupStep, Make};

/// Since when, or what of it is done.
#[derive(Default)]
pub(super) struct Waits {
    /// The open dialog, for what it asked.
    pub(super) dialog: Option<u64>,
    /// A picture of someone or of a group being made.
    pub(super) picture: Option<u64>,
    /// Files just chosen, looked at before they are sent or shown.
    looking: Option<(usize, u64)>,
    /// Files given to the core that no message shows yet.
    preparing: Option<(usize, u64)>,
    /// Bytes of the profile copied to another device, and all of them.
    copied: Option<(u64, u64)>,
    groups: HashMap<GroupId, GroupProgress>,
    /// A group was asked for: it opens as it comes.
    pub(super) creates: bool,
}

/// `done` of `total`, in percent.
fn percent(done: u64, total: u64) -> f32 {
    (done as f64 * 100. / total.max(1) as f64) as f32
}

/// How far something is: a thin bar, which `what` names.
fn bar(id: &'static str, value: f32, what: impl Into<SharedString>) -> Progress {
    Progress::new(id)
        .xsmall()
        .value(value)
        .accessibility_label(what)
}

/// The picture of someone or of a group, made away from what draws the
/// window: in a browser, by a worker.
pub(super) async fn picture_of(
    image: Vec<u8>,
    #[cfg_attr(target_arch = "wasm32", expect(unused))] on: gpui::BackgroundExecutor,
) -> Result<Vec<u8>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    return on.spawn(async move { Make::Picture.of(&image) }).await;
    #[cfg(target_arch = "wasm32")]
    match hearth_client::make_aside(Make::Picture, vec![image]).await {
        Ok(mut made) => made.pop().unwrap_or_else(|| Err(String::new())),
        Err(e) => Err(e.to_string()),
    }
}

impl HearthApp {
    /// The open dialog stays until what it asked is done
    /// ([`Self::dialog_done`]), or fails ([`Self::dialog_failed`]).
    pub(super) fn dialog_waits(&mut self, cx: &mut Context<Self>) {
        self.waits.dialog = Some(now_ms());
        self.draw_once_slow(cx);
    }

    pub(super) fn dialog_done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.waits.dialog.is_some() {
            self.close_modal(window, cx);
        }
    }

    /// It can be tried again.
    pub(super) fn dialog_failed(&mut self, cx: &mut Context<Self>) {
        if self.waits.dialog.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn looks_at(&mut self, files: Option<usize>, cx: &mut Context<Self>) {
        self.waits.looking = files.map(|n| (n, now_ms()));
        self.draw_once_slow(cx);
        cx.notify();
    }

    pub(super) fn on_preparing(&mut self, files: usize, cx: &mut Context<Self>) {
        if files > 0 && self.waits.preparing.is_none() {
            self.draw_once_slow(cx);
        }
        let since = self.waits.preparing.map_or_else(now_ms, |(_, since)| since);
        self.waits.preparing = (files > 0).then_some((files, since));
    }

    pub(super) fn on_group_progress(&mut self, group: GroupId, progress: Option<GroupProgress>) {
        match progress {
            Some(p) => self.waits.groups.insert(group, p),
            None => self.waits.groups.remove(&group),
        };
    }

    pub(super) fn on_copied(&mut self, copied: Option<(u64, u64)>) {
        self.waits.copied = copied;
    }

    /// How much of the profile is copied, under what says that it is.
    pub(super) fn copy_bar(&self) -> Option<Progress> {
        let (done, total) = self.waits.copied?;
        Some(bar("copied", percent(done, total), t!("Profile copied")))
    }

    /// What goes on in this conversation, above the composer.
    pub(super) fn render_waits(&self, conv: ConvId, p: Pal) -> Option<Div> {
        let line = |text: SharedString| div().text_xs().text_color(p.muted_fg).child(said(text));
        let group = match &conv {
            ConvId::Group(g) => self.waits.groups.get(g),
            ConvId::Direct(_) => None,
        };
        let group =
            group.map(|g| {
                let (done, total) = (g.done, g.total);
                let text: SharedString = match g.step {
                GroupStep::Inviting => {
                    t!("Inviting members: %{done} of %{total}", done = done, total = total)
                }
                GroupStep::GivingKeys => t!(
                    "Giving members the key to read you: %{done} of %{total}. Your next messages \
                     will go faster.",
                    done = done,
                    total = total
                ),
            }
            .into();
                let value = percent(done as u64, total as u64);
                v_flex().gap_1p5().child(line(text.clone())).child(bar(
                    "group-progress",
                    value,
                    text,
                ))
            });
        let files = [self.waits.looking, self.waits.preparing];
        let mut slow = files.into_iter().flatten().filter(|(_, s)| is_slow(*s));
        let files = slow.next().map(|(n, _)| {
            let text = counted("Preparing 1 file…", "Preparing %{count} files…", n as u64);
            line(text)
        });
        (group.is_some() || files.is_some()).then(|| {
            v_flex()
                .flex_shrink_0()
                .w_full()
                .max_w(px(COLUMN_W))
                .mx_auto()
                .px_5()
                .py_1p5()
                .gap_1p5()
                .children(group)
                .children(files)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_is_as_full_as_what_is_done() {
        assert_eq!(percent(0, 0), 0.);
        assert_eq!(percent(1, 4), 25.);
        assert_eq!(percent(u64::MAX, u64::MAX), 100.);
    }
}
