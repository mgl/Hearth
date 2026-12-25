//! The dialogs that add a device to our identity, or make this one a device
//! of someone who is already on Hearth.

use super::*;
use gpui::{Bounds, canvas, fill, point, size};
use qrcode::{Color, QrCode};

/// The link that makes a phone one of our devices, and its QR code.
pub(in crate::app) struct ShownLink {
    link: String,
    qr: Arc<QrCode>,
}

impl ShownLink {
    fn new(link: String) -> Option<Self> {
        let qr = Arc::new(QrCode::new(&link).ok()?);
        Some(Self { link, qr })
    }
}

/// Black on white in either theme, as scanners want it.
fn qr_code(qr: Arc<QrCode>) -> impl IntoElement {
    // whole pixels at the usual scales of screens, so no line shows between rows
    const DOT: f32 = 4.;
    const MARGIN: f32 = 4. * DOT;
    let side = px(qr.width() as f32 * DOT);
    let paint = move |b: Bounds<gpui::Pixels>, (), window: &mut Window, _: &mut gpui::App| {
        for (y, row) in qr.to_colors().chunks(qr.width()).enumerate() {
            let mut x = 0;
            for run in row.chunk_by(|a, b| a == b) {
                if run[0] == Color::Dark {
                    let at = point(px(x as f32 * DOT), px(y as f32 * DOT));
                    let dots = size(px(run.len() as f32 * DOT), px(DOT));
                    window.paint_quad(fill(Bounds::new(b.origin + at, dots), gpui::black()));
                }
                x += run.len();
            }
        }
    };
    h_flex().justify_center().child(
        div()
            .p(px(MARGIN))
            .rounded_md()
            .bg(gpui::white())
            .child(canvas(|_, _, _| (), paint).size(side)),
    )
}

/// What the main device calls this one unless the user says otherwise.
fn default_name() -> &'static str {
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
    pub(in crate::app) fn role(&self) -> &'static str {
        if self.is_main() {
            "Main device"
        } else {
            "Linked device"
        }
    }

    pub(in crate::app) fn open_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = Self::text_input("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-X", None, window, cx);
        let name = Some(default_name().to_string());
        let name = Self::text_input("Laptop", name, window, cx);
        self.open_modal(Modal::Join([code, name]), window, cx);
    }

    /// A dialog that shows how linking goes was closed.
    pub(super) fn stop_linking(&self) {
        // the copy of the profile goes on by itself
        if !matches!(self.linking, LinkStep::Idle | LinkStep::Copying) {
            self.client.send(Command::CancelLinking);
        }
    }

    pub(in crate::app) fn linking_changed(&mut self, step: LinkStep) {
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
        self.device_link = match (&step, &self.relay) {
            (LinkStep::Code(code), Some(relay)) => {
                let (code, relay) = (code.clone(), relay.clone());
                ShownLink::new(DeviceLink { code, relay }.link())
            }
            _ => None,
        };
        self.linking = step;
    }

    pub(super) fn devices_dialog(&self, dialog: Dialog, p: Pal, cx: &mut Context<Self>) -> Dialog {
        let main = self.is_main();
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
                                let kind = Modal::RemoveDevice(key, shown.clone());
                                this.open_modal(kind, window, cx)
                            })),
                    )
                })
        });
        let step = match &self.linking {
            LinkStep::Code(code) => v_flex()
                .gap_2()
                .child(note(
                    "On a phone, scan this with Hearth. On a computer, start Hearth with the \
                     same relay, choose “Link to my other device” and type the code. It serves \
                     once, for ten minutes. Show it to nobody.",
                    p,
                ))
                .children(self.device_link.as_ref().map(|l| qr_code(l.qr.clone())))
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
                        .children(self.device_link.as_ref().map(|l| {
                            let link = l.link.clone();
                            Button::new("copy-link")
                                .icon(I::Link)
                                .outline()
                                .tooltip("Copy the link, for a phone without a camera")
                                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()))
                                }))
                        }))
                }),
            LinkStep::Confirm { name } => {
                let name = if name.is_empty() { "A device" } else { name };
                v_flex()
                    .gap_3()
                    .child(note(
                        format!(
                            "“{name}” typed the code. Add it only if it is yours: it gets your \
                             contacts, groups and messages, and writes in your name."
                        ),
                        p,
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("device-add")
                                    .label("Add it")
                                    .primary()
                                    .on_click(self.sends(Command::ConfirmDevice)),
                            )
                            .child(
                                Button::new("device-refuse")
                                    .label("Refuse")
                                    .outline()
                                    .on_click(self.sends(Command::CancelLinking)),
                            ),
                    )
            }
            LinkStep::Copying => v_flex().child(note("Copying your profile to the new device…", p)),
            LinkStep::Idle | LinkStep::Waiting if main => v_flex().child(
                Button::new("device-link")
                    .icon(I::Plus)
                    .label("Add a device")
                    .outline()
                    .on_click(self.sends(Command::LinkDevice)),
            ),
            LinkStep::Idle | LinkStep::Waiting => v_flex().child(note(
                "Devices are added and removed from your main device.",
                p,
            )),
        };
        dialog
            .title("Your devices")
            .child(
                v_flex()
                    .gap_4()
                    .child(note(
                        "Your messages come to all of them. One that you remove gets nothing \
                         more, and keeps what it has.",
                        p,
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
            .child(v_flex().gap_4().child(note(text, p)).when(idle, |d| {
                d.child(field("Code", Input::new(code), p)).child(field(
                    "Name of this device",
                    Input::new(name),
                    p,
                ))
            }))
            .footer(self.footer(idle.then_some("Link"), cx))
    }
}
