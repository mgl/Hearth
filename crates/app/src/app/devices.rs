//! The dialogs that add a device to our identity, or make this one a device
//! of someone who is already on Hearth.

use super::*;

/// What the main device calls this one unless the user says otherwise.
pub(super) fn default_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows computer",
        "macos" => "Mac",
        "linux" => "Linux computer",
        _ => "Browser",
    }
}

impl HearthApp {
    /// Whether we are the device that adds and removes the others.
    fn is_main(&self) -> bool {
        self.own_devices.iter().any(|d| d.main && d.this)
    }

    /// What this device is for our identity, in the settings.
    pub(super) fn role(&self) -> &'static str {
        if self.is_main() {
            "Main device"
        } else {
            "Linked device"
        }
    }

    /// A dialog that shows how linking goes was closed.
    pub(super) fn stop_linking(&self) {
        // the copy of the profile goes on by itself
        if !matches!(self.linking, LinkStep::Idle | LinkStep::Copying) {
            self.client.send(Command::CancelLinking);
        }
    }

    pub(super) fn linking_changed(&mut self, step: LinkStep) {
        tracing::debug!(
            "ui: linking {}",
            match step {
                LinkStep::Idle => "over",
                LinkStep::Code(_) => "code",
                LinkStep::Confirm { .. } => "asked",
                LinkStep::Waiting => "waiting",
                LinkStep::Copying => "copying",
            }
        );
        self.linking = step;
    }

    pub(super) fn devices_dialog(&self, dialog: Dialog, p: Pal, cx: &mut Context<Self>) -> Dialog {
        let main = self.is_main();
        let muted = |text: SharedString| div().text_sm().text_color(p.muted_fg).child(text);
        let devices = self.own_devices.iter().enumerate().map(|(i, d)| {
            let name = match (&*d.name, d.main) {
                ("", true) => "Main device",
                ("", false) => "Device",
                (name, _) => name,
            };
            let role = match (d.main, d.this) {
                (true, true) => "Adds and removes the others · this device",
                (true, false) => "Adds and removes the others",
                (false, true) => "This device",
                (false, false) => "Linked device",
            };
            let (key, shown) = (d.key, SharedString::from(name.to_string()));
            h_flex()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .child(div().truncate().child(name.to_string()))
                        .child(div().text_xs().text_color(p.muted_fg).child(role)),
                )
                .when(main && !d.this, |row| {
                    row.child(
                        Button::new(("remove-device", i))
                            .label("Remove")
                            .danger()
                            .outline()
                            .small()
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                let kind = ModalKind::RemoveDevice(key, shown.clone());
                                this.open_modal(kind, window, cx)
                            })),
                    )
                })
        });
        let step = match &self.linking {
            LinkStep::Code(code) => v_flex()
                .gap_2()
                .child(muted(
                    "On the new device, start Hearth with the same relay, choose “Link to my \
                     other device” and type this code. It serves once, for ten minutes. Show it \
                     to nobody."
                        .into(),
                ))
                .child({
                    let copied = code.clone();
                    h_flex()
                        .gap_2()
                        .child(mono_box(code.clone(), p).flex_1().min_w_0().text_base())
                        .child(
                            Button::new("copy-code")
                                .icon(I::Copy)
                                .outline()
                                .tooltip("Copy the code")
                                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
                                })),
                        )
                }),
            LinkStep::Confirm { name } => {
                let name = if name.is_empty() { "A device" } else { name };
                v_flex()
                    .gap_3()
                    .child(muted(
                        format!(
                            "“{name}” typed the code. Add it only if it is yours: it gets your \
                             contacts, groups and messages, and writes in your name."
                        )
                        .into(),
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("device-add")
                                    .label("Add it")
                                    .primary()
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                        this.client.send(Command::ConfirmDevice)
                                    })),
                            )
                            .child(
                                Button::new("device-refuse")
                                    .label("Refuse")
                                    .outline()
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                        this.client.send(Command::CancelLinking)
                                    })),
                            ),
                    )
            }
            LinkStep::Copying => {
                v_flex().child(muted("Copying your profile to the new device…".into()))
            }
            LinkStep::Idle | LinkStep::Waiting if main => v_flex().child(
                Button::new("device-link")
                    .icon(I::Plus)
                    .label("Add a device")
                    .outline()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        this.client.send(Command::LinkDevice)
                    })),
            ),
            LinkStep::Idle | LinkStep::Waiting => v_flex().child(muted(
                "Devices are added and removed from your main device.".into(),
            )),
        };
        dialog
            .title("Your devices")
            .child(
                v_flex()
                    .gap_4()
                    .child(muted(
                        "Your messages come to all of them. One that you remove gets nothing \
                         more, and keeps what it has."
                            .into(),
                    ))
                    .child(v_flex().gap_2().children(devices))
                    .child(div().h_px().bg(p.border))
                    .child(step),
            )
            .footer(self.footer(None, cx))
    }

    pub(super) fn join_dialog(
        &self,
        dialog: Dialog,
        [code, name]: &[Entity<InputState>; 2],
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let text = match self.linking {
            LinkStep::Waiting => "Now accept this device on the other one.",
            LinkStep::Copying => "Copying your profile…",
            _ => {
                "On the device you already use, open Settings, Devices…, then “Add a device”. It \
                 shows a code to type here. Both have to use the same relay."
            }
        };
        let idle = self.linking == LinkStep::Idle;
        dialog
            .title("Link to my other device")
            .child(
                v_flex()
                    .gap_4()
                    .child(div().text_sm().text_color(p.muted_fg).child(text))
                    .when(idle, |d| {
                        d.child(field("Code", Input::new(code), p)).child(field(
                            "Name of this device",
                            Input::new(name),
                            p,
                        ))
                    }),
            )
            .footer(self.footer(idle.then_some(("Link", false)), cx))
    }
}
