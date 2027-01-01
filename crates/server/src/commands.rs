//! The commands for the operator of a relay that runs.

use crate::Command;
use anyhow::{Result, bail};
use bytesize::ByteSize;
use hearth_proto::{MAX_NOTE, Maintenance, now_millis};
use hearth_server::admin::{self, Ask, Told};
use hearth_server::config::Config;
use hearth_server::health::{Share, Status};
use std::fmt::Write;
use std::process::ExitCode;
use std::time::Duration;

pub async fn run(command: Command, config: &Config) -> Result<ExitCode> {
    // for the requests to other machines
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match command {
        Command::Config { .. } => {}
        Command::Status { json } => return status(config, json).await,
        Command::Maintenance {
            starts_in,
            lasts,
            note,
            over,
        } => {
            let lasts = lasts.filter(|_| !over);
            let starts_in = starts_in.unwrap_or_default();
            let planned = lasts.map(|l| plan(now_millis(), starts_in, l, note));
            let planned = planned.transpose()?;
            admin::ask(config, Ask::Maintenance(planned.clone())).await?;
            match planned {
                Some(m) => println!("Announced: {}.", when(&m, now_millis())),
                None => println!("No longer announced."),
            }
        }
        Command::Backup { folder } => {
            let files = admin::back_up(config, &folder)?;
            println!(
                "{files} files copied to {}. They are secret: whoever has them can pass for this \
                 relay. To restore it, put them in the data folder of the new one before it starts.",
                folder.display()
            );
        }
        Command::TryAlert => {
            admin::ask(config, Ask::TryAlert).await?;
            println!("Sent.");
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn status(config: &Config, json: bool) -> Result<ExitCode> {
    let status = match admin::ask(config, Ask::Status).await {
        Ok(Told::Status(s)) => s,
        Ok(_) => bail!("the relay is of another version"),
        Err(e) => {
            eprintln!("{e:#}");
            return Ok(ExitCode::from(2));
        }
    };
    match json {
        true => println!("{}", serde_json::to_string_pretty(&status)?),
        false => print!("{}", shown(&status, now_millis())),
    }
    Ok(match status.problems.is_empty() {
        true => ExitCode::SUCCESS,
        false => ExitCode::from(1),
    })
}

fn plan(now: u64, starts_in: Duration, lasts: Duration, note: String) -> Result<Maintenance> {
    if note.chars().count() > MAX_NOTE || note.contains(char::is_control) {
        bail!("--note is over {MAX_NOTE} characters, or on several lines");
    }
    let start = now.saturating_add(starts_in.as_millis() as u64);
    let end = start.saturating_add(lasts.as_millis() as u64);
    Ok(Maintenance { start, end, note })
}

fn when(m: &Maintenance, now: u64) -> String {
    let lasts = span(Duration::from_millis(m.end.saturating_sub(m.start)));
    match m.start.checked_sub(now) {
        None | Some(0) => {
            let left = span(Duration::from_millis(m.end.saturating_sub(now)));
            format!("under way, over in {left} at most")
        }
        Some(before) => {
            let before = span(Duration::from_millis(before));
            format!("in {before}, for {lasts} at most")
        }
    }
}

/// The two largest units, as "3 days 4 hours".
fn span(time: Duration) -> String {
    // what was asked a moment ago is not "59 minutes"
    let minutes = (time.as_secs() + 30) / 60;
    let parts = [
        (minutes / 1440, "day"),
        (minutes / 60 % 24, "hour"),
        (minutes % 60, "minute"),
    ];
    let parts = parts.into_iter().filter(|(n, _)| *n > 0).take(2);
    let parts: Vec<_> = parts
        .map(|(n, unit)| format!("{n} {unit}{}", if n == 1 { "" } else { "s" }))
        .collect();
    match parts.is_empty() {
        true => "less than a minute".into(),
        false => parts.join(" "),
    }
}

fn shown(s: &Status, now: u64) -> String {
    let size = |bytes| ByteSize(bytes).to_string();
    let of = |s: Share| format!("{} of {}", size(s.used), size(s.max));
    let mut rows = vec![
        (
            "connections",
            format!("{} of {}", s.connections.used, s.connections.max),
        ),
        ("calls", format!("{}, with {} people", s.calls, s.in_calls)),
        (
            "messages",
            format!("{}, {} waiting", of(s.messages), s.messages_waiting),
        ),
        (
            "files",
            format!("{}, {} stored", of(s.files), s.files_stored),
        ),
    ];
    if let Some(disk) = s.disk {
        let left = size(disk.max.saturating_sub(disk.used));
        rows.push(("disk", format!("{left} left of {}", size(disk.max))));
    }
    if let Some(busy) = s.processor {
        rows.push(("processor", format!("{busy} %")));
    }
    if let Some(memory) = s.memory {
        rows.push(("memory", size(memory)));
    }
    if s.relays.max > 1 {
        let relays = format!("{} of {} reached", s.relays.used, s.relays.max);
        rows.push(("relays", relays));
    }
    if let Some(m) = &s.maintenance {
        rows.push(("maintenance", when(m, now)));
    }
    let name = match s.name.as_str() {
        "" => String::new(),
        name => format!("{name}, "),
    };
    let up = span(Duration::from_secs(s.uptime));
    let mut out = format!("{name}Hearth relay {}, up for {up}\n\n", s.version);
    for (what, is) in rows {
        let _ = writeln!(out, "  {what:<12} {is}");
    }
    match s.problems.is_empty() {
        true => out.push_str("\nAll is well.\n"),
        false => out.push_str("\nTo look at:\n"),
    }
    for p in &s.problems {
        let _ = writeln!(out, "- {p}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60_000;

    #[test]
    fn a_maintenance_is_planned_from_now() {
        let minutes = |n: u64| Duration::from_secs(60 * n);
        let m = plan(5, minutes(2), minutes(30), "new disk".into()).unwrap();
        let (start, end) = (5 + 2 * MINUTE, 5 + 32 * MINUTE);
        let note = "new disk".to_string();
        assert_eq!(m, Maintenance { start, end, note });
        assert_eq!(when(&m, 5), "in 2 minutes, for 30 minutes at most");
        let now = 5 + 2 * MINUTE;
        assert_eq!(when(&m, now), "under way, over in 30 minutes at most");
        let now = 5 + 22 * MINUTE;
        assert_eq!(when(&m, now), "under way, over in 10 minutes at most");
        let note = |n| plan(0, minutes(0), minutes(1), "é".repeat(n));
        assert!(note(MAX_NOTE).is_ok() && note(MAX_NOTE + 1).is_err());
        assert!(plan(0, minutes(0), minutes(1), "a\nb".into()).is_err());
    }

    #[test]
    fn spans_have_two_units() {
        for (seconds, says) in [
            (29, "less than a minute"),
            (30, "1 minute"),
            (7170, "2 hours"),
            (3600 + 60, "1 hour 1 minute"),
            (86_400 + 120, "1 day 2 minutes"),
            (3 * 86_400 + 5 * 3600 + 60, "3 days 5 hours"),
        ] {
            assert_eq!(span(Duration::from_secs(seconds)), says);
        }
    }

    #[test]
    fn the_status_has_what_applies() {
        let share = |used, max| Share { used, max };
        let mut s = Status {
            version: "1.2.3".into(),
            uptime: 7200,
            connections: share(3, 50),
            messages: share(1 << 20, 1 << 30),
            messages_waiting: 7,
            files: share(0, 2 << 30),
            calls: 1,
            in_calls: 2,
            relays: share(1, 1),
            ..Default::default()
        };
        let text = shown(&s, 0);
        assert_eq!(
            text,
            "Hearth relay 1.2.3, up for 2 hours\n\n\
             \x20 connections  3 of 50\n\
             \x20 calls        1, with 2 people\n\
             \x20 messages     1.0 MiB of 1.0 GiB, 7 waiting\n\
             \x20 files        0 B of 2.0 GiB, 0 stored\n\n\
             All is well.\n"
        );
        s.name = "Chess".into();
        s.disk = Some(share(1 << 30, 3 << 30));
        s.processor = Some(12);
        s.memory = Some(1 << 20);
        s.relays = share(2, 3);
        s.maintenance = plan(0, Duration::ZERO, Duration::from_secs(60), String::new()).ok();
        s.problems = vec!["the disk is nearly full".into()];
        let text = shown(&s, 0);
        for line in [
            "Chess, Hearth relay 1.2.3, up",
            "  disk         2.0 GiB left of 3.0 GiB\n",
            "  processor    12 %\n",
            "  memory       1.0 MiB\n",
            "  relays       2 of 3 reached\n",
            "  maintenance  under way, over in 1 minute at most\n",
            "\nTo look at:\n- the disk is nearly full\n",
        ] {
            assert!(text.contains(line), "{line:?} not in:\n{text}");
        }
        assert!(!text.contains("All is well"));
    }
}
