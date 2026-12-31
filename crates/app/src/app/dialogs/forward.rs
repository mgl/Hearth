//! Send a message again in another conversation.

use super::*;
use gpui_component::v_flex;

/// Conversations shown at once: the others are searched for.
const SHOWN: usize = 50;

pub(in crate::app) struct ForwardDialog {
    message: Box<MessageView>,
    pub search: Entity<InputState>,
}

impl HearthApp {
    pub(in crate::app) fn open_forward(
        &mut self,
        message: MessageView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let search = Self::text_input(t!("Search"), None, window, cx);
        cx.subscribe(&search, |_, _, e: &InputEvent, cx| {
            if let InputEvent::Change = e {
                cx.notify();
            }
        })
        .detach();
        let message = Box::new(message);
        let dialog = ForwardDialog { message, search };
        self.open_modal(Modal::Forward(dialog), window, cx);
    }

    /// The conversations found where the user may write.
    fn forwards_to(&self, query: &str) -> Vec<(ConvId, Option<String>, String)> {
        let mut found = self.named(query);
        found.retain(|(conv, channel, _)| {
            let ConvId::Group(g) = conv else { return true };
            let channels = self.groups.get(g).into_iter().flat_map(|g| &g.channels);
            let mut writable = channels.filter(|c| c.writable);
            writable.any(|c| Some(&c.name) == channel.as_ref())
        });
        found
    }

    /// Enter takes the first one found.
    pub(super) fn apply_forward(
        &mut self,
        d: &ForwardDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let query = typed(&d.search, cx).to_lowercase();
        let first = self.forwards_to(&query).into_iter().next();
        let Some((to, channel, name)) = first.filter(|_| !query.is_empty()) else {
            return false;
        };
        self.forward(&d.message, to, channel, &name, window, cx);
        true
    }

    fn forward(
        &mut self,
        m: &MessageView,
        to: ConvId,
        channel: Option<String>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.client.send(Command::Forward {
            conv: m.conv,
            id: m.id,
            to,
            channel: channel.clone(),
        });
        // seen there otherwise
        if self.current != Some(to) || self.channel != channel {
            let told = t!("Forwarded to %{name}.", name = name);
            window.push_notification(Notification::success(told), cx);
        }
    }

    pub(super) fn forward_dialog(
        &self,
        dialog: Dialog,
        d: &ForwardDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let query = typed(&d.search, cx).to_lowercase();
        let named = self.forwards_to(&query);
        let none = named.is_empty();
        let rows = named.into_iter().take(SHOWN).enumerate();
        let rows = rows.map(|(i, (to, channel, name))| {
            let shown = name.clone();
            nav_row(("forward-to", i), name.clone(), false, p)
                .h(scaled(38.))
                .child(match to {
                    ConvId::Direct(id) => self.face(&id, 22.).into_any_element(),
                    ConvId::Group(_) => icon(I::Hash, 16., p.muted_fg).into_any_element(),
                })
                .child(div().flex_1().min_w_0().truncate().child(shown))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let Some(Modal::Forward(d)) = &this.modal else {
                        return;
                    };
                    let m = d.message.clone();
                    this.forward(&m, to, channel.clone(), &name, window, cx);
                    this.close_modal(window, cx);
                }))
        });
        let list = v_flex()
            .id("forward-list")
            .max_h(px(300.))
            .overflow_y_scrollbar()
            .children(rows)
            .when(none, |d| d.child(note(t!("Nothing found."), p)));
        let search = Input::new(&d.search)
            .prefix(icon(I::Search, 14., p.muted_fg))
            .cleanable(true);
        let help = t!("It says that it was forwarded, not who wrote it.");
        dialog.titled(t!("Forward to…")).body(
            v_flex()
                .gap_3()
                .child(search)
                .child(list)
                .child(note(help, p)),
        )
    }
}
