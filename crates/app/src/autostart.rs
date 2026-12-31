//! Starting Hearth when the user logs in (desktop). The system holds the
//! choice, where the user can change it too: it is read there each time.

use anyhow::Result;
use std::path::{Path, PathBuf};

/// Has the app start without its window.
pub const ARGUMENT: &str = "--background";

/// The program to start: that of an update takes the same place.
fn program() -> Result<PathBuf> {
    let program = std::env::current_exe()?;
    // what Linux adds once an update has replaced it
    let shown = program.to_string_lossy();
    Ok(match shown.strip_suffix(" (deleted)") {
        Some(path) => path.into(),
        None => program,
    })
}

/// Whether it starts by itself.
pub fn is_on() -> bool {
    imp::is_on()
}

pub fn set(on: bool) -> Result<()> {
    match on {
        true => imp::enable(&program()?),
        false => imp::disable(),
    }
}

/// Write `text` in place of the file, in a folder that may not be there yet.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn write(file: &Path, text: &str) -> Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    Ok(std::fs::write(file, text)?)
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn remove(file: &Path) -> Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// `~/.config/autostart`, which all the desktops read.
#[cfg(any(target_os = "linux", test))]
mod desktop_entry {
    use super::*;

    /// An argument of `Exec`: quoted, then escaped as any value.
    fn quoted(argument: &str) -> String {
        let mut quoted = String::from("\"");
        for c in argument.chars() {
            match c {
                '"' | '`' | '$' => quoted.extend(["\\\\", &c.to_string()]),
                '\\' => quoted.push_str("\\\\\\\\"),
                '%' => quoted.push_str("%%"),
                c => quoted.push(c),
            }
        }
        quoted + "\""
    }

    pub fn write(file: &Path, program: &Path) -> Result<()> {
        let program = program.to_string_lossy();
        // a file that is gone starts nothing
        let try_exec = program.replace('\\', "\\\\");
        let exec = quoted(&program);
        let text = format!(
            "[Desktop Entry]\nType=Application\nName=Hearth\nIcon=app.hearth.Hearth\n\
             TryExec={try_exec}\nExec={exec} {ARGUMENT}\nTerminal=false\n"
        );
        super::write(file, &text)
    }

    /// Whether it starts something: a desktop turns it off with a line there.
    pub fn is_on(file: &Path) -> bool {
        let off = ["Hidden=true", "X-GNOME-Autostart-enabled=false"];
        let text = std::fs::read_to_string(file);
        text.is_ok_and(|t| !t.lines().any(|l| off.contains(&l.trim())))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;

    fn file() -> Option<PathBuf> {
        let home = || Some(PathBuf::from(std::env::var_os("HOME")?).join(".config"));
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let config = config.filter(|c| c.is_absolute()).or_else(home)?;
        Some(config.join("autostart/app.hearth.Hearth.desktop"))
    }

    pub fn is_on() -> bool {
        file().is_some_and(|f| desktop_entry::is_on(&f))
    }

    pub fn enable(program: &Path) -> Result<()> {
        desktop_entry::write(&needed()?, program)
    }

    pub fn disable() -> Result<()> {
        remove(&needed()?)
    }

    fn needed() -> Result<PathBuf> {
        file().ok_or_else(|| anyhow::anyhow!("no home folder"))
    }
}

/// A launch agent of the user.
#[cfg(any(target_os = "macos", test))]
mod agent {
    use super::*;

    pub fn write(file: &Path, program: &Path) -> Result<()> {
        let program = program.to_string_lossy();
        let program = program.replace('&', "&amp;").replace('<', "&lt;");
        let text = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>Label</key>
<string>app.hearth.desktop.login</string>
<key>ProgramArguments</key>
<array>
<string>{program}</string>
<string>{ARGUMENT}</string>
</array>
<key>RunAtLoad</key>
<true/>
<key>ProcessType</key>
<string>Interactive</string>
<key>LimitLoadToSessionType</key>
<string>Aqua</string>
</dict>
</plist>
"#
        );
        super::write(file, &text)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    fn file() -> Result<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let home = home.ok_or_else(|| anyhow::anyhow!("no home folder"))?;
        Ok(home.join("Library/LaunchAgents/app.hearth.desktop.login.plist"))
    }

    pub fn is_on() -> bool {
        file().is_ok_and(|f| f.exists())
    }

    pub fn enable(program: &Path) -> Result<()> {
        agent::write(&file()?, program)
    }

    pub fn disable() -> Result<()> {
        remove(&file()?)
    }
}

/// The `Run` key of the user, and where the settings of Windows and its task
/// manager say that an entry of it is off.
#[cfg(windows)]
mod imp {
    use super::*;
    use windows_registry::CURRENT_USER;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const NAME: &str = "Hearth";

    pub fn is_on() -> bool {
        let there = CURRENT_USER.open(RUN).and_then(|k| k.get_string(NAME));
        // an odd first byte: the user turned it off
        let off = CURRENT_USER.open(APPROVED).and_then(|k| k.get_value(NAME));
        there.is_ok() && !off.is_ok_and(|v| v.first().is_some_and(|b| b % 2 == 1))
    }

    pub fn enable(program: &Path) -> Result<()> {
        let command = format!("\"{}\" {ARGUMENT}", program.display());
        CURRENT_USER.create(RUN)?.set_string(NAME, command)?;
        if let Ok(approved) = CURRENT_USER.options().read().write().open(APPROVED) {
            let _ = approved.remove_value(NAME);
        }
        Ok(())
    }

    pub fn disable() -> Result<()> {
        let run = CURRENT_USER.create(RUN)?;
        if run.get_string(NAME).is_ok() {
            run.remove_value(NAME)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hearth-login-{}", std::process::id()));
        dir.join(name)
    }

    #[test]
    fn the_entry_of_the_desktop_starts_the_program_whatever_its_path() {
        let entry = file("linux/hearth.desktop");
        assert!(!desktop_entry::is_on(&entry));
        remove(&entry).unwrap();
        let program = Path::new(r#"/home/a b/50%/$x"y\z/hearth"#);
        desktop_entry::write(&entry, program).unwrap();
        assert!(desktop_entry::is_on(&entry));
        let text = std::fs::read_to_string(&entry).unwrap();
        let exec = r#"Exec="/home/a b/50%%/\\$x\\"y\\\\z/hearth" --background"#;
        assert!(text.lines().any(|l| l == exec), "{text}");
        for off in ["Hidden=true", "X-GNOME-Autostart-enabled=false"] {
            std::fs::write(&entry, format!("{text}{off}\n")).unwrap();
            assert!(!desktop_entry::is_on(&entry), "{off}");
        }
        remove(&entry).unwrap();
        assert!(!entry.exists());
    }

    #[test]
    fn the_agent_of_macos_is_valid_xml() {
        let plist = file("macos/hearth.plist");
        agent::write(&plist, Path::new("/Applications/A&B <1>/hearth")).unwrap();
        let text = std::fs::read_to_string(&plist).unwrap();
        assert!(text.contains("<string>/Applications/A&amp;B &lt;1>/hearth</string>"));
        remove(&plist).unwrap();
    }
}
