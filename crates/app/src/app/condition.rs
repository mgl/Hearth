//! What the user has to know of their relay: that they are offline, that it is
//! slow or full, or that its operator will stop it.

use super::*;

/// How long before its time a relay that is gone is taken to be stopped as
/// announced: the operator's clock and ours differ.
const EARLY: u64 = 5 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum About {
    Offline,
    Trouble,
    Maintenance,
}

pub(super) struct Condition {
    about: About,
    pub text: SharedString,
}

/// From when to when, the date once if it is the same day.
fn until(m: &Maintenance) -> String {
    match same_day(m.start, m.end) {
        true => fmt_clock(m.end),
        false => fmt_time(m.end),
    }
}

/// What the operator had to say, after the rest.
fn with_note(text: Cow<'_, str>, m: &Maintenance) -> SharedString {
    match m.note.as_str() {
        "" => text.into_owned().into(),
        note => format!("{text} “{note}”").into(),
    }
}

fn conditions(health: &Health, online: bool, now: u64) -> Vec<Condition> {
    let planned = health.maintenance.as_ref().filter(|m| now < m.end);
    let new = |about, text: SharedString| Condition { about, text };
    if !online {
        let text = match planned.filter(|m| now + EARLY >= m.start) {
            Some(m) => with_note(
                t!(
                    "The relay is stopped for maintenance, until %{time} at the latest. Your \
                     messages will be sent when it is back.",
                    time = fmt_time(m.end)
                ),
                m,
            ),
            None => t!("Offline: your messages will be sent when you reconnect.").into(),
        };
        return vec![new(About::Offline, text)];
    }
    let trouble = health.trouble.map(|t| match t {
        Trouble::Slow => t!(
            "The relay is slow for now: messages, files and calls may lag. Your connection is \
             not the cause."
        ),
        Trouble::MessagesFull => {
            t!("The relay is full: it takes no more messages for people who are away.")
        }
        Trouble::FilesFull => t!("The relay is full: it takes no more files for now."),
        Trouble::NotStoring => {
            t!("The relay cannot store anything for now: your messages may not be sent.")
        }
    });
    let maintenance = planned.map(|m| {
        let text = match now < m.start {
            true => t!(
                "Maintenance of the relay: planned stop (%{from}), until %{to} at the latest.",
                from = fmt_time(m.start),
                to = until(m)
            ),
            false => t!(
                "Maintenance of the relay under way, until %{time} at the latest: it may stop at \
                 any time.",
                time = fmt_time(m.end)
            ),
        };
        new(About::Maintenance, with_note(text, m))
    });
    let trouble = trouble.map(|t| new(About::Trouble, t.into()));
    trouble.into_iter().chain(maintenance).collect()
}

impl HearthApp {
    pub(super) fn conditions(&self, now: u64) -> Vec<Condition> {
        let online = matches!(self.conn, ConnState::Connected { .. });
        conditions(&self.relay_health, online, now)
    }

    /// The relay says how it does. What the user closed comes back if it
    /// starts again, or is not what was announced.
    pub(super) fn relay_does(&mut self, health: Health) {
        if health.trouble != self.relay_health.trouble {
            self.health_seen.trouble = None;
        }
        self.relay_health = health;
    }

    fn was_closed(&self, about: About) -> bool {
        let (seen, now) = (&self.health_seen, &self.relay_health);
        match about {
            About::Offline => false,
            About::Trouble => seen.trouble == now.trouble,
            About::Maintenance => seen.maintenance == now.maintenance,
        }
    }

    /// Strips above the messages. `offline`: say so if we are.
    pub(super) fn render_condition(
        &self,
        offline: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let all = self.conditions(now_millis()).into_iter();
        let shown =
            all.filter(|c| (offline || c.about != About::Offline) && !self.was_closed(c.about));
        shown
            .map(|c| {
                let (name, color) = match c.about {
                    About::Offline => (I::WifiOff, p.warning),
                    About::Trouble => (I::TriangleAlert, p.warning),
                    About::Maintenance => (I::Info, p.muted_fg),
                };
                let close = (c.about != About::Offline).then(|| {
                    Button::new(("close-condition", c.about as usize))
                        .icon(I::X)
                        .ghost()
                        .xsmall()
                        .tooltip(t!("Close"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let now = this.relay_health.clone();
                            match c.about {
                                About::Trouble => this.health_seen.trouble = now.trouble,
                                _ => this.health_seen.maintenance = now.maintenance,
                            }
                            cx.notify();
                        }))
                });
                h_flex()
                    .flex_none()
                    .w_full()
                    .gap_2()
                    .px_5()
                    .py_1p5()
                    .bg(color.opacity(0.12))
                    .border_b_1()
                    .border_color(p.border)
                    .text_xs()
                    .text_color(p.fg)
                    .child(icon(name, 13., color).flex_none())
                    .child(div().flex_1().min_w_0().child(said(c.text)))
                    .children(close)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 3600 * 1000;

    fn says(health: &Health, online: bool, now: u64) -> Vec<(About, String)> {
        let all = conditions(health, online, now).into_iter();
        all.map(|c| (c.about, c.text.to_string())).collect()
    }

    #[test]
    fn nothing_is_said_of_a_relay_that_does_well() {
        assert!(says(&Health::default(), true, 0).is_empty());
        let offline = says(&Health::default(), false, 0);
        assert!(matches!(&offline[..], [(About::Offline, t)] if t.starts_with("Offline")));
    }

    #[test]
    fn a_maintenance_is_told_before_during_and_while_the_relay_is_gone() {
        let health = Health {
            trouble: Some(Trouble::Slow),
            maintenance: Some(Maintenance {
                start: 10 * HOUR,
                end: 11 * HOUR,
                note: "New disk".into(),
            }),
        };
        let at = |online, now| says(&health, online, now);
        let before = at(true, 9 * HOUR);
        assert_eq!(before[0].0, About::Trouble);
        assert!(before[0].1.contains("slow"));
        assert_eq!(before[1].0, About::Maintenance);
        assert!(before[1].1.contains("planned stop"));
        assert!(
            before[1].1.ends_with("latest. “New disk”"),
            "{}",
            before[1].1
        );
        assert!(at(true, 10 * HOUR)[1].1.contains("under way"));
        assert_eq!(at(true, 11 * HOUR).len(), 1, "over");

        let gone = |now| at(false, now).remove(0).1;
        assert!(gone(10 * HOUR - EARLY - 1).starts_with("Offline"));
        assert!(gone(10 * HOUR - EARLY).contains("stopped for maintenance"));
        assert!(gone(11 * HOUR).starts_with("Offline"));
    }
}
