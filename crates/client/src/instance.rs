//! One app per profile: a second launch hands its argument (an invite link)
//! to the running one, then exits.
//!
//! The running app listens on a loopback port and writes `<port> <token>` to
//! `instance` in the profile directory, which only its user can read. A
//! launch reads that file, sends `<token> <message>` and waits for `ok`.
//! When nobody holds the profile (the file was left by an app that is gone),
//! or without an answer, the launch opens the profile itself.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

const FILE: &str = "instance";
/// The longest message: an invite link is a few hundred bytes.
const MAX: u64 = 4096;
const TIMEOUT: Duration = Duration::from_secs(2);

/// Listen for later launches, and pass each one's message to `on_msg` (empty
/// when the launch had no argument: show the window). Call it once the
/// profile is open, so the file names the app holding it.
pub fn serve(dir: &Path, on_msg: impl Fn(String) + Send + 'static) -> std::io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let token = hearth_proto::hex(&hearth_crypto::prims::random::<16>());
    let port = listener.local_addr()?.port();
    crate::store::write_private(&dir.join(FILE), format!("{port} {token}").as_bytes())?;
    std::thread::Builder::new()
        .name("hearth-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                // one at a time: launches are rare, and each is bounded by TIMEOUT
                if let Some(msg) = receive(stream, &token) {
                    on_msg(msg);
                }
            }
        })?;
    Ok(())
}

fn receive(stream: TcpStream, token: &str) -> Option<String> {
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    let mut line = String::new();
    BufReader::new(stream.try_clone().ok()?.take(MAX))
        .read_line(&mut line)
        .ok()?;
    let (got, msg) = line.strip_suffix('\n')?.split_once(' ')?;
    if !same(got.as_bytes(), token.as_bytes()) {
        return None;
    }
    (&stream).write_all(b"ok\n").ok()?;
    Some(msg.to_owned())
}

/// Constant-time comparison: the token is the only thing between other local
/// users and the running app.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// Whether an app runs on this profile.
pub fn runs(dir: &Path) -> bool {
    crate::store::in_use(dir)
}

/// Hand `msg` to the app running on this profile. False when none answered.
pub fn forward(dir: &Path, msg: &str) -> bool {
    // Windows takes two seconds to tell that a port is closed
    if !crate::store::in_use(dir) {
        return false;
    }
    let send = || -> Option<()> {
        let file = std::fs::read_to_string(dir.join(FILE)).ok()?;
        let (port, token) = file.split_once(' ')?;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port.parse().ok()?));
        let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).ok()?;
        stream.set_read_timeout(Some(TIMEOUT)).ok()?;
        stream
            .write_all(format!("{token} {}\n", msg.replace('\n', "")).as_bytes())
            .ok()?;
        let mut ack = [0; 3];
        stream.read_exact(&mut ack).ok()?;
        (&ack == b"ok\n").then_some(())
    };
    send().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("hearth-instance-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// What the app that has the profile holds.
    fn hold(dir: &Path) -> std::fs::File {
        let lock = std::fs::File::create(dir.join("lock")).unwrap();
        lock.try_lock().unwrap();
        lock
    }

    #[test]
    fn forwards_to_the_running_app() {
        let d = dir("ok");
        let _app = hold(&d);
        let (tx, rx) = mpsc::channel();
        serve(&d, move |m| tx.send(m).unwrap()).unwrap();
        assert!(forward(&d, "hearth://add/abc?relay=r:1"));
        assert_eq!(
            rx.recv_timeout(TIMEOUT).unwrap(),
            "hearth://add/abc?relay=r:1"
        );
        assert!(forward(&d, ""));
        assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), "");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_wrong_token_is_ignored() {
        let d = dir("token");
        let _app = hold(&d);
        let (tx, rx) = mpsc::channel();
        serve(&d, move |m| tx.send(m).unwrap()).unwrap();
        let file = std::fs::read_to_string(d.join(FILE)).unwrap();
        let (port, token) = file.split_once(' ').unwrap();
        let wrong: String = token.chars().rev().collect();
        std::fs::write(d.join(FILE), format!("{port} {wrong}")).unwrap();
        assert!(!forward(&d, "x"));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn nothing_answers_without_an_app() {
        let d = dir("none");
        assert!(!forward(&d, "x"));
        // a file left by an app that is gone
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(d.join(FILE), format!("{port} 00")).unwrap();
        assert!(!forward(&d, "x"));
        // even while another one starts
        assert!(!runs(&d));
        let _app = hold(&d);
        assert!(runs(&d));
        assert!(!forward(&d, "x"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_file_of_an_app_that_is_gone_is_not_followed() {
        let d = dir("gone");
        let (tx, rx) = mpsc::channel();
        serve(&d, move |m| tx.send(m).unwrap()).unwrap();
        drop(hold(&d));
        assert!(!forward(&d, "x"));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn same_compares_whole_tokens() {
        assert!(same(b"abcd", b"abcd"));
        assert!(!same(b"abcd", b"abce"));
        assert!(!same(b"abc", b"abcd"));
        assert!(!same(b"", b"a"));
    }
}
