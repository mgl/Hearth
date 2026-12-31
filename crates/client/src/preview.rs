//! What a link leads to, for the message it is in: the device that sends it
//! opens the page, so that those who get the message contact nobody.
//!
//! Only `https:` links to the internet: a message must not have this device
//! ask something of its own network.

use crate::api::{Preview, ProxySettings};
use crate::picture::{PREVIEW_MAX, PREVIEW_SIDE, preview};
use crate::update::fetch;
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;

/// Bytes read of a page: what is wanted is at its start.
const PAGE_MAX: u64 = 1_000_000;
const PICTURE_MAX: u64 = 8_000_000;

/// It may take several seconds.
pub fn of(link: &str, proxy: &ProxySettings) -> Option<Preview> {
    let at = public(link)?;
    let (page, at) = fetch::page(at.as_str(), PAGE_MAX, "text/html", proxy)
        .inspect_err(|e| tracing::debug!("no preview: {e:#}"))
        .ok()?;
    let about = read(&String::from_utf8_lossy(&page))?;
    // where the page moved to
    let at = Url::parse(&at).ok()?;
    let picture = about.picture.and_then(|p| {
        let at = public(at.join(&p).ok()?.as_str())?;
        let (data, _) = fetch::page(at.as_str(), PICTURE_MAX, "image/", proxy).ok()?;
        small(&data).map(Arc::new)
    });
    Some(Preview {
        url: link.to_string(),
        title: about.title,
        text: about.text,
        picture,
    })
}

/// The picture of a page as the message carries it.
fn small(picture: &[u8]) -> Option<Vec<u8>> {
    let sides = [PREVIEW_SIDE, PREVIEW_SIDE / 2].into_iter();
    let mut all = sides.filter_map(|side| preview(picture, side));
    all.find(|p| p.len() <= PREVIEW_MAX)
}

/// The address of `link`, if it may be on the internet. The proxy may be the
/// one who knows its name: whether it leads there is checked once more when
/// this device looks for it.
fn public(link: &str) -> Option<Url> {
    let at = Url::parse(link).ok().filter(|u| u.scheme() == "https")?;
    let there = match at.host()? {
        url::Host::Ipv4(ip) => is_public(ip.into()),
        url::Host::Ipv6(ip) => is_public(ip.into()),
        url::Host::Domain(name) => {
            let end = name.trim_end_matches('.').rsplit_once('.').map(|(_, e)| e);
            end.is_some_and(|e| {
                !["local", "localhost", "internal", "lan", "home", "arpa"].contains(&e)
            })
        }
    };
    there.then_some(at)
}

/// Whether an address is one of the internet.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_documentation()
                || a == 0
                || a >= 240
                // shared by a provider, benchmarks, protocols
                || a == 100 && (64..128).contains(&b)
                || a == 198 && (18..20).contains(&b)
                || (a, b, c) == (192, 0, 0))
        }
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => is_public(v4.into()),
            None => {
                let [a, b, ..] = ip.segments();
                // what is given out so far, but not what holds an IPv4
                // address or is for examples
                a & 0xe000 == 0x2000
                    && a != 0x2002
                    && (a, b) != (0x2001, 0)
                    && (a, b) != (0x2001, 0xdb8)
            }
        },
    }
}

/// What a page says of itself.
#[derive(Debug, Default, PartialEq)]
struct About {
    title: String,
    text: String,
    picture: Option<String>,
}

/// Read the start of a page. It is no parser of HTML: it looks for the few
/// tags that say what the page is about, and for nothing in scripts.
fn read(page: &str) -> Option<About> {
    let mut found: [Option<String>; 6] = Default::default();
    let mut named = None;
    let mut rest = page;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix("!--") {
            rest = after.split_once("-->").map_or("", |(_, r)| r);
            continue;
        }
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric());
        let name = rest[..end.unwrap_or(rest.len())].to_ascii_lowercase();
        let (tag, after) = tag(&rest[name.len()..]);
        match &name[..] {
            "meta" => {
                let of = |key: &str| tag.iter().find(|(k, _)| k == key).map(|(_, v)| v);
                let what = of("property")
                    .or(of("name"))
                    .map(|w| w.to_ascii_lowercase());
                let place = match what.as_deref() {
                    Some("og:title") => 0,
                    Some("twitter:title") => 1,
                    Some("og:description") => 2,
                    Some("description") => 3,
                    Some("og:image" | "og:image:url" | "og:image:secure_url") => 4,
                    Some("twitter:image") => 5,
                    _ => {
                        rest = after;
                        continue;
                    }
                };
                let said = of("content").map(|c| tidy(c)).filter(|c| !c.is_empty());
                if found[place].is_none() {
                    found[place] = said;
                }
                rest = after;
            }
            "title" if named.is_none() => {
                let (title, after) = until(after, "</title");
                named = Some(tidy(title)).filter(|t| !t.is_empty());
                rest = after;
            }
            "script" | "style" => rest = until(after, &format!("</{name}")).1,
            _ => rest = after,
        }
    }
    let [title, short, text, other, picture, image] = found;
    Some(About {
        title: title.or(short).or(named)?,
        text: text.or(other).unwrap_or_default(),
        picture: picture.or(image),
    })
}

/// What is before `end`, in any case, and what is from there.
fn until<'a>(text: &'a str, end: &str) -> (&'a str, &'a str) {
    let at = (text.match_indices("</")).map(|(at, _)| at).find(|at| {
        let there = text.as_bytes().get(*at..at + end.len());
        there.is_some_and(|t| t.eq_ignore_ascii_case(end.as_bytes()))
    });
    text.split_at(at.unwrap_or(text.len()))
}

/// The attributes of a tag, after its name, and what follows it.
fn tag(mut text: &str) -> (Vec<(String, String)>, &str) {
    let mut all = Vec::new();
    loop {
        text = text.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if text.is_empty() {
            return (all, text);
        }
        if let Some(after) = text.strip_prefix('>') {
            return (all, after);
        }
        let stops = |c: char| c.is_ascii_whitespace() || "=>/".contains(c);
        // an "=" may begin a name, wrongly
        let end = text.char_indices().skip(1).find(|(_, c)| stops(*c));
        let (name, after) = text.split_at(end.map_or(text.len(), |(at, _)| at));
        let value = after
            .trim_ascii_start()
            .strip_prefix('=')
            .map(str::trim_ascii_start);
        let Some(value) = value else {
            text = after;
            continue;
        };
        let quote = value.chars().next().filter(|c| "\"'".contains(*c));
        let (value, after) = match quote {
            Some(q) => value[1..].split_once(q).unwrap_or((&value[1..], "")),
            None => {
                let end = value.find(|c: char| c.is_ascii_whitespace() || c == '>');
                value.split_at(end.unwrap_or(value.len()))
            }
        };
        all.push((name.to_ascii_lowercase(), value.to_string()));
        text = after;
    }
}

/// A text on one line, with the signs that its `&…;` stand for.
fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let sign = rest[1..]
            .split_once(';')
            .and_then(|(name, after)| Some((sign(name)?, after)));
        let (c, after) = sign.unwrap_or(('&', &rest[1..]));
        out.push(c);
        rest = after;
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sign(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix('#') {
        let n = match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => n.parse(),
        };
        return char::from_u32(n.ok()?);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "middot" => '·',
        "eacute" => 'é',
        "egrave" => 'è',
        "agrave" => 'à',
        "ccedil" => 'ç',
        "uuml" => 'ü',
        "ouml" => 'ö',
        "auml" => 'ä',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_says_what_it_is_about() {
        let about = |page: &str| read(page).unwrap();
        let page = "<!doctype html><html><head><TITLE>\n Old &amp; long\n title </TITLE>\
                    <meta charset=utf-8><!-- <meta property='og:title' content='no'> -->\
                    <script>if (a < b) { '<meta property=\"og:title\" content=\"bad\">' }</script>\
                    <meta content=\"It&#39;s &quot;here&quot; &#x2764; &unknown; & more\" \
                    property=\"og:title\"/><meta name=description content='Of what'>\
                    <meta property=og:image content=/a.png?b&amp;c></head>";
        let read = about(page);
        assert_eq!(read.title, "It's \"here\" ❤ &unknown; & more");
        assert_eq!(read.text, "Of what");
        assert_eq!(read.picture.as_deref(), Some("/a.png?b&c"));
        assert_eq!(about("<title>Only</title >x").title, "Only");
        assert_eq!(about("<title>Cut").title, "Cut");
        let both = "<meta name='twitter:title' content=b><meta property='og:title' content=''>\
                    <meta property='og:title' content=a><meta property='og:title' content=c>";
        assert_eq!(about(both).title, "a");
        let text = "<title>t</title><meta name=description content=b><meta name='og:description' content=a>";
        assert_eq!(about(text).text, "a");
        let image = "<title>t</title><meta name='twitter:image' content=b>";
        assert_eq!(about(image).picture.as_deref(), Some("b"));
        let signs = "&lt;&gt;&amp;&quot;&apos;&ndash;&mdash;&hellip;&lsquo;&rsquo;&ldquo;&rdquo;\
                     &laquo;&raquo;&middot;&eacute;&egrave;&agrave;&ccedil;&uuml;&ouml;&auml;";
        assert_eq!(tidy(signs), "<>&\"'–—…‘’“”«»·éèàçüöä");
        assert_eq!(tidy("a&nbsp;b"), "a b");
        let short = "<title>long</title><meta name='twitter:title' content=short>";
        assert_eq!(about(short).title, "short");
        let icon = "<title>Page</title><svg><title>Icon</title></svg>";
        assert_eq!(about(icon).title, "Page");
        let script = "<script>x = '<title>bad</title>'</script><title>Page</title>";
        assert_eq!(about(script).title, "Page");
        for nothing in [
            "",
            "<",
            "hello",
            "<title></title>",
            "<meta property=og:title",
            "<!--",
            "<é",
            "<a =x b",
        ] {
            assert_eq!(super::read(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn a_page_made_to_be_slow_is_read_at_once() {
        let start = std::time::Instant::now();
        for piece in [
            "<",
            "<a ",
            "<title>",
            "&",
            "<script></scrip",
            "<!--",
            "<meta content=\"",
        ] {
            read(&piece.repeat(PAGE_MAX as usize / piece.len()));
        }
        assert!(start.elapsed().as_secs() < 20);
    }

    #[test]
    fn a_picture_is_made_small_enough() {
        let made = |noise: u32| {
            let color = |x: u32, y: u32| {
                let n = ((x * 7919) ^ (y * 104_729)).wrapping_mul(2_654_435_761) >> 24;
                image::Rgb([(n % noise) as u8; 3])
            };
            let image = image::RgbImage::from_fn(640, 640, color);
            let mut png = std::io::Cursor::new(Vec::new());
            image.write_to(&mut png, image::ImageFormat::Png).unwrap();
            let small = small(&png.into_inner()).unwrap();
            assert!(crate::picture::is_preview(&small));
            imagesize::blob_size(&small).unwrap().width
        };
        assert_eq!(made(1), PREVIEW_SIDE as usize);
        assert_eq!(made(256), 160, "a busy one");
    }

    #[test]
    fn only_the_internet_is_asked() {
        for link in [
            "https://example.org/a?b",
            "https://1.1.1.1",
            "https://[2606:4700::1111]/",
        ] {
            assert!(public(link).is_some(), "{link}");
        }
        for link in [
            "http://example.org",
            "https://router",
            "https://localhost./",
            "https://printer.local/print",
            "https://192.168.1.1/reboot",
            "https://127.0.0.1",
            "https://2130706433/",
            "https://[::1]/",
            "https://[::ffff:10.0.0.1]/",
        ] {
            assert!(public(link).is_none(), "{link}");
        }
        for (ip, there) in [
            ("8.8.8.8", true),
            ("100.63.0.1", true),
            ("100.64.0.1", false),
            ("100.127.0.1", false),
            ("100.128.0.1", true),
            ("198.17.0.1", true),
            ("198.18.0.1", false),
            ("198.20.0.1", true),
            ("192.0.0.1", false),
            ("192.0.1.1", true),
            ("0.1.2.3", false),
            ("169.254.169.254", false),
            ("192.0.2.1", false),
            ("224.0.0.1", false),
            ("239.1.1.1", false),
            ("240.0.0.1", false),
            ("2001:4860::1", true),
            ("2001:db8::1", false),
            ("2001:0:1::1", false),
            ("2002:7f00:1::", false),
            ("fe80::1", false),
            ("fc00::1", false),
            ("64:ff9b::1", false),
        ] {
            assert_eq!(is_public(ip.parse().unwrap()), there, "{ip}");
        }
    }
}
