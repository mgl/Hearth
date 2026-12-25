//! The first launch: a name, a relay, or the profile one already has.

use super::*;

pub(in crate::app) const RELAY_EXAMPLE: &str = "relay.example.org:7443, or an invite link";
pub(in crate::app) const RELAY_HELP: &str = "The server that carries your encrypted messages and calls. \
    Use the same one as your contacts: ask the friend who invited you, or run your own.";

/// The browser uses the relay of the page it was served from.
const ASKS_RELAY: bool = cfg!(not(target_arch = "wasm32"));

pub(in crate::app) struct SetupDialog {
    pub(super) name: Entity<InputState>,
    relay: Entity<InputState>,
    error: Option<&'static str>,
}

impl HearthApp {
    pub(in crate::app) fn open_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let relay = self.relay.as_ref().map(|r| r.addr.clone());
        let name = Some(self.display_name.clone());
        let dialog = SetupDialog {
            name: Self::text_input("Your name", name, window, cx),
            relay: Self::text_input(RELAY_EXAMPLE, relay, window, cx),
            error: None,
        };
        self.open_modal(Modal::Setup(dialog), window, cx);
    }

    pub(super) fn apply_setup(&mut self, d: &mut SetupDialog, cx: &mut Context<Self>) -> bool {
        let (name, relay) = (typed(&d.name, cx), typed(&d.relay, cx));
        d.error = if name.is_empty() {
            Some("Type the name your friends will see.")
        } else if relay.is_empty() && self.relay.is_none() {
            Some("Type the address of a relay, or paste the link a friend sent you.")
        } else {
            None
        };
        if d.error.is_some() {
            return false;
        }
        if name != self.display_name {
            self.client.send(Command::SetDisplayName(name));
        }
        self.use_relay(&relay);
        true
    }

    pub(super) fn setup_dialog(
        &self,
        dialog: Dialog,
        d: &SetupDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let relay = d.relay.clone();
        let link = Button::new("setup-join")
            .label("Link to my other device")
            .outline()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                // both devices use the same relay
                this.use_relay(&typed(&relay, cx));
                this.open_join(window, cx)
            }));
        let restore = Button::new("setup-restore")
            .label("Restore a backup")
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.pick_backup(window, cx)));
        dialog
            .title("Welcome to Hearth")
            .child(
                v_flex()
                    .gap_4()
                    .child(note(
                        "No account, no email: your identity is a key made on this device.",
                        p,
                    ))
                    .child(field("Display name", Input::new(&d.name), p))
                    .when(ASKS_RELAY, |v| {
                        let relay = v_flex()
                            .gap_1()
                            .child(Input::new(&d.relay))
                            .child(small(RELAY_HELP, p));
                        v.child(field("Relay", relay, p))
                    })
                    .children(refusal(d.error, p))
                    .when(self.is_new(), |v| {
                        v.child(div().h_px().bg(p.border)).child(field(
                            "Already on Hearth?",
                            h_flex().flex_wrap().gap_2().child(link).child(restore),
                            p,
                        ))
                    }),
            )
            .footer(DialogFooter::new().child(Self::accept_button("Start", cx).primary()))
    }
}
