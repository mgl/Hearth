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
                    ))
                    .children(self.virus_total(m, p, cx)),
            )
            .footer(self.danger_footer(t!("Save anyway"), cx))
    }

    pub(super) fn virus_dialog(
        &self,
        dialog: Dialog,
        m: &MessageView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let name = m.attachment.as_ref().map_or("", |a| &a.name);
        dialog
            .titled(t!("Your antivirus found a virus"))
            .body(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(said(name.to_string())),
                    )
                    .child(note(
                        t!(
                            "Hearth did not save this file. Tell %{name}: they may not know.",
                            name = self.name_of(&m.from)
                        ),
                        p,
                    ))
                    .child(div().text_sm().text_color(p.danger).child(said(t!(
                        "An antivirus is seldom wrong. If you save this file and open it, it \
                             can take your files, your passwords and your messages."
                    ))))
                    .children(self.virus_total(m, p, cx)),
            )
            .footer(self.danger_footer(t!("Save anyway"), cx))
    }

    /// What asks VirusTotal about a file: only if the user wants to, since it
    /// learns which file that is, and from which address one asks.
    fn virus_total(&self, m: &MessageView, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let size = m.attachment.as_ref()?.size;
        if size > MAX_IN_MEMORY {
            return None;
        }
        let lookup = self.lookup.as_ref().filter(|(id, _)| *id == m.id);
        let lookup = lookup.map(|(_, l)| l);
        let waits = matches!(lookup, Some(Lookup::Waits));
        let text = match lookup {
            None => t!("The site gets the fingerprint of the file, not the file."),
            Some(Lookup::Waits) => t!("Downloading the file to know its fingerprint…"),
            Some(Lookup::Ready(_)) => {
                t!("If the site does not know this file, that does not make it safe.")
            }
            Some(Lookup::Failed) => t!("The file could not be downloaded."),
        };
        let label = match lookup {
            Some(Lookup::Ready(_)) => t!("Open its page on VirusTotal"),
            _ => t!("Check on VirusTotal"),
        };
        let m = m.clone();
        let button = Button::new("virus-total")
            .icon(I::ExternalLink)
            .label(label)
            .outline()
            .loading(waits)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.look_up(&m, cx)));
        Some(
            v_flex()
                .gap_1()
                .child(h_flex().child(button))
                .child(div().text_xs().text_color(p.muted_fg).child(said(text))),
        )
    }
}
