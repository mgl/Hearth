//! What a link or a file hides: an address that passes for another one, and a
//! program that passes for a document.

use crate::clean::deceives;
use unicode_script::{Script, UnicodeScript};
use url::{Host, Url};

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The address to open: what was read here, not what was written.
    pub url: String,
    /// The site, as its owner writes it, or without the letters that mislead.
    pub site: String,
    pub doubt: Option<Doubt>,
}

/// Why a link may not lead where it seems to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doubt {
    /// It starts with this, which is not the site: `https://bank.com@evil.io`,
    /// `https://bank.com.evil.io`.
    Starts(String),
    /// Some letters look like others. This is how the site shows with them.
    Letters(String),
    /// The site is a number of the internet, and has no name.
    Number,
}

/// Where `link` leads, unless it is no address of the web.
pub fn target(link: &str) -> Option<Target> {
    let url = Url::parse(link).ok()?;
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    let (site, doubt) = match url.host()? {
        Host::Ipv4(ip) => {
            let near = ip.is_private() || ip.is_loopback() || ip.is_link_local();
            (ip.to_string(), (!near).then_some(Doubt::Number))
        }
        Host::Ipv6(ip) => {
            let near = ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local();
            (format!("[{ip}]"), (!near).then_some(Doubt::Number))
        }
        Host::Domain(name) => {
            // one that cannot be read is no address at all
            let (site, _) = idna::domain_to_unicode(name);
            match misleads(&site) {
                true => (name.into(), Some(Doubt::Letters(site))),
                false => (site, starts_as(name).map(Doubt::Starts)),
            }
        }
    };
    let before = before_site(url.username());
    let doubt = match before.is_empty() {
        true => doubt,
        false => Some(Doubt::Starts(before)),
    };
    Some(Target {
        url: url.into(),
        site,
        doubt,
    })
}

/// What is before the `@` of an address, short enough to be shown.
fn before_site(name: &str) -> String {
    let shown = name.chars().filter(|c| !c.is_control() && !deceives(*c));
    shown.take(60).collect()
}

/// The site whose name starts that of another: `bank.com` for
/// `bank.com.evil.io` and `bank.com-login.io`.
fn starts_as(name: &str) -> Option<String> {
    let labels: Vec<&str> = name.trim_end_matches('.').split('.').collect();
    for (i, label) in labels.iter().enumerate().skip(1) {
        let (end, more) = label.split_once('-').unwrap_or((label, ""));
        let after = labels.len() - i - 1;
        // a country may come after it: `bank.co.uk`, `bank.com.br`
        let country = labels.get(i + 1).filter(|l| l.len() == 2 && after > 2);
        let starts = match end {
            "com" | "net" | "org" => after > 1 || !more.is_empty(),
            "co" | "gov" | "gouv" => more.is_empty() && country.is_some(),
            _ => false,
        };
        if starts {
            let mut site = [&labels[..i], &[end]].concat();
            site.extend(country.filter(|_| more.is_empty()));
            return Some(site.join("."));
        }
    }
    None
}

/// Whether some letters of a site may pass for others.
fn misleads(site: &str) -> bool {
    let labels: Vec<&str> = site.split('.').filter(|l| !l.is_empty()).collect();
    let country = labels.last().and_then(|l| script(l).ok()).flatten();
    labels.iter().any(|label| match script(label) {
        // `рaypal`, where the first letter is Cyrillic
        Err(()) => true,
        // `аррӏе`, all in Cyrillic, but not in a country that writes so
        Ok(Some(s)) if s != Script::Latin && Some(s) != country => {
            (label.chars()).all(|c| !c.is_alphabetic() || LOOKALIKES.contains(c))
        }
        Ok(Some(Script::Latin)) => label.chars().any(|c| !usual(c)),
        _ => false,
    })
}

/// Letters that pass for those of the Latin alphabet: Cyrillic, Greek and
/// Armenian.
const LOOKALIKES: &str = "аысԁеԍһіюјӏорԗԛѕԝхуъьҽпгѵѡαικνρυωηοτգզէլհյոսւօք";

/// The script of the letters of `label`, if they are all of one.
fn script(label: &str) -> Result<Option<Script>, ()> {
    let mut found = None;
    for c in label.chars() {
        let script = match c.script() {
            Script::Common | Script::Inherited => continue,
            // Japanese and Korean mix them
            Script::Hiragana | Script::Katakana | Script::Hangul => Script::Han,
            s => s,
        };
        if found.is_some_and(|f| f != script) {
            return Err(());
        }
        found = Some(script);
    }
    Ok(found)
}

/// Whether a character is one that languages written in Latin letters put in
/// names, and that nobody takes for another.
fn usual(c: char) -> bool {
    c.is_ascii()
        || matches!(c, 'ß'..='ö' | 'ø'..='ž' | 'ơ' | 'ư' | 'ș' | 'ț')
            // without a dot, or with one that nobody sees
            && !matches!(c, 'ı' | 'ĸ' | 'ŀ' | 'ŉ')
}

/// A file that can act on the computer once it is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// How its name ends: `exe`.
    pub end: String,
    /// What the rest of the name passes for: `pdf`, in `bill.pdf.exe`.
    pub passes_for: Option<String>,
}

/// Names of files that run, or that a double click has something else run:
/// on Windows, macOS, Linux and Android.
const PROGRAMS: &[&str] = &[
    // programs and installers
    "exe",
    "com",
    "scr",
    "pif",
    "cpl",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "gadget",
    "dll",
    "ocx",
    "sys",
    "xll",
    "app",
    "dmg",
    "pkg",
    "mpkg",
    "deb",
    "rpm",
    "snap",
    "flatpak",
    "flatpakref",
    "appimage",
    "run",
    "bin",
    "apk",
    "apks",
    "xapk",
    "aab",
    "jar",
    "jnlp", // scripts
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "psd1",
    "vb",
    "vbs",
    "vbe",
    "js",
    "jse",
    "mjs",
    "ws",
    "wsf",
    "wsh",
    "wsc",
    "sct",
    "hta",
    "py",
    "pyw",
    "pyz",
    "pyzw",
    "sh",
    "bash",
    "zsh",
    "csh",
    "ksh",
    "fish",
    "command",
    "tool",
    "workflow",
    "action",
    "scpt",
    "scptd",
    "applescript",
    "ahk",
    "au3",
    // what leads to a program, or changes settings
    "lnk",
    "url",
    "scf",
    "website",
    "webloc",
    "inetloc",
    "fileloc",
    "desktop",
    "reg",
    "inf",
    "msc",
    "chm",
    "hlp",
    "rdp",
    "library-ms",
    "search-ms",
    "settingcontent-ms",
    "diagcab",
    "theme",
    "themepack",
    "mobileconfig",
    "terminal", // disks: what they hold is not marked
    "iso",
    "img",
    "vhd",
    "vhdx",
    "udf", // documents that hold programs
    "docm",
    "dotm",
    "xlsm",
    "xltm",
    "xlam",
    "xlsb",
    "pptm",
    "potm",
    "ppam",
    "ppsm",
    "sldm",
    "accdb",
    "accde",
    "mdb",
    "mde",
    "one",
    "iqy",
    "slk",
];

/// Whether the file of that name is a program, or as dangerous as one.
pub fn program(name: &str) -> Option<Program> {
    // Windows leaves out the dots and spaces at the end, and what follows `:`
    let clean = |n: &str| n.trim_end_matches(['.', ' ']).to_lowercase();
    name.split(':').find_map(|part| {
        let part = clean(part);
        let (rest, end) = part.rsplit_once('.')?;
        if !PROGRAMS.contains(&end) {
            return None;
        }
        // `photo.jpg      .exe`
        let passes_for = clean(rest);
        let passes_for = passes_for.rsplit_once('.').map(|(_, e)| e.to_string());
        Some(Program {
            end: end.into(),
            passes_for: passes_for.filter(|e| DOCUMENTS.contains(&e.as_str())),
        })
    })
}

/// What people open without a thought.
const DOCUMENTS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt", "csv",
    "md", "epub", "html", "htm", "jpg", "jpeg", "png", "gif", "webp", "bmp", "heic", "svg", "mp3",
    "m4a", "ogg", "opus", "wav", "flac", "mp4", "mov", "mkv", "webm", "avi", "zip", "rar", "7z",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(link: &str) -> (String, Option<Doubt>) {
        let t = target(link).unwrap();
        (t.site, t.doubt)
    }

    #[test]
    fn usual_links_raise_no_doubt() {
        for (link, site) in [
            ("https://example.com/a?b=c#d", "example.com"),
            ("http://example.com", "example.com"),
            ("https://www.EXAMPLE.com:8443/", "www.example.com"),
            ("https://example.com/@someone", "example.com"),
            ("https://a.example.co.uk/", "a.example.co.uk"),
            ("https://example.com.br/", "example.com.br"),
            ("https://example.org.uk/", "example.org.uk"),
            ("https://www.gov.uk/", "www.gov.uk"),
            ("https://www.gov.nc.us/", "www.gov.nc.us"),
            ("https://impots.gouv.fr/", "impots.gouv.fr"),
            ("https://com.example.io/", "com.example.io"),
            ("https://net-shop.example.io/", "net-shop.example.io"),
            ("https://café.fr/", "café.fr"),
            ("https://xn--caf-dma.fr/", "café.fr"),
            ("https://bücher.de/", "bücher.de"),
            ("https://żółw.pl/", "żółw.pl"),
            ("https://пример.рф/", "пример.рф"),
            ("https://сор.рф/", "сор.рф"),
            ("https://почта.com/", "почта.com"),
            ("https://お名前.com/", "お名前.com"),
            ("https://한국.com/", "한국.com"),
            // letters as wide as an ideogram: they are the same site
            ("https://ｅxample.com/", "example.com"),
            ("http://192.168.1.1/", "192.168.1.1"),
            ("http://127.0.0.1:3000/", "127.0.0.1"),
            ("http://169.254.1.1/", "169.254.1.1"),
            ("http://[::1]/", "[::1]"),
            ("http://[fd00::1]/", "[fd00::1]"),
            ("http://[fe80::1]/", "[fe80::1]"),
        ] {
            assert_eq!(seen(link), (site.into(), None), "{link}");
        }
    }

    #[test]
    fn a_link_that_starts_as_another_site_is_told() {
        for (link, site, start) in [
            ("https://bank.com@evil.io/", "evil.io", "bank.com"),
            ("https://bank.com:443@evil.io/", "evil.io", "bank.com"),
            // some read this one as the site bank.com
            ("https://evil.io\\@bank.com/", "evil.io", ""),
            ("https://bank.com.evil.io/", "bank.com.evil.io", "bank.com"),
            (
                "https://bank.com.evil.io./",
                "bank.com.evil.io.",
                "bank.com",
            ),
            (
                "https://www.bank.org.a.evil.io",
                "www.bank.org.a.evil.io",
                "www.bank.org",
            ),
            (
                "https://bank.net-login.io/",
                "bank.net-login.io",
                "bank.net",
            ),
            (
                "https://bank.co.uk.evil.io/",
                "bank.co.uk.evil.io",
                "bank.co.uk",
            ),
            (
                "https://bank.com.br.evil.io/",
                "bank.com.br.evil.io",
                "bank.com.br",
            ),
            (
                "https://a.gouv.fr.evil.io/",
                "a.gouv.fr.evil.io",
                "a.gouv.fr",
            ),
        ] {
            let doubt = (!start.is_empty()).then(|| Doubt::Starts(start.into()));
            assert_eq!(seen(link), (site.into(), doubt), "{link}");
        }
    }

    #[test]
    fn what_is_before_the_site_cannot_fill_the_window() {
        let link = format!("https://{}@evil.io/", "a".repeat(5000));
        let Some(Doubt::Starts(start)) = target(&link).unwrap().doubt else {
            panic!("no doubt");
        };
        assert_eq!(start.len(), 60);
        assert_eq!(before_site("a\u{202e}b\u{7}c"), "abc");
    }

    #[test]
    fn letters_that_pass_for_others_are_told() {
        for (link, site, shows) in [
            // the first letter is Cyrillic
            ("https://рaypal.com/", "xn--aypal-uye.com", "рaypal.com"),
            // all of them are
            ("https://аррӏе.com/", "xn--80ak6aa92e.com", "аррӏе.com"),
            (
                "https://xn--80ak6aa92e.com/",
                "xn--80ak6aa92e.com",
                "аррӏе.com",
            ),
            // Greek
            ("https://ατνι.com/", "xn--mxaql1a.com", "ατνι.com"),
            // without its dot, and a letter of phonetics
            (
                "https://wıkipedia.org/",
                "xn--wkipedia-tkb.org",
                "wıkipedia.org",
            ),
            ("https://ɡoogle.com/", "xn--oogle-qmc.com", "ɡoogle.com"),
        ] {
            let doubt = Doubt::Letters(shows.into());
            assert_eq!(seen(link), (site.into(), Some(doubt)), "{link}");
        }
    }

    #[test]
    fn a_site_without_a_name_is_told() {
        for (link, site) in [
            ("http://93.184.216.34/bank.com", "93.184.216.34"),
            // the same, in one number
            ("http://1572395042/", "93.184.216.34"),
            ("http://[2606:2800:21f::1]/", "[2606:2800:21f::1]"),
        ] {
            assert_eq!(seen(link), (site.into(), Some(Doubt::Number)), "{link}");
        }
    }

    #[test]
    fn only_the_web_opens() {
        for link in [
            "file:///etc/passwd",
            "ms-msdt:/id",
            "https://",
            "hearth://a",
            "a",
            "http://a b/",
        ] {
            assert_eq!(target(link), None, "{link}");
        }
        // what opens is what was read
        let t = target("https://EVIL.io\\@bank.com").unwrap();
        assert_eq!(t.url, "https://evil.io/@bank.com");
    }

    #[test]
    fn programs_are_told_from_documents() {
        for (name, end, passes_for) in [
            ("setup.exe", "exe", None),
            ("SETUP.EXE", "exe", None),
            ("bill.pdf.exe", "exe", Some("pdf")),
            ("Photo.JPG      .scr", "scr", Some("jpg")),
            ("v1.2.msi", "msi", None),
            // as Windows reads them
            ("setup.exe. .", "exe", None),
            ("setup.exe::$DATA", "exe", None),
            ("notes.txt:setup.exe", "exe", None),
            ("run.sh", "sh", None),
            ("Hearth.AppImage", "appimage", None),
            ("table.xlsm", "xlsm", None),
        ] {
            let passes_for = passes_for.map(String::from);
            let end = end.into();
            assert_eq!(program(name), Some(Program { end, passes_for }), "{name}");
        }
        for name in [
            "bill.pdf",
            "exe",
            "exe.pdf",
            "photo.jpg",
            "a.tar.gz",
            "setup.exe.txt",
            "",
        ] {
            assert_eq!(program(name), None, "{name}");
        }
    }
}
