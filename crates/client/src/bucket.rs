//! Backups kept online, in a bucket of a storage service that speaks the S3
//! protocol: the app writes, lists and reads them itself, with requests
//! signed as the service wants (Signature Version 4). The service sees the
//! sealed backup, never what opens it.

use crate::api::{Bucket, ProxySettings};
use crate::text::{Text, text};
use crate::update::fetch;
use clos_crypto::prims::{hmac256, sha256};
use std::io::Read;
use ureq::http::{Request, Uri, header};

/// A backup found in a bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub object: String,
    /// As the service writes it: `2027-01-02T12:05:08.000Z`. Later ones sort
    /// after.
    pub changed: String,
    pub bytes: u64,
}

/// More is not a backup of ours: it is held in memory.
const MAX: u64 = 4 << 30;
const SERVICE: &str = "s3";

impl Bucket {
    /// Write `backup` in the place of the one before. The service replaces
    /// an object at once, or not at all.
    pub fn put(&self, backup: &[u8], proxy: &ProxySettings) -> Result<(), Text> {
        self.ask("PUT", &self.object, "", backup, proxy).map(drop)
    }

    pub fn get(&self, proxy: &ProxySettings) -> Result<Vec<u8>, Text> {
        self.ask("GET", &self.object, "", &[], proxy)
    }

    /// The backups there, the latest first.
    pub fn list(&self, proxy: &ProxySettings) -> Result<Vec<Found>, Text> {
        let query = format!("list-type=2&prefix={}", encode(Self::PREFIX, true));
        let listed = self.ask("GET", "", &query, &[], proxy)?;
        let mut found = contents(&String::from_utf8_lossy(&listed));
        found.sort_by(|a, b| b.changed.cmp(&a.changed));
        Ok(found)
    }

    fn ask(
        &self,
        method: &str,
        object: &str,
        query: &str,
        body: &[u8],
        proxy: &ProxySettings,
    ) -> Result<Vec<u8>, Text> {
        let address = || text!("This is not the address of a storage service.");
        let endpoint = self.endpoint.trim().trim_end_matches('/');
        let base: Uri = endpoint.parse().map_err(|_| address())?;
        let host = base.authority().ok_or_else(address)?.as_str();
        let local = matches!(base.host(), Some("localhost" | "127.0.0.1" | "[::1]"));
        let safe = base.scheme_str() == Some("https") || base.scheme_str() == Some("http") && local;
        if !safe || base.path().len() > 1 || base.query().is_some() || self.name.is_empty() {
            return Err(address());
        }
        let mut path = format!("/{}", encode(&self.name, true));
        if !object.is_empty() {
            path = format!("{path}/{}", encode(object, false));
        }
        let mut url = format!("{endpoint}{path}");
        if !query.is_empty() {
            url = format!("{url}?{query}");
        }
        let signed = Signed {
            method,
            host,
            path: &path,
            query,
            body: sha256(&[body]),
            at: stamp(crate::now_millis() / 1000),
        };
        let request = Request::builder()
            .method(method)
            .uri(&url)
            .header("x-amz-content-sha256", hex(&signed.body))
            .header("x-amz-date", &signed.at)
            .header(header::AUTHORIZATION, signed.authorization(self))
            .body(body)
            .map_err(|_| address())?;
        let answered = fetch::storage(proxy).run(request);
        let mut response = answered
            .map_err(|e| text!("Could not reach the storage service: %{error}", error = e))?;
        let status = response.status().as_u16();
        let Some(said) = whole(
            response.body_mut().with_config().limit(u64::MAX).reader(),
            MAX,
        ) else {
            return Err(text!("The answer of the storage service was cut short."));
        };
        if (200..300).contains(&status) {
            return Ok(said);
        }
        let said = String::from_utf8_lossy(&said);
        let code = between(&said, "Code").unwrap_or_default();
        tracing::warn!(status, code, "backup: the storage service refuses");
        Err(refusal(status, code))
    }
}

/// All that `from` gives, if it ends and is no more than `max` bytes.
fn whole(from: impl Read, max: u64) -> Option<Vec<u8>> {
    let mut all = Vec::new();
    let read = from.take(max.saturating_add(1)).read_to_end(&mut all);
    (read.is_ok() && all.len() as u64 <= max).then_some(all)
}

/// Why a service says no, as the user can act on it.
fn refusal(status: u16, code: &str) -> Text {
    match (status, code) {
        (_, "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "InvalidToken") => {
            text!("The storage service does not know these keys.")
        }
        (_, "RequestTimeTooSkewed") => {
            text!("The storage service refuses: the clock of this computer is wrong.")
        }
        (_, "NoSuchBucket") => text!("There is no such bucket on this storage service."),
        (_, "NoSuchKey") => text!("This backup is no longer in the bucket."),
        (_, "AuthorizationHeaderMalformed") => {
            text!("The storage service refuses this region.")
        }
        (401 | 403, _) => text!("These keys may not do that in this bucket."),
        (404, _) => text!("There is no such bucket on this storage service."),
        _ => {
            // no more of it than a code has: the answer is not ours
            let code = code.chars().filter(char::is_ascii_alphanumeric);
            let code: String = code.take(48).collect();
            let code = if code.is_empty() { "?" } else { &code };
            text!(
                "The storage service answered %{status} (%{code}).",
                status = status,
                code = code
            )
        }
    }
}

/// What a request commits to.
struct Signed<'a> {
    method: &'a str,
    host: &'a str,
    /// Encoded, as it is sent.
    path: &'a str,
    /// Encoded and sorted.
    query: &'a str,
    body: [u8; 32],
    /// `20270102T120508Z`
    at: String,
}

impl Signed<'_> {
    fn authorization(&self, bucket: &Bucket) -> String {
        const HEADERS: &str = "host;x-amz-content-sha256;x-amz-date";
        let region = match bucket.region.trim() {
            "" => "us-east-1",
            region => region,
        };
        let body = hex(&self.body);
        let request = format!(
            "{}\n{}\n{}\nhost:{}\nx-amz-content-sha256:{body}\nx-amz-date:{}\n\n{HEADERS}\n{body}",
            self.method, self.path, self.query, self.host, self.at
        );
        let day = &self.at[..8];
        let scope = format!("{day}/{region}/{SERVICE}/aws4_request");
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{}\n{scope}\n{}",
            self.at,
            hex(&sha256(&[request.as_bytes()]))
        );
        let mut key = hmac256(
            format!("AWS4{}", bucket.secret_key.trim()).as_bytes(),
            day.as_bytes(),
        );
        for part in [region, SERVICE, "aws4_request", &to_sign] {
            key = hmac256(&key, part.as_bytes());
        }
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={HEADERS}, Signature={}",
            bucket.access_key.trim(),
            hex(&key)
        )
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// As the signature wants a part of an address written. A `/` stays in the
/// name of an object.
fn encode(part: &str, slash: bool) -> String {
    let mut out = String::new();
    for b in part.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b'/' if !slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The second `secs` of our era as `20270102T120508Z`.
fn stamp(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // "civil from days" of Howard Hinnant, for days after 1970
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let (h, m, s) = (rest / 3600, rest % 3600 / 60, rest % 60);
    format!("{year:04}{month:02}{day:02}T{h:02}{m:02}{s:02}Z")
}

/// What is between `<tag>` and `</tag>`, the first time.
fn between<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let after = xml.split_once(&format!("<{tag}>"))?.1;
    Some(after.split_once(&format!("</{tag}>"))?.0)
}

/// The backups in the answer to a list. Our names need no decoding: what
/// does is not ours.
fn contents(xml: &str) -> Vec<Found> {
    let each = xml.split("<Contents>").skip(1);
    let found = each.filter_map(|c| {
        let c = c.split_once("</Contents>")?.0;
        let object = between(c, "Key")?;
        let ours = object.strip_prefix(Bucket::PREFIX)?.strip_suffix(".clos")?;
        ours.bytes().all(|b| b.is_ascii_hexdigit()).then_some(())?;
        Some(Found {
            object: object.to_string(),
            changed: between(c, "LastModified")?.to_string(),
            bytes: between(c, "Size")?.parse().ok()?,
        })
    });
    found.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    fn example() -> Bucket {
        Bucket {
            endpoint: "https://examplebucket.s3.amazonaws.com".into(),
            region: "us-east-1".into(),
            name: "examplebucket".into(),
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            object: "clos-backup-0a1b2c3d.clos".into(),
        }
    }

    /// The examples of "Signature Calculations for the Authorization Header"
    /// in the reference of Amazon S3, without the headers we never send.
    #[test]
    fn a_request_is_signed_as_the_service_expects() {
        let empty = sha256(&[b""]);
        assert_eq!(
            hex(&empty),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut signed = Signed {
            method: "GET",
            host: "examplebucket.s3.amazonaws.com",
            path: "/",
            query: "lifecycle=",
            body: empty,
            at: "20130524T000000Z".into(),
        };
        let start = "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/\
                     aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=";
        let lifecycle = "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543";
        assert_eq!(
            signed.authorization(&example()),
            format!("{start}{lifecycle}")
        );
        signed.query = "max-keys=2&prefix=J";
        let list = "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7";
        assert_eq!(signed.authorization(&example()), format!("{start}{list}"));
        // spaces around what was pasted do not count, and no region is that one
        let pasted = Bucket {
            region: " ".into(),
            access_key: " AKIAIOSFODNN7EXAMPLE\n".into(),
            secret_key: "\twJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY ".into(),
            ..example()
        };
        assert_eq!(signed.authorization(&pasted), format!("{start}{list}"));
        let other = Bucket {
            region: "fr-par".into(),
            ..example()
        };
        assert!(!signed.authorization(&other).ends_with(list));
    }

    #[test]
    fn a_time_is_written_as_the_service_reads_it() {
        assert_eq!(stamp(0), "19700101T000000Z");
        assert_eq!(stamp(1_369_353_600), "20130524T000000Z");
        assert_eq!(stamp(1_709_251_199), "20240229T235959Z");
        assert_eq!(stamp(1_709_251_200), "20240301T000000Z");
        assert_eq!(stamp(1_798_891_508), "20270102T120508Z");
        assert_eq!(stamp(4_102_444_799), "20991231T235959Z");
        // the ends of four centuries and of one
        assert_eq!(stamp(951_782_400), "20000229T000000Z");
        assert_eq!(stamp(951_868_800), "20000301T000000Z");
        assert_eq!(stamp(4_107_456_000), "21000228T000000Z");
        assert_eq!(stamp(4_107_542_400), "21000301T000000Z");
        assert_eq!(stamp(7_258_118_400), "22000101T000000Z");
    }

    #[test]
    fn names_are_written_as_the_signature_wants() {
        assert_eq!(encode("clos-backup-0a.clos", false), "clos-backup-0a.clos");
        assert_eq!(encode("a b/é~_", false), "a%20b/%C3%A9~_");
        assert_eq!(encode("a/b+c", true), "a%2Fb%2Bc");
    }

    const LIST: &str = "<?xml version=\"1.0\"?><ListBucketResult><Name>mine</Name>\
        <Contents><Key>clos-backup-00ff00ff.clos</Key>\
        <LastModified>2027-01-01T08:00:00.000Z</LastModified><Size>120</Size></Contents>\
        <Contents><Key>clos-backup-photo.clos</Key>\
        <LastModified>2027-01-03T08:00:00.000Z</LastModified><Size>1</Size></Contents>\
        <Contents><Key>clos-backup-&lt;.clos</Key>\
        <LastModified>2027-01-03T08:00:00.000Z</LastModified><Size>1</Size></Contents>\
        <Contents><Key>clos-backup-0a1b2c3d.clos</Key>\
        <LastModified>2027-01-02T08:00:00.000Z</LastModified><Size>4096</Size></Contents>\
        <Contents><Key>clos-backup-12.clos</Key><Size>4096</Size></Contents>\
        <Contents><Key>clos-backup-34.clos</Key>\
        <LastModified>2027-01-02T08:00:00.000Z</LastModified><Size>many</Size>\
        </ListBucketResult>";

    #[test]
    fn only_our_backups_are_read_in_a_list() {
        let found = contents(LIST);
        let names: Vec<_> = found.iter().map(|f| f.object.as_str()).collect();
        assert_eq!(
            names,
            ["clos-backup-00ff00ff.clos", "clos-backup-0a1b2c3d.clos"]
        );
        assert_eq!(found[1].bytes, 4096);
        assert_eq!(found[1].changed, "2027-01-02T08:00:00.000Z");
        assert_eq!(contents("<Error><Code>AccessDenied</Code></Error>"), []);
        assert_eq!(between("<Code>a</Code><Code>b</Code>", "Code"), Some("a"));
        assert_eq!(between("<Code>a", "Code"), None);
        assert_eq!(between("a</Code>", "Code"), None);
    }

    #[test]
    fn an_answer_is_read_whole_or_not_at_all() {
        struct Cut;
        impl Read for Cut {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::ConnectionReset.into())
            }
        }
        assert_eq!(whole(&b"abc"[..], 3), Some(b"abc".to_vec()));
        assert_eq!(whole(&b"abc"[..], 4), Some(b"abc".to_vec()));
        assert_eq!(whole(&b"abc"[..], 2), None);
        assert_eq!(whole(&b""[..], 0), Some(Vec::new()));
        assert_eq!(whole(&b"a"[..], u64::MAX), Some(b"a".to_vec()));
        assert_eq!(whole(Cut, 9), None);
    }

    #[test]
    fn a_refusal_says_what_to_change() {
        let keys = refusal(403, "SignatureDoesNotMatch").key;
        assert_eq!(keys, refusal(403, "InvalidAccessKeyId").key);
        assert_eq!(keys, refusal(400, "InvalidToken").key);
        let all: Vec<_> = [
            (403, "InvalidAccessKeyId"),
            (403, "RequestTimeTooSkewed"),
            (404, "NoSuchBucket"),
            (404, "NoSuchKey"),
            (400, "AuthorizationHeaderMalformed"),
            (403, "AccessDenied"),
            (500, "InternalError"),
        ]
        .map(|(status, code)| refusal(status, code).key)
        .into();
        for (i, a) in all.iter().enumerate() {
            assert!(all[i + 1..].iter().all(|b| a != b), "{a}");
        }
        assert_eq!(refusal(400, "NoSuchBucket").key, all[2]);
        assert_eq!(refusal(401, "").key, refusal(403, "AccessDenied").key);
        assert_eq!(refusal(404, "").key, refusal(404, "NoSuchBucket").key);
        assert_eq!(refusal(503, "").key, refusal(500, "InternalError").key);
        let other = refusal(
            503,
            "<b>Slow Down</b>\nplease, a very long text that is no code at all",
        );
        assert_eq!(other.values[0].1, "503");
        assert_eq!(
            other.values[1].1,
            "bSlowDownbpleaseaverylongtextthatisnocodeatall"
        );
        assert_eq!(refusal(500, "").values[1].1, "?");
    }

    /// A service of one bucket, on this machine: it answers `status` and
    /// `body` to each request, and gives back what it was asked.
    fn service(answers: Vec<(u16, Vec<u8>)>) -> (String, std::thread::JoinHandle<Vec<Asked>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for (status, body) in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream);
                let mut head = Vec::new();
                loop {
                    let mut line = String::new();
                    lines.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    head.push(line.trim().to_string());
                }
                let of = |name: &str| {
                    let mut named = head.iter().filter_map(|h| h.split_once(": "));
                    let found = named.find(|(n, _)| n.eq_ignore_ascii_case(name));
                    found.map(|(_, v)| v.to_string()).unwrap_or_default()
                };
                let mut sent = vec![0; of("content-length").parse().unwrap_or(0)];
                lines.read_exact(&mut sent).unwrap();
                asked.push(Asked {
                    line: head[0].clone(),
                    host: of("host"),
                    at: of("x-amz-date"),
                    hash: of("x-amz-content-sha256"),
                    authorization: of("authorization"),
                    sent,
                });
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let mut stream = lines.into_inner();
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
            }
            asked
        });
        (at, served)
    }

    struct Asked {
        line: String,
        host: String,
        at: String,
        hash: String,
        authorization: String,
        sent: Vec<u8>,
    }

    impl Asked {
        /// Whether the signature is that of what was really sent.
        fn is_signed_by(&self, bucket: &Bucket) -> bool {
            let mut line = self.line.split(' ');
            let (method, target) = (line.next().unwrap(), line.next().unwrap());
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            let signed = Signed {
                method,
                host: &self.host,
                path,
                query,
                body: sha256(&[&self.sent]),
                at: self.at.clone(),
            };
            self.hash == hex(&signed.body) && self.authorization == signed.authorization(bucket)
        }
    }

    #[test]
    fn a_backup_goes_to_a_bucket_and_comes_back() {
        let proxy = ProxySettings::default();
        let denied = b"<Error><Code>AccessDenied</Code></Error>".to_vec();
        let answers = vec![
            (200, Vec::new()),
            (200, LIST.as_bytes().to_vec()),
            (200, b"sealed".to_vec()),
            (403, denied),
        ];
        let (endpoint, served) = service(answers);
        let bucket = Bucket {
            endpoint: format!("{endpoint}/"),
            name: "my.bucket".into(),
            ..example()
        };
        assert_eq!(bucket.put(b"sealed", &proxy), Ok(()));
        let found = bucket.list(&proxy).unwrap();
        assert_eq!(
            found[0].object, "clos-backup-0a1b2c3d.clos",
            "the latest first"
        );
        assert_eq!(found.len(), 2);
        assert_eq!(bucket.get(&proxy).as_deref(), Ok(&b"sealed"[..]));
        let no = bucket.put(b"again", &proxy).unwrap_err();
        assert_eq!(no.key, refusal(403, "AccessDenied").key);

        let other = Bucket {
            secret_key: "another".into(),
            ..bucket.clone()
        };
        let asked = served.join().unwrap();
        let lines: Vec<_> = asked.iter().map(|a| a.line.as_str()).collect();
        assert_eq!(
            lines,
            [
                "PUT /my.bucket/clos-backup-0a1b2c3d.clos HTTP/1.1",
                "GET /my.bucket?list-type=2&prefix=clos-backup- HTTP/1.1",
                "GET /my.bucket/clos-backup-0a1b2c3d.clos HTTP/1.1",
                "PUT /my.bucket/clos-backup-0a1b2c3d.clos HTTP/1.1",
            ]
        );
        assert_eq!(asked[0].sent, b"sealed");
        assert_eq!(asked[0].host, endpoint.trim_start_matches("http://"));
        let now = crate::now_millis() / 1000;
        let lately = [now - 60, now].map(|at| stamp(at)[..11].to_string());
        assert!(
            lately.contains(&asked[0].at[..11].to_string()),
            "{}",
            asked[0].at
        );
        for a in &asked {
            assert!(a.is_signed_by(&bucket), "{}", a.line);
            assert!(!a.is_signed_by(&other), "other keys");
        }
    }

    #[test]
    fn a_backup_only_goes_where_nobody_reads_the_keys() {
        let proxy = ProxySettings::default();
        let address = text!("This is not the address of a storage service.").key;
        let at = |endpoint: &str, name: &str| Bucket {
            endpoint: endpoint.into(),
            name: name.into(),
            ..example()
        };
        for (endpoint, name) in [
            ("http://s3.example.com", "b"),
            ("s3.example.com", "b"),
            ("https://", "b"),
            ("", "b"),
            ("https://s3.example.com/folder", "b"),
            ("https://s3.example.com?x=1", "b"),
            ("http://localhost.example.com", "b"),
            ("https://localhost:1", ""),
        ] {
            let no = at(endpoint, name).put(b"x", &proxy).unwrap_err();
            assert_eq!(no.key, address, "{endpoint}");
        }
        // nothing listens there
        let unreachable = at("http://127.0.0.1:1", "b").get(&proxy).unwrap_err();
        assert!(
            unreachable.key.starts_with("Could not reach"),
            "{}",
            unreachable.key
        );
    }
}
