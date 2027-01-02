//! The folders of this computer that a service keeps online: what is written
//! there is sent by the program of that service. A backup of each day that
//! goes there is online without Clos having any account.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Service {
    OneDrive,
    ICloud,
    GoogleDrive,
    Dropbox,
}

impl Service {
    /// The name its maker gives it, in every language.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::OneDrive => "OneDrive",
            Self::ICloud => "iCloud Drive",
            Self::GoogleDrive => "Google Drive",
            Self::Dropbox => "Dropbox",
        }
    }
}

/// The folder of our backups in each of them.
const OURS: &str = "Clos";

/// "My Drive" as Google Drive names it, in the languages of the app and a
/// few more: the files of the user are in it.
const MY_DRIVE: [&str; 14] = [
    "My Drive",
    "Mon Drive",
    "Meine Ablage",
    "Mi unidad",
    "Il mio Drive",
    "Meu Drive",
    "O meu disco",
    "Mijn Drive",
    "Mój dysk",
    "Мой диск",
    "マイドライブ",
    "내 드라이브",
    "我的云端硬盘",
    "我的雲端硬碟",
];

/// What the system says of itself.
pub(crate) struct Computer<'a> {
    pub(crate) windows: bool,
    pub(crate) mac: bool,
    pub(crate) home: &'a Path,
    pub(crate) variable: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// The disks with a letter (Windows).
    pub(crate) disks: &'a [PathBuf],
}

/// Those in use on this computer, one of each at most, and their folder.
pub(crate) fn found() -> Vec<(Service, PathBuf)> {
    let home = std::env::home_dir().unwrap_or_default();
    let disks: Vec<PathBuf> = match cfg!(windows) {
        true => ('D'..='Z').map(|l| format!("{l}:\\").into()).collect(),
        false => Vec::new(),
    };
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let computer = Computer {
        windows: cfg!(windows),
        mac: cfg!(target_os = "macos"),
        home: &home,
        variable: &variable,
        disks: &disks,
    };
    find(&computer)
}

pub(crate) fn find(c: &Computer) -> Vec<(Service, PathBuf)> {
    let mut all = Vec::new();
    if c.home.as_os_str().is_empty() {
        return all;
    }
    // where macOS puts those that are not Apple's, each under the name of
    // its account: "OneDrive-Personal", "GoogleDrive-me@example.com"
    let storage = c.home.join("Library/CloudStorage");
    let mut mounted: Vec<PathBuf> = match c.mac {
        true => std::fs::read_dir(&storage)
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default(),
        false => Vec::new(),
    };
    mounted.sort();
    let mounted_as = |start: &str| {
        let named = |p: &&PathBuf| {
            let name = p.file_name().and_then(|n| n.to_str());
            name.is_some_and(|n| n.starts_with(start))
        };
        mounted.iter().find(named).cloned()
    };
    let of = |names: &[&str]| names.iter().find_map(|n| (c.variable)(n));

    let one_drive = match (c.windows, c.mac) {
        (true, _) => of(&["OneDriveConsumer", "OneDrive", "OneDriveCommercial"]),
        (_, true) => mounted_as("OneDrive"),
        _ => None,
    };
    let icloud = match (c.windows, c.mac) {
        (true, _) => Some(c.home.join("iCloudDrive")),
        (_, true) => Some(c.home.join("Library/Mobile Documents/com~apple~CloudDocs")),
        _ => None,
    };
    let google = match (c.windows, c.mac) {
        (true, _) => c.disks.iter().find_map(|d| my_drive(d)),
        (_, true) => mounted_as("GoogleDrive").and_then(|d| my_drive(&d)),
        _ => None,
    };
    let dropbox = dropbox(c).or_else(|| match c.mac {
        true => mounted_as("Dropbox"),
        false => Some(c.home.join("Dropbox")),
    });
    let each = [
        (Service::OneDrive, one_drive),
        (Service::ICloud, icloud),
        (Service::GoogleDrive, google),
        (Service::Dropbox, dropbox),
    ];
    for (cloud, folder) in each {
        if let Some(folder) = folder.filter(|f| f.is_dir()) {
            all.push((cloud, folder));
        }
    }
    all
}

/// The files of the user in what Google Drive shows as a disk.
fn my_drive(disk: &Path) -> Option<PathBuf> {
    let named = MY_DRIVE.iter().map(|n| disk.join(n));
    { named }.find(|f| f.is_dir())
}

/// Where Dropbox says its folder is: it can be anywhere.
fn dropbox(c: &Computer) -> Option<PathBuf> {
    let mut told = vec![c.home.join(".dropbox/info.json")];
    for v in ["APPDATA", "LOCALAPPDATA"] {
        told.extend((c.variable)(v).map(|d| d.join("Dropbox").join("info.json")));
    }
    let said = told.iter().find_map(|f| std::fs::read_to_string(f).ok())?;
    // {"personal": {"path": "/home/me/Dropbox", "host": 1, …}}
    let path = said.split_once("\"path\"")?.1;
    let path = path.trim_start().strip_prefix(':')?.trim_start();
    let path = path.strip_prefix('"')?;
    let mut folder = String::new();
    let mut letters = path.chars();
    loop {
        match letters.next()? {
            '"' => break,
            // Windows paths: "C:\\Users\\me\\Dropbox"
            '\\' => folder.push(letters.next().filter(|l| matches!(l, '\\' | '/' | '"'))?),
            l => folder.push(l),
        }
    }
    Some(folder.into())
}

/// The folder of our backups in `cloud`, made if it is not there.
pub(crate) fn ours(cloud: &Path) -> std::io::Result<PathBuf> {
    let folder = cloud.join(OURS);
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("clos-clouds-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn folders(home: &Path, all: &[&str]) {
        for f in all {
            std::fs::create_dir_all(home.join(f)).unwrap();
        }
    }

    #[test]
    fn a_mac_shows_the_folders_of_its_services() {
        let home = home("mac");
        let none = |_: &str| None;
        let mac = Computer {
            windows: false,
            mac: true,
            home: &home,
            variable: &none,
            disks: &[],
        };
        assert_eq!(find(&mac), []);
        folders(
            &home,
            &[
                "Library/Mobile Documents/com~apple~CloudDocs",
                "Library/CloudStorage/OneDrive-Personal",
                "Library/CloudStorage/OneDrive-Work",
                "Library/CloudStorage/GoogleDrive-me@example.com/Mon Drive",
                "Library/CloudStorage/GoogleDrive-me@example.com/Shared drives",
                "Library/CloudStorage/Dropbox",
                "Library/CloudStorage/Box-Box",
            ],
        );
        let storage = home.join("Library/CloudStorage");
        let all = [
            (Service::OneDrive, storage.join("OneDrive-Personal")),
            (
                Service::ICloud,
                home.join("Library/Mobile Documents/com~apple~CloudDocs"),
            ),
            (
                Service::GoogleDrive,
                storage.join("GoogleDrive-me@example.com/Mon Drive"),
            ),
            (Service::Dropbox, storage.join("Dropbox")),
        ];
        assert_eq!(find(&mac), all);
        // elsewhere, none of this means anything
        let linux = Computer { mac: false, ..mac };
        assert_eq!(find(&linux), []);
        let nobody = Computer {
            home: Path::new(""),
            ..linux
        };
        assert_eq!(find(&nobody), []);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn windows_shows_the_folders_of_its_services() {
        let home = home("windows");
        folders(
            &home,
            &[
                "OD",
                "Work",
                "iCloudDrive",
                "g/マイドライブ",
                "f",
                "data/Dropbox",
                "box",
            ],
        );
        let info = r#"{"business": {"host": 2, "path" : "HOME/box"}}"#;
        let info = info.replace("HOME", home.to_str().unwrap());
        std::fs::write(home.join("data/Dropbox/info.json"), info).unwrap();
        let variable = |name: &str| match name {
            "OneDrive" => Some(home.join("OD")),
            "OneDriveCommercial" => Some(home.join("Work")),
            "LOCALAPPDATA" => Some(home.join("data")),
            _ => None,
        };
        let disks = [home.join("f"), home.join("gone"), home.join("g")];
        let windows = Computer {
            windows: true,
            mac: false,
            home: &home,
            variable: &variable,
            disks: &disks,
        };
        let all = [
            (Service::OneDrive, home.join("OD")),
            (Service::ICloud, home.join("iCloudDrive")),
            (Service::GoogleDrive, home.join("g/マイドライブ")),
            (Service::Dropbox, home.join("box")),
        ];
        assert_eq!(find(&windows), all);
        // one that was removed leaves its variable behind
        std::fs::remove_dir_all(home.join("OD")).unwrap();
        assert_eq!(find(&windows)[0], all[1]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn dropbox_says_where_it_is() {
        let home = home("dropbox");
        let none = |_: &str| None;
        let linux = Computer {
            windows: false,
            mac: false,
            home: &home,
            variable: &none,
            disks: &[],
        };
        folders(&home, &["Dropbox", ".dropbox", "else where/my \"box\""]);
        assert_eq!(find(&linux), [(Service::Dropbox, home.join("Dropbox"))]);
        let told = |info: &str| {
            let info = info.replace("HOME", home.to_str().unwrap());
            std::fs::write(home.join(".dropbox/info.json"), info).unwrap();
            find(&linux)
        };
        let there = [(Service::Dropbox, home.join("else where/my \"box\""))];
        let said = told(r#"{"personal": {"path": "HOME/else where\/my \"box\"", "host": 1}}"#);
        assert_eq!(said, there);
        // as Windows writes its paths
        let windows = told(r#"{"personal": {"path": "C:\\Users\\me\\Dropbox"}}"#);
        assert_eq!(windows, [], "not on this disk");
        assert_eq!(dropbox(&linux), Some(PathBuf::from(r"C:\Users\me\Dropbox")));
        // what cannot be read leaves the usual folder
        for cut in [
            r#"{"path": "HOME/else"#,
            r#"{"path": 3}"#,
            r#"{"path" "x"}"#,
            "{}",
            r#"{"path": "a\n"}"#,
        ] {
            assert_eq!(
                told(cut),
                [(Service::Dropbox, home.join("Dropbox"))],
                "{cut}"
            );
        }
        // a folder that is gone is not offered
        assert_eq!(told(r#"{"personal": {"path": "HOME/gone"}}"#), []);
        assert_eq!(
            ours(&home.join("Dropbox")).unwrap(),
            home.join("Dropbox/Clos")
        );
        assert!(home.join("Dropbox/Clos").is_dir());
        assert!(ours(&home.join("Dropbox")).is_ok(), "already there");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn each_service_has_its_name() {
        let all = [
            Service::OneDrive,
            Service::ICloud,
            Service::GoogleDrive,
            Service::Dropbox,
        ];
        let names = all.map(Service::name);
        assert_eq!(
            names,
            ["OneDrive", "iCloud Drive", "Google Drive", "Dropbox"]
        );
    }
}
