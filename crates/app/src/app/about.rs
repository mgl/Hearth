//! What this version of Clos is, whether there is a newer one, and where to
//! learn more or ask for help.

use super::settings::{card, row};
use super::*;

const SITE: &str = "https://mgl.github.io/clos/";
const SOURCE: &str = "https://github.com/mgl/clos";
const VERSION: &str = env!("CARGO_PKG_VERSION");

impl ClosApp {
    pub(super) fn about_part(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_4()
            .child(name_and_version(p))
            .child(section_title(t!("Updates"), p))
            .child(card(self.updates_rows(p, cx), p))
            .child(section_title(t!("Help"), p))
            .child(card(
                links(help(), p)
                    .chain([details_row(p, cx).into_any_element()])
                    .chain(self.log_rows(p, cx)),
                p,
            ))
            .child(section_title(t!("The project"), p))
            .child(card(links(project(), p), p))
            .children(uninstall_card(p, cx))
    }

    /// The browser gets the version that the site has.
    #[cfg(target_arch = "wasm32")]
    fn updates_rows(&self, p: Pal, _: &mut Context<Self>) -> Vec<Div> {
        let help = t!("Reload the page to get the version that this site offers.");
        vec![row(t!("Nothing to install"), help, div(), p)]
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn updates_rows(&self, p: Pal, cx: &mut Context<Self>) -> Vec<Div> {
        if !clos_client::update::ENABLED {
            let help = t!("It was built from the source code, and never looks for a new one.");
            let see = Button::new("versions")
                .label(t!("See the versions"))
                .small()
                .on_click(|_, _, cx| cx.open_url(&format!("{SOURCE}/releases")));
            let title = t!("This version does not update itself");
            return vec![row(title, help, see, p)];
        }
        let text = (
            t!("Keep Clos up to date"),
            t!(
                "Downloads new versions, and installs them when Clos starts. Asks GitHub \
                 once a day, which shows it your IP address, or that of your proxy."
            ),
        );
        let set = |this: &mut Self, on, _: &mut Window, cx: &mut Context<Self>| {
            this.updates = on;
            this.client.send(Command::SetUpdates(on));
            match on {
                true => crate::updates::look_now(cx),
                false => crate::updates::forget(),
            }
        };
        let keep = self.option_in("updates", text, self.updates, set, p, cx);
        let state = self.updates.then(|| update_state(p));
        state.into_iter().chain([keep]).collect()
    }
}

impl ClosApp {
    /// The browser has them in its console.
    #[cfg(target_arch = "wasm32")]
    fn log_rows(&self, _: Pal, _: &mut Context<Self>) -> Vec<AnyElement> {
        Vec::new()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn log_rows(&self, p: Pal, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use clos_client::logs;
        let Some(file) = logs::file() else {
            return Vec::new();
        };
        let show = Button::new("show-log")
            .label(t!("Show the file"))
            .small()
            .on_click(move |_, _, cx| cx.reveal_path(&file));
        let help = t!(
            "What Clos did and what went wrong, to show to someone who helps you. It can name \
             your relay and your devices, never a message, a contact or a key. It stays on this \
             computer."
        );
        let text = (
            t!("Detailed log"),
            t!("Turn it on, then do again what fails. Until you quit Clos."),
        );
        let set = |_: &mut Self, on| logs::set_detailed(on);
        let detailed = self.option("detailed-log", text, logs::detailed(), set, p, cx);
        vec![
            row(t!("Log file"), help, show, p).into_any_element(),
            detailed.into_any_element(),
        ]
    }
}

/// A browser has nothing installed.
#[cfg(target_arch = "wasm32")]
fn uninstall_card(_: Pal, _: &mut Context<ClosApp>) -> Option<Div> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn uninstall_card(p: Pal, cx: &mut Context<ClosApp>) -> Option<Div> {
    let open = Button::new("uninstall")
        .label(t!("Uninstall…"))
        .small()
        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(Asked::Uninstall)));
    let help =
        t!("Takes Clos off this computer. Your profile stays, unless you choose to delete it too.");
    Some(card([row(t!("Uninstall Clos"), help, open, p)], p))
}

fn name_and_version(p: Pal) -> Div {
    h_flex().gap_4().child(super::parts::mark(64., p.fg)).child(
        v_flex()
            .min_w_0()
            .gap_0p5()
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg)
                    .child("Clos"),
            )
            .child(small(t!("Version %{version}", version = VERSION), p))
            .child(small(t!("Messages and calls encrypted end to end."), p)),
    )
}

/// Whether there is a newer version, and what to do about it.
#[cfg(not(target_arch = "wasm32"))]
fn update_state(p: Pal) -> Div {
    use crate::updates::{self, Look};
    let (look, found) = updates::state();
    let checked = match look {
        Look::Done(at) => at.duration_since(std::time::UNIX_EPOCH).ok(),
        _ => None,
    };
    let checked = checked.map_or_else(Default::default, |at| {
        t!(
            "Last check: %{time}",
            time = fmt_time(at.as_millis() as u64)
        )
    });
    let button = |label| Button::new("update-now").label(label).small();
    if let Some(found) = found {
        let (text, label) = updates::told(&found);
        let take = button(label)
            .primary()
            .on_click(move |_, _, cx| updates::take(&found, cx));
        return row(text, checked, take, p);
    }
    let check = |label| button(label).on_click(|_, _, cx| updates::look_now(cx));
    match look {
        // as soon as Clos starts
        Look::NotYet => row(t!("Not checked yet"), checked, check(t!("Check now")), p),
        Look::Now => row(
            t!("Looking for a new version…"),
            t!("If there is one, it is downloaded too."),
            Button::new("update-now")
                .small()
                .waits(t!("Check now"), true),
            p,
        ),
        Look::Done(_) => row(t!("Clos is up to date"), checked, check(t!("Check now")), p),
        Look::Failed => row(
            t!("Could not look for a new version"),
            t!("Clos tries again by itself. Is this computer online?"),
            check(t!("Try again")),
            p,
        ),
    }
}

/// A page of the web: its icon, its name, what is there and its address.
type Page = (I, Cow<'static, str>, Cow<'static, str>, String);

fn help() -> [Page; 3] {
    [
        (
            I::Info,
            t!("User guide"),
            t!("How to use Clos, and what it protects you from."),
            SITE.into(),
        ),
        (
            I::CircleAlert,
            t!("Report a problem"),
            t!("On GitHub, where everyone can read it."),
            format!("{SOURCE}/issues/new?template=bug.yml&version={VERSION}"),
        ),
        (
            I::ShieldCheck,
            t!("Report a security flaw"),
            t!("In private, so that it is fixed before it is known."),
            format!("{SOURCE}/security/advisories/new"),
        ),
    ]
}

fn project() -> [Page; 2] {
    [
        (
            I::Globe,
            t!("Source code"),
            t!("Everyone can read it, check it and improve it."),
            SOURCE.into(),
        ),
        (
            I::FileText,
            t!("License"),
            t!("Free software, under the Apache 2.0 license."),
            format!("{SOURCE}/blob/main/LICENSE"),
        ),
    ]
}

/// Pages that open in the browser.
fn links<const N: usize>(pages: [Page; N], p: Pal) -> impl Iterator<Item = AnyElement> {
    let rows = pages.map(|(face, title, text, url)| {
        h_flex()
            .id(SharedString::from(url.clone()))
            .pressable(Role::Link, title.clone(), p)
            .gap_3()
            .cursor_pointer()
            .child(icon(face, 18., p.muted_fg))
            .child(row(title, text, div(), p).flex_1().min_w_0())
            .child(icon(I::ExternalLink, 14., p.muted_fg))
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element()
    });
    rows.into_iter()
}

/// What whoever looks into a problem asks for first.
fn details_row(p: Pal, cx: &App) -> Div {
    let copy = Button::new("copy-details")
        .icon(I::Copy)
        .label(t!("Copy"))
        .small()
        .on_click(|_, window, cx| {
            let text = details(window, cx);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            window.push_notification(t!("Copied."), cx);
        });
    let help = t!("To add to the report of a problem. Nothing in it says who you are.");
    row(
        t!("Details of this version"),
        format!("{help}\n{}", system(cx)),
        copy,
        p,
    )
}

/// The system, and on Linux what draws its windows.
fn system(cx: &App) -> String {
    let desktop = match cx.compositor_name() {
        "" => String::new(),
        name => format!(", {name}"),
    };
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    match cfg!(target_arch = "wasm32") {
        true => "browser".into(),
        false => format!("{os} {arch}{desktop}"),
    }
}

/// In English, whatever the language: others read it.
fn details(window: &Window, cx: &App) -> String {
    let mut text = format!("Clos {VERSION}\nSystem: {}", system(cx));
    if let Some(gpu) = window.gpu_specs() {
        let (device, driver) = (gpu.device_name, gpu.driver_name);
        text += &format!("\nGraphics: {device} ({driver} {})", gpu.driver_info);
    }
    text
}
