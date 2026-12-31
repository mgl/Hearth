//! What brings a friend here: our invite link, also as a QR code.

use super::*;
use gpui::{Bounds, canvas, fill, point, size};
use qrcode::{Color, EcLevel, QrCode};

/// A link and its QR code.
pub(in crate::app) struct ShownLink {
    pub(super) link: String,
    pub(super) qr: Arc<QrCode>,
}

impl ShownLink {
    pub(super) fn new(link: String) -> Option<Self> {
        // large dots rather than spare ones: it is read off a screen
        let qr = Arc::new(QrCode::with_error_correction_level(&link, EcLevel::L).ok()?);
        Some(Self { link, qr })
    }
}

/// Black on white in either theme, as scanners want it.
pub(super) fn qr_code(qr: Arc<QrCode>) -> impl IntoElement {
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

impl HearthApp {
    /// Our invite link, to send or to scan.
    pub(in crate::app) fn open_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match ShownLink::new(self.invite_link()) {
            Some(link) => self.open_modal(Modal::Invite(link), window, cx),
            // with a relay of so many certificates that no code holds them
            None => self.copy_invite(window, cx),
        }
    }

    pub(super) fn invite_dialog(
        &self,
        dialog: Dialog,
        shown: &ShownLink,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let help = t!(
            "Send this link to a friend, or have them scan the code. It opens Hearth, or says how \
             to get it, then adds you and brings them to your relay."
        );
        let copy = Button::new("invite-copy")
            .icon(I::Copy)
            .label(t!("Copy the link"))
            .primary()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.copy_invite(window, cx);
                this.close_modal(window, cx);
            }));
        let link = mono_box(shown.link.clone(), p).min_w_0().truncate();
        let alone = (!self.privacy.requests).then(|| {
            let told = t!(
                "You take no requests: add your friend too, or what they write does not reach you."
            );
            div().text_sm().text_color(p.warning).child(said(told))
        });
        dialog
            .titled(t!("Invite a friend"))
            .body(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(qr_code(shown.qr.clone()))
                    .child(link)
                    .children(alone),
            )
            .footer(DialogFooter::new().child(copy))
    }
}
