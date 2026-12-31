//! The program of the bot: started again when it stops, told what happens on
//! its standard input, and heard on its standard output. What it writes on its
//! standard error goes to that of `hearth-bot`.

use crate::talk::{Asked, Place};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep, timeout};

/// Events that wait for a program that is slow or starting again.
const WAITING: usize = 1000;
/// Longest line it may write, in bytes.
const MAX_LINE: usize = 1 << 20;
/// Between two starts, doubled each time it stops at once.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LAST_PAUSE: Duration = Duration::from_secs(60);
/// A program that ran this long did not fail to start.
const RAN: Duration = Duration::from_secs(60);
/// What it has to end by itself once its input is closed.
const TO_END: Duration = Duration::from_secs(5);

/// An event for the program.
#[derive(Debug)]
pub struct Line {
    pub json: String,
    /// Where the message is that this tells, to mark it as read.
    pub read: Option<Place>,
}

/// From the program, or about it.
#[derive(Debug)]
pub enum Said {
    /// It starts: what to tell it first.
    Starts(oneshot::Sender<String>),
    Asked(Asked),
    /// It wrote something else.
    Wrong(String),
    /// It was given a [`Line`] with a message there.
    Read(Place),
}

pub struct Script {
    lines: mpsc::Sender<Line>,
    task: tokio::task::JoinHandle<()>,
}

impl Script {
    /// The program gets first, each time, what [`Said::Starts`] is answered.
    pub fn start(run: Vec<String>, folder: PathBuf) -> (Self, mpsc::Receiver<Said>) {
        let (lines, to_tell) = mpsc::channel(WAITING);
        let (said, heard) = mpsc::channel(64);
        let keeper = Keeper {
            run,
            folder,
            lines: to_tell,
            said,
            holding: None,
        };
        let task = tokio::spawn(keeper.keep());
        (Self { lines, task }, heard)
    }

    /// Whether there was room for it.
    pub fn tell(&self, line: Line) -> bool {
        self.lines.try_send(line).is_ok()
    }

    /// Let the program end.
    pub async fn stop(self) {
        drop(self.lines);
        let _ = self.task.await;
    }
}

struct Keeper {
    run: Vec<String>,
    folder: PathBuf,
    lines: mpsc::Receiver<Line>,
    said: mpsc::Sender<Said>,
    /// Being written when the program stopped: for the next one.
    holding: Option<Line>,
}

impl Keeper {
    async fn keep(mut self) {
        let mut pause = None;
        loop {
            let started = Instant::now();
            match self.spawn() {
                Ok(child) => {
                    if self.attend(child).await {
                        return;
                    }
                }
                Err(e) => tracing::error!("cannot start {}: {e}", self.run[0]),
            }
            let wait = pause_after(started.elapsed(), pause);
            pause = Some(wait);
            tracing::warn!("the program starts again in {} s", wait.as_secs());
            tokio::select! {
                () = sleep(wait) => {}
                () = self.said.closed() => return,
            }
            if self.lines.is_closed() {
                return;
            }
        }
    }

    fn spawn(&self) -> std::io::Result<Child> {
        Command::new(&self.run[0])
            .args(&self.run[1..])
            .current_dir(&self.folder)
            .env_remove("HEARTH_BOT_PASSPHRASE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
    }

    /// Talk with the program until it stops, or until there is nothing more to
    /// tell it, for good: true then.
    async fn attend(&mut self, mut child: Child) -> bool {
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            unreachable!("both are piped");
        };
        let hearing = tokio::spawn(hear(output, self.said.clone()));
        let over = tokio::select! {
            over = self.tell(input) => over,
            _ = child.wait() => false,
        };
        let status = match timeout(TO_END, child.wait()).await {
            Ok(status) => status,
            Err(_) => {
                tracing::warn!("the program does not end: it is stopped");
                let _ = child.start_kill();
                child.wait().await
            }
        };
        // a process it started may still hold its output
        let mut hearing = hearing;
        if timeout(TO_END, &mut hearing).await.is_err() {
            hearing.abort();
        }
        if !over {
            match status {
                Ok(s) => tracing::warn!("the program stopped: {s}"),
                Err(e) => tracing::warn!("the program stopped: {e}"),
            }
        }
        over
    }

    async fn tell(&mut self, mut input: ChildStdin) -> bool {
        let (tell, told) = oneshot::channel();
        let _ = self.said.send(Said::Starts(tell)).await;
        let Ok(ready) = told.await else {
            return false;
        };
        if write(&mut input, &ready).await.is_err() {
            return false;
        }
        loop {
            if self.holding.is_none() {
                self.holding = self.lines.recv().await;
            }
            let Some(line) = &self.holding else {
                return true;
            };
            if write(&mut input, &line.json).await.is_err() {
                return false;
            }
            if let Some(place) = self.holding.take().and_then(|l| l.read) {
                let _ = self.said.send(Said::Read(place)).await;
            }
        }
    }
}

/// How long to wait before it starts again, when it ran for so long and the
/// wait before that start was `last`.
fn pause_after(ran: Duration, last: Option<Duration>) -> Duration {
    match last {
        Some(last) if ran < RAN => (2 * last).min(LAST_PAUSE),
        _ => FIRST_PAUSE,
    }
}

async fn write(to: &mut ChildStdin, line: &str) -> std::io::Result<()> {
    to.write_all(format!("{line}\n").as_bytes()).await?;
    to.flush().await
}

async fn hear(from: impl AsyncRead + Unpin, said: mpsc::Sender<Said>) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        line.clear();
        let most = MAX_LINE as u64;
        match (&mut from).take(most).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let whole = line.last() == Some(&b'\n');
        let cut = !whole && line.len() == MAX_LINE;
        if cut || too_long {
            // said once, at its end
            too_long = cut;
            if cut {
                continue;
            }
            let why = format!("a line has at most {MAX_LINE} bytes");
            if said.send(Said::Wrong(why)).await.is_err() {
                return;
            }
            continue;
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        let what = match serde_json::from_slice(&line) {
            Ok(asked) => Said::Asked(asked),
            Err(e) => Said::Wrong(e.to_string()),
        };
        if said.send(what).await.is_err() {
            return;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::talk::Do;

    fn sh(script: &str) -> (Script, mpsc::Receiver<Said>) {
        let run = ["sh", "-c", script].map(String::from).to_vec();
        let (s, heard) = Script::start(run, std::env::temp_dir());
        (s, heard)
    }

    async fn next(heard: &mut mpsc::Receiver<Said>) -> Said {
        loop {
            let said = timeout(Duration::from_secs(20), heard.recv()).await;
            match said.expect("in time").expect("still there") {
                Said::Starts(tell) => tell.send("ready".into()).unwrap(),
                said => return said,
            }
        }
    }

    fn place() -> Place {
        format!("group:{}/general", "ab".repeat(16))
            .parse()
            .unwrap()
    }

    fn line(json: &str) -> Line {
        Line {
            json: json.into(),
            read: Some(place()),
        }
    }

    /// Says back each line as the text of an edit.
    const ECHO: &str = r#"while read l; do echo "{\"do\":\"save_file\",\"message\":\"group:00000000000000000000000000000000#00000000000000000000000000000000\",\"path\":\"$l\"}"; done"#;

    async fn echoed(heard: &mut mpsc::Receiver<Said>) -> String {
        loop {
            match next(heard).await {
                Said::Asked(Asked {
                    what: Do::SaveFile { path, .. },
                    ..
                }) => return path.display().to_string(),
                Said::Read(_) => {}
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_program_that_stops_at_once_waits_longer_each_time() {
        let short = RAN - Duration::from_millis(1);
        let mut waits = Vec::new();
        let mut last = None;
        for _ in 0..8 {
            last = Some(pause_after(short, last));
            waits.push(last.unwrap().as_secs());
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(pause_after(RAN, last), FIRST_PAUSE);
    }

    #[tokio::test]
    async fn a_program_is_told_and_heard() {
        let (s, mut heard) = sh(ECHO);
        assert_eq!(echoed(&mut heard).await, "ready");
        assert!(s.tell(line("one")));
        let mut read = false;
        let mut said = false;
        while !(read && said) {
            match next(&mut heard).await {
                Said::Read(p) => read = p == place(),
                Said::Asked(_) => said = true,
                Said::Wrong(e) => panic!("{e}"),
                Said::Starts(_) => panic!("it did not stop"),
            }
        }
        let stopping = Instant::now();
        s.stop().await;
        assert!(stopping.elapsed() < TO_END, "it ended by itself");
        assert!(heard.recv().await.is_none());
    }

    #[tokio::test]
    async fn a_program_that_stops_starts_again_and_misses_nothing() {
        let (s, mut heard) = sh(&format!("read first; echo \"[$first\"; {ECHO} | head -n 1"));
        // it is told that it is ready, and what it writes then is no JSON
        assert!(matches!(next(&mut heard).await, Said::Wrong(_)));
        assert!(s.tell(line("one")));
        assert_eq!(echoed(&mut heard).await, "one");
        drop(s);
        drop(heard);
    }

    #[tokio::test]
    async fn a_program_that_does_not_end_is_stopped() {
        let (s, mut heard) = sh("echo {}; exec sleep 600");
        assert!(matches!(next(&mut heard).await, Said::Wrong(_)));
        let stopping = Instant::now();
        s.stop().await;
        assert!((TO_END..2 * TO_END).contains(&stopping.elapsed()));
    }

    #[tokio::test]
    async fn events_wait_for_it_up_to_a_limit() {
        let (s, _heard) = sh("exec sleep 600");
        // some more fit in the pipe
        let big = "x".repeat(100_000);
        let taken = (0..2 * WAITING).filter(|_| s.tell(line(&big))).count();
        assert!((WAITING..WAITING + 5).contains(&taken), "{taken}");
    }

    #[tokio::test]
    async fn a_line_too_long_is_left_out_alone() {
        let (tx, mut heard) = mpsc::channel(8);
        let long = "x".repeat(2 * MAX_LINE + 5);
        let fits = format!("\"{}\"", "y".repeat(MAX_LINE - 3));
        let text = format!("{long}\n\n{fits}\nlast");
        hear(text.as_bytes(), tx).await;
        let mut said = Vec::new();
        while let Some(Said::Wrong(e)) = heard.recv().await {
            said.push(e.contains("at most"));
        }
        assert_eq!(said, [true, false, false]);
    }
}
