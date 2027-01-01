//! What is said before a link that may lie opens, or a program is saved.

use super::*;

impl HearthApp {
    pub(super) fn link_dialog(
        &self,
        dialog: Dialog,
        to: &Target,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let why = match &to.doubt {
            Some(Doubt::Starts(start)) => t!(
                "The link starts with “%{start}”, but that is not where it leads.",
                start = start
            ),
            Some(Doubt::Letters(shown)) => t!(
                "It shows as “%{name}”, but some of these letters only look like others: this is \
                 another site.",
                name = shown
            ),
            Some(Doubt::Number) | None => {
                t!("This site is a number, without a name. Known sites have one.")
            }
        };
        dialog
            .titled(t!("This link may be a trap"))
            .body(
                v_flex()
                    .gap_3()
                    .child(note(t!("It leads to this site:"), p))
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(p.radius)
                            .bg(p.muted.opacity(0.5))
                            .font_family(crate::theme::MONO)
                            .text_sm()
                            .child(said(to.site.clone())),
                    )
                    .child(note(why, p))
                    .child(note(
                        t!("Type no password there, unless you are sure of the site."),
                        p,
                    )),
            )
            .footer(self.danger_footer(t!("Open anyway"), cx))
    }

    pub(super) fn program_dialog(
        &self,
        dialog: Dialog,
        m: &MessageView,
        program: &Program,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let name = m.attachment.as_ref().map_or("", |a| &a.name);
        let lies = program.passes_for.as_ref().map(|other| {
            let text = t!(
                "Its name passes for that of a .%{other} file, but it ends with .%{end}.",
                other = other,
                end = program.end
            );
            div().text_sm().text_color(p.danger).child(said(text))
        });
        dialog
            .titled(t!("This file can run a program"))
            .body(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(said(name.to_string())),
                    )
                    .children(lies)
                    .child(note(
                        t!(
                            "Once opened, it can read your files, your passwords and your \
                             messages. Open it only if you expected it from %{name}: their \
                             account may be in other hands.",
                            name = self.name_of(&m.from)
                        ),
                        p,
                    )),
            )
            .footer(self.danger_footer(t!("Save anyway"), cx))
    }
}
