//! How the relay does. It looks at itself every few seconds. When something
//! is full, late or about to stop, its operator hears of it in the log and
//! through [`crate::alerts`], and the people who use it in their app, as far
//! as it changes something for them.

use crate::store::replace;
use crate::telemetry::{memory, memory_left, open_files};
use crate::{Shared, alerts};
use bytesize::ByteSize;
use hearth_proto::{Health, Maintenance, Trouble, now_millis};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// How often the relay looks at itself.
const LOOK: Duration = Duration::from_secs(15);
/// How often the log says how it does, in looks: every hour.
const STATUS: u64 = 240;
/// What is left to a certificate when it is told, in seconds: 2 days.
const EXPIRES_SOON: u64 = 172_800;
/// A request that takes longer is late: people notice.
const LATE: Duration = Duration::from_secs(1);
/// The same for what was written to be on the disk.
const LATE_DISK: Duration = Duration::from_millis(500);
/// How often a task asks for its turn, and how late it may get it.
const TURN: Duration = Duration::from_millis(250);
const LATE_TURN: Duration = Duration::from_millis(100);
/// Loss on the way to someone in a call, in percent, that is heard.
pub const LOSSY: u32 = 10;
const ANNOUNCED: &str = "maintenance.json";

/// How many of something came late, or failed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Late {
    pub late: u64,
    pub all: u64,
}

impl Late {
    /// One in ten, and not just one or two.
    fn often(self) -> bool {
        self.late >= 3 && self.late * 10 >= self.all
    }
}

/// Counts them between two looks.
#[derive(Debug, Default)]
pub struct Pace {
    late: AtomicU64,
    all: AtomicU64,
}

impl Pace {
    pub fn note(&self, late: bool) {
        self.all.fetch_add(1, Relaxed);
        self.late.fetch_add(late.into(), Relaxed);
    }

    pub fn request(&self, took: Duration) {
        self.note(took >= LATE);
    }

    pub fn disk(&self, took: Duration) {
        self.note(took >= LATE_DISK);
    }

    pub fn take(&self) -> Late {
        Late {
            late: self.late.swap(0, Relaxed),
            all: self.all.swap(0, Relaxed),
        }
    }
}

/// What is used of what there is, or may be.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub used: u64,
    pub max: u64,
}

impl Share {
    fn is_over(self, percent: u64) -> bool {
        let (used, max) = (u128::from(self.used), u128::from(self.max));
        max > 0 && used * 100 >= max * u128::from(percent)
    }

    fn left(self) -> u64 {
        self.max.saturating_sub(self.used)
    }
}

/// What must stay free on the disk: the messages have the same one as the
/// files, and the relay stops when it is full.
pub fn reserve(disk: u64) -> u64 {
    (disk / 10).min(2 << 30)
}

/// What the relay sees when it looks at itself.
#[derive(Debug, Clone, Default)]
struct Facts {
    /// Unix time, in ms.
    now: u64,
    connections: Share,
    messages: Share,
    files: Share,
    open_files: Option<Share>,
    /// The disk of the data folder.
    disk: Option<Share>,
    memory: Option<Share>,
    /// Percent of all its processors.
    processor: Option<u64>,
    disk_fails: bool,
    /// Requests of clients; writes to the disk; turns of a task.
    requests: Late,
    writes: Late,
    turns: Late,
    /// People in calls, and those on whose way much is lost.
    listeners: Late,
    /// Files refused for lack of space.
    files_refused: u64,
    bucket: Late,
    /// When the certificate for browsers expires, as a Unix time.
    expires: Option<u64>,
    /// Of the cluster: those reached, this one included.
    relays: Share,
}

/// What may go wrong, what matters most first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Problem {
    DiskFails,
    MessagesFull,
    FilesFull,
    Slow,
    Network,
    Disk,
    Memory,
    Connections,
    OpenFiles,
    Messages,
    Files,
    Bucket,
    Certificate,
    Relays,
}

/// Whether a problem shows, whether it is gone, and for how many looks in a
/// row before either counts.
struct Signs {
    shows: bool,
    gone: bool,
    looks: (u32, u32),
}

impl Problem {
    const ALL: [Self; 14] = [
        Self::DiskFails,
        Self::MessagesFull,
        Self::FilesFull,
        Self::Slow,
        Self::Network,
        Self::Disk,
        Self::Memory,
        Self::Connections,
        Self::OpenFiles,
        Self::Messages,
        Self::Files,
        Self::Bucket,
        Self::Certificate,
        Self::Relays,
    ];

    fn signs(self, f: &Facts) -> Signs {
        let when = |shows: bool, looks| Signs {
            shows,
            gone: !shows,
            looks,
        };
        let over = |s: Share, from, until, looks| Signs {
            shows: s.is_over(from),
            gone: !s.is_over(until),
            looks: (looks, looks),
        };
        match self {
            Self::DiskFails => when(f.disk_fails, (1, 1)),
            Self::MessagesFull => over(f.messages, 98, 95, 1),
            // nobody may try for a while
            Self::FilesFull => when(f.files_refused > 0, (1, 40)),
            Self::Slow => when(f.requests.often() || f.turns.often(), (2, 8)),
            Self::Network => {
                let Late { late, all } = f.listeners;
                when(all >= 6 && late * 2 >= all, (4, 8))
            }
            Self::Disk => {
                let disk = f.disk.unwrap_or_default();
                let (left, least) = (disk.left(), reserve(disk.max));
                Signs {
                    shows: left < least,
                    gone: left >= least + least / 4,
                    looks: (1, 1),
                }
            }
            Self::Memory => over(f.memory.unwrap_or_default(), 95, 90, 4),
            Self::Connections => over(f.connections, 90, 80, 1),
            Self::OpenFiles => over(f.open_files.unwrap_or_default(), 90, 80, 1),
            Self::Messages => over(f.messages, 90, 80, 1),
            Self::Files => over(f.files, 90, 80, 1),
            Self::Bucket => when(f.bucket.late >= 3, (1, 40)),
            Self::Certificate => when(f.expires.is_some_and(|at| soon(at, f.now)), (1, 1)),
            // one that is updated is back before that
            Self::Relays => when(f.relays.used < f.relays.max, (20, 1)),
        }
    }

    /// What the operator has to know, and may do.
    fn says(self, f: &Facts) -> String {
        let share = |s: Share| format!("{} of {}", size(s.used), size(s.max));
        match self {
            Self::DiskFails => "the disk refuses what the relay stores: it takes no message until \
                 that works again. Is the disk full, or gone?"
                .into(),
            Self::MessagesFull => format!(
                "messages.storage is full ({}): messages to people who are away are refused. \
                 Raise it, if the disk has room",
                share(f.messages)
            ),
            Self::FilesFull => "files are refused for lack of space: none is old enough to go. \
                 Raise files.storage if the disk has room, or lower files.keep_at_least"
                .into(),
            Self::Slow => {
                let why = if f.writes.often() {
                    "the disk is slow"
                } else if f.processor.is_some_and(|p| p >= 80) {
                    "the processor is saturated: take a larger machine, or run several relays"
                } else {
                    "see what else this machine does"
                };
                format!("the relay answers late: {why}")
            }
            Self::Network => format!(
                "much is lost on the way to {} of the {} people in calls: the network of this \
                 machine is probably saturated. Lower calls.video_rate or files.rate, or take a \
                 faster one",
                f.listeners.late, f.listeners.all
            ),
            Self::Disk => {
                let disk = f.disk.unwrap_or_default();
                format!(
                    "the disk is nearly full: {} left of {}. The oldest files go early, and new \
                     ones may be refused. Free some space, or lower files.storage",
                    size(disk.left()),
                    size(disk.max)
                )
            }
            Self::Memory => format!(
                "the machine is short of memory: {} left. The system may stop the relay. Lower \
                 connections.max, or take a larger one",
                size(f.memory.unwrap_or_default().left())
            ),
            Self::Connections => format!(
                "nearly at the limit of connections.max ({} of {}): new clients will be turned \
                 away. Raise it, if the memory allows",
                f.connections.used, f.connections.max
            ),
            Self::OpenFiles => {
                let s = f.open_files.unwrap_or_default();
                format!(
                    "nearly at the limit of open files ({} of {}): clients over TCP will be \
                     turned away. Raise LimitNOFILE, or ulimit -n",
                    s.used, s.max
                )
            }
            Self::Messages => format!(
                "nearly at the limit of messages.storage ({}): messages to people who are away \
                 will be refused. Raise it, if the disk has room",
                share(f.messages)
            ),
            Self::Files => format!(
                "nearly at the limit of files.storage ({}): the oldest files will go early",
                share(f.files)
            ),
            Self::Bucket => "the bucket does not answer, or refuses: files cannot be sent or \
                 fetched. The log has the error"
                .into(),
            Self::Certificate => "browsers.certificate expires in less than 2 days: browsers will \
                 not connect. Is it renewed?"
                .into(),
            Self::Relays => format!(
                "only {} of the {} relays are reached. They serve everyone, but one more that \
                 stops may lose messages",
                f.relays.used, f.relays.max
            ),
        }
    }

    /// What the operator hears once it is over.
    fn over(self) -> &'static str {
        match self {
            Self::DiskFails => "the disk works again",
            Self::MessagesFull => "there is room for messages again",
            Self::FilesFull => "files are no longer refused",
            Self::Slow => "the relay answers in time again",
            Self::Network => "calls are no longer losing much",
            Self::Disk => "the disk has room again",
            Self::Memory => "the machine has memory again",
            Self::Connections => "well under connections.max again",
            Self::OpenFiles => "well under the limit of open files again",
            Self::Messages => "well under messages.storage again",
            Self::Files => "well under files.storage again",
            Self::Bucket => "the bucket works again",
            Self::Certificate => "browsers.certificate is renewed",
            Self::Relays => "all the relays are reached again",
        }
    }

    /// What it changes for those who use the relay.
    fn told(self) -> Option<Trouble> {
        match self {
            Self::DiskFails => Some(Trouble::NotStoring),
            Self::MessagesFull => Some(Trouble::MessagesFull),
            Self::FilesFull => Some(Trouble::FilesFull),
            Self::Slow | Self::Network => Some(Trouble::Slow),
            _ => None,
        }
    }
}

/// `expires` is in seconds, `now` in milliseconds.
fn soon(expires: u64, now: u64) -> bool {
    expires < now / 1000 + EXPIRES_SOON
}

fn size(bytes: u64) -> String {
    ByteSize(bytes).to_string()
}

/// Something to tell once when it starts, and once when it is over.
#[derive(Debug, Clone, Copy, Default)]
struct Alarm {
    on: bool,
    /// Looks in a row that say it changed.
    looks: u32,
}

impl Alarm {
    /// Whether it changed.
    fn look(&mut self, signs: &Signs) -> bool {
        let (changes, enough) = match self.on {
            false => (signs.shows, signs.looks.0),
            true => (signs.gone, signs.looks.1),
        };
        self.looks = if changes { self.looks + 1 } else { 0 };
        let changed = self.looks >= enough;
        if changed {
            *self = Self {
                on: !self.on,
                looks: 0,
            };
        }
        changed
    }
}

/// The alarms of all the problems, in the order of [`Problem::ALL`].
#[derive(Debug, Default)]
struct Alarms([Alarm; Problem::ALL.len()]);

impl Alarms {
    /// Those that changed.
    fn look(&mut self, facts: &Facts) -> Vec<Problem> {
        let all = Problem::ALL.into_iter().zip(&mut self.0);
        let changed = all.filter_map(|(p, alarm)| alarm.look(&p.signs(facts)).then_some(p));
        changed.collect()
    }

    fn on(&self) -> impl Iterator<Item = Problem> {
        let all = Problem::ALL.into_iter().zip(&self.0);
        all.filter_map(|(p, alarm)| alarm.on.then_some(p))
    }
}

/// What `hearth-server status` shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub name: String,
    /// Seconds.
    pub uptime: u64,
    pub connections: Share,
    pub messages: Share,
    pub messages_waiting: u64,
    pub files: Share,
    pub files_stored: u64,
    pub calls: u64,
    pub in_calls: u64,
    pub disk: Option<Share>,
    /// Percent.
    pub processor: Option<u64>,
    pub memory: Option<u64>,
    pub relays: Share,
    pub maintenance: Option<Maintenance>,
    pub problems: Vec<String>,
}

pub(crate) struct Watch {
    /// Requests since the last look.
    pub requests: Pace,
    turns: Pace,
    /// The data folder.
    dir: Option<PathBuf>,
    /// What the clients were told last.
    told: RwLock<Health>,
    maintenance: Mutex<Option<Maintenance>>,
    /// As of the last look.
    last: Mutex<(Facts, Vec<(Problem, String)>)>,
}

impl Watch {
    pub fn new(dir: Option<&Path>) -> Self {
        let announced = || {
            let text = std::fs::read(dir?.join(ANNOUNCED)).ok()?;
            serde_json::from_slice(&text).ok()
        };
        let now = now_millis();
        let maintenance = announced().filter(|m: &Maintenance| m.end > now);
        Self {
            requests: Pace::default(),
            turns: Pace::default(),
            dir: dir.map(Path::to_path_buf),
            told: RwLock::new(Health {
                trouble: None,
                maintenance: maintenance.clone(),
            }),
            maintenance: Mutex::new(maintenance),
            last: Mutex::default(),
        }
    }

    /// What those who use the relay have to know.
    pub fn told(&self) -> Health {
        self.told.read().clone()
    }

    /// Whether people wait longer than they should.
    pub fn is_slow(&self) -> bool {
        self.told.read().trouble == Some(Trouble::Slow)
    }

    /// The disk of the data folder, as of the last look.
    pub fn disk(&self) -> Option<Share> {
        self.last.lock().0.disk
    }
}

/// Tell the clients what changed for them.
fn tell(shared: &Shared, now: u64) {
    let watch = &shared.health;
    let trouble = {
        let last = watch.last.lock();
        last.1.iter().find_map(|(p, _)| p.told())
    };
    let maintenance = {
        let mut planned = watch.maintenance.lock();
        planned.take_if(|m| m.end <= now);
        planned.clone()
    };
    let health = Health {
        trouble,
        maintenance,
    };
    let old = std::mem::replace(&mut *watch.told.write(), health.clone());
    if old != health {
        shared.sessions.tell_health(&health);
    }
}

/// Announce that the relay will stop, or with `None` that it will not, or no
/// longer.
pub(crate) fn announce(shared: &Shared, planned: Option<Maintenance>) -> std::io::Result<()> {
    if let Some(dir) = &shared.health.dir {
        match &planned {
            Some(m) => replace(dir, ANNOUNCED, &serde_json::to_vec(m)?)?,
            None => match std::fs::remove_file(dir.join(ANNOUNCED)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            },
        }
    }
    *shared.health.maintenance.lock() = planned;
    tell(shared, now_millis());
    Ok(())
}

/// How the relay does, for its operator.
pub(crate) fn status(shared: &Shared) -> Status {
    let config = shared.config.read().clone();
    let (messages_waiting, queued) = shared.store.queued();
    let (files_stored, stored) = shared.blobs.stored();
    let (calls, in_calls) = shared.rooms.counts();
    let (relays, reached) = shared.cluster.counts();
    let last = shared.health.last.lock();
    Status {
        version: env!("CARGO_PKG_VERSION").into(),
        name: config.name,
        uptime: shared.started.elapsed().as_secs(),
        connections: Share {
            used: shared.conns.len() as u64,
            max: config.connections.max as u64,
        },
        messages: Share {
            used: queued,
            max: config.messages.storage,
        },
        messages_waiting,
        files: Share {
            used: stored,
            max: config.files.storage,
        },
        files_stored,
        calls: calls as u64,
        in_calls: in_calls as u64,
        disk: last.0.disk,
        processor: last.0.processor,
        memory: memory(),
        relays: Share {
            used: reached as u64,
            max: relays as u64,
        },
        maintenance: shared.health.told.read().maintenance.clone(),
        problems: last.1.iter().map(|(_, says)| says.clone()).collect(),
    }
}

/// The disk `dir` is on.
fn disk(dir: &Path) -> Option<Share> {
    #[cfg(not(unix))]
    let (_, measured) = (dir, None);
    #[cfg(unix)]
    let measured = rustix::fs::statvfs(dir).ok().map(|s| {
        // without what is set aside for the administrator, who has the rest
        let free = s.f_bavail * s.f_frsize;
        let used = s.f_blocks.saturating_sub(s.f_bfree) * s.f_frsize;
        let max = used + free;
        Share { used, max }
    });
    measured
}

/// The time of processors that this process took so far, in hundredths of a
/// second (Linux).
fn processor_time() -> Option<u64> {
    taken(&std::fs::read_to_string("/proc/self/stat").ok()?)
}

fn taken(stat: &str) -> Option<u64> {
    // the name of the program may hold anything
    let (_, fields) = stat.rsplit_once(") ")?;
    let mut fields = fields.split(' ').skip(11);
    let mut next = || fields.next()?.parse::<u64>().ok();
    Some(next()? + next()?)
}

/// How busy the processors were.
struct Processor {
    at: Instant,
    taken: Option<u64>,
}

impl Processor {
    fn busy(&mut self, now: Instant, taken: Option<u64>) -> Option<u64> {
        let hundredths = now.duration_since(self.at).as_millis() as u64 / 10;
        let before = std::mem::replace(self, Self { at: now, taken }).taken;
        let all = std::thread::available_parallelism().map_or(1, |n| n.get() as u64) * hundredths;
        ((taken? - before?) * 100).checked_div(all)
    }
}

/// Ask for a turn again and again: it comes late when the relay has more to do
/// than it can.
pub(crate) async fn take_turns(shared: Arc<Shared>) {
    loop {
        let asked = Instant::now();
        tokio::time::sleep(TURN).await;
        shared.health.turns.note(is_late_turn(asked.elapsed()));
    }
}

fn is_late_turn(took: Duration) -> bool {
    took >= TURN + LATE_TURN
}

async fn look(shared: &Arc<Shared>, processor: &mut Processor) -> Facts {
    let now = status(shared);
    let disk = match shared.health.dir.clone() {
        // it may be slow, or on the network
        Some(dir) => tokio::task::spawn_blocking(move || disk(&dir)).await,
        None => Ok(None),
    };
    let bucket = shared.blobs.bucket.as_ref();
    Facts {
        now: now_millis(),
        connections: now.connections,
        messages: now.messages,
        files: now.files,
        open_files: open_files(),
        disk: disk.ok().flatten(),
        memory: memory_left(),
        processor: processor.busy(Instant::now(), processor_time()),
        disk_fails: shared.store.failing(),
        requests: shared.health.requests.take(),
        writes: shared.store.writes().take(),
        turns: shared.health.turns.take(),
        listeners: shared.rooms.listeners(),
        files_refused: shared.blobs.refused.swap(0, Relaxed),
        bucket: bucket.map(|b| b.asked.take()).unwrap_or_default(),
        expires: shared.certs.expires(),
        relays: now.relays,
    }
}

/// Whether the settings allow more than the disk can hold.
fn promises_too_much(f: &Facts) -> Option<String> {
    let disk = f.disk?;
    let allowed = f.messages.max.saturating_add(f.files.max);
    let room = disk.left() + f.messages.used + f.files.used;
    (allowed > room).then(|| {
        format!(
            "messages.storage and files.storage allow {} together, but the disk has room for {}: \
             files will go early, or be refused. Lower files.storage, or take a larger disk",
            size(allowed),
            size(room)
        )
    })
}

/// Look at the relay as long as it runs.
pub(crate) async fn watch(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(LOOK);
    let mut alarms = Alarms::default();
    let mut processor = Processor {
        at: Instant::now(),
        taken: processor_time(),
    };
    let mut looks = 0u64;
    loop {
        tick.tick().await;
        looks += 1;
        let facts = look(&shared, &mut processor).await;
        shared.blobs.fit(facts.disk);
        if looks == 1
            && let Some(says) = promises_too_much(&facts)
        {
            tracing::warn!("{says}");
        }
        let changed = alarms.look(&facts);
        {
            let problems = alarms.on().map(|p| (p, p.says(&facts))).collect();
            *shared.health.last.lock() = (facts.clone(), problems);
        }
        for p in changed {
            if alarms.on().any(|on| on == p) {
                let says = p.says(&facts);
                tracing::warn!("{says}");
                alerts::tell(&shared, says);
            } else {
                tracing::info!("{}", p.over());
                alerts::tell(&shared, format!("✓ {}", p.over()));
            }
        }
        tell(&shared, facts.now);
        if looks.is_multiple_of(STATUS) {
            let s = status(&shared);
            tracing::info!(
                connections = s.connections.used,
                calls = s.calls,
                in_calls = s.in_calls,
                queued_messages = s.messages_waiting,
                queued_bytes = s.messages.used,
                files = s.files_stored,
                files_bytes = s.files.used,
                disk_left = s.disk.map(Share::left),
                processor = s.processor,
                "status"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::tests::relays;
    use crate::sessions::tests::session;
    use hearth_proto::ServerMsg;

    fn share(used: u64, max: u64) -> Share {
        Share { used, max }
    }

    fn late(late: u64, all: u64) -> Late {
        Late { late, all }
    }

    /// A relay with nothing to say of.
    fn well() -> Facts {
        Facts {
            now: 10_000,
            connections: share(1, 100),
            messages: share(0, 1000),
            files: share(0, 1000),
            open_files: Some(share(10, 1000)),
            disk: Some(share(1 << 30, 100 << 30)),
            memory: Some(share(1 << 30, 8 << 30)),
            processor: Some(1),
            relays: share(1, 1),
            ..Default::default()
        }
    }

    #[test]
    fn one_in_ten_is_often() {
        for (facts, often) in [
            (late(2, 2), false),
            (late(3, 30), true),
            (late(3, 31), false),
            (late(0, 0), false),
        ] {
            assert_eq!(facts.often(), often, "{facts:?}");
        }
        let pace = Pace::default();
        pace.request(LATE);
        pace.request(LATE.mul_f32(0.9));
        pace.disk(LATE_DISK);
        pace.disk(LATE_DISK.mul_f32(0.9));
        assert_eq!(pace.take(), late(2, 4));
        assert_eq!(pace.take(), late(0, 0), "since the last time");
    }

    #[test]
    fn what_takes_long_is_late() {
        let (requests, disk) = (Pace::default(), Pace::default());
        for ms in [499, 500, 999, 1000] {
            requests.request(Duration::from_millis(ms));
            disk.disk(Duration::from_millis(ms));
        }
        assert_eq!((requests.take(), disk.take()), (late(1, 4), late(3, 4)));
        assert_eq!(disk.take(), late(0, 0), "counted once");
    }

    #[test]
    fn a_share_is_over_so_many_percent() {
        assert!(share(90, 100).is_over(90) && !share(89, 100).is_over(90));
        assert!(!share(0, 0).is_over(90), "nothing allowed or used");
        assert!(!share(1 << 40, u64::MAX).is_over(90), "without a limit");
        assert_eq!((share(3, 10).left(), share(11, 10).left()), (7, 0));
        assert_eq!(reserve(10 << 30), 1 << 30);
        assert_eq!(reserve(1 << 40), 2 << 30);
    }

    #[test]
    fn an_alarm_goes_off_once_until_it_is_over() {
        let mut alarm = Alarm::default();
        let uses = [89, 90, 95, 85, 80, 90, 79, 89, 90];
        let changed = uses.map(|used| {
            let connections = share(used, 100);
            let facts = Facts {
                connections,
                ..well()
            };
            alarm.look(&Problem::Connections.signs(&facts))
        });
        let expected = [false, true, false, false, false, false, true, false, true];
        assert_eq!(changed, expected);
    }

    #[test]
    fn what_passes_is_not_told() {
        let mut alarm = Alarm::default();
        let slow = Facts {
            requests: late(5, 5),
            ..well()
        };
        let mut look = |facts: &Facts| alarm.look(&Problem::Slow.signs(facts));
        assert_eq!([look(&slow), look(&well()), look(&slow)], [false; 3]);
        assert!(look(&slow), "twice in a row");
        for _ in 0..7 {
            assert!(!look(&well()));
        }
        assert!(!look(&slow));
        let over: Vec<bool> = (0..8).map(|_| look(&well())).collect();
        assert_eq!(over.iter().position(|o| *o), Some(7), "two minutes");
    }

    /// Each problem: what shows it, what nearly does, and a part of what is
    /// said of it.
    #[test]
    fn each_problem_shows() {
        use Problem::*;
        const GIB: u64 = 1 << 30;
        let with = |change: &dyn Fn(&mut Facts)| {
            let mut facts = well();
            change(&mut facts);
            facts
        };
        type Change = fn(&mut Facts);
        let cases: [(Problem, Change, Change, &str); 14] = [
            (DiskFails, |f| f.disk_fails = true, |_| {}, "refuses what"),
            (
                MessagesFull,
                |f| f.messages.used = 980,
                |f| f.messages.used = 979,
                "is full (980 B of 1000 B)",
            ),
            (FilesFull, |f| f.files_refused = 1, |_| {}, "keep_at_least"),
            (
                Slow,
                |f| f.turns = late(6, 60),
                |f| f.turns = late(5, 60),
                "see what else",
            ),
            (
                Network,
                |f| f.listeners = late(3, 6),
                |f| f.listeners = late(3, 7),
                "to 3 of the 6 people",
            ),
            (
                Disk,
                |f| f.disk = Some(share(98 * GIB + 1, 100 * GIB)),
                |f| f.disk = Some(share(98 * GIB, 100 * GIB)),
                "2.0 GiB left of 100.0 GiB",
            ),
            (
                Memory,
                |f| f.memory = Some(share(95, 100)),
                |f| f.memory = Some(share(94, 100)),
                "5 B left",
            ),
            (
                Connections,
                |f| f.connections.used = 90,
                |f| f.connections.used = 89,
                "(90 of 100)",
            ),
            (
                OpenFiles,
                |f| f.open_files = Some(share(900, 1000)),
                |f| f.open_files = None,
                "(900 of 1000)",
            ),
            (
                Messages,
                |f| f.messages.used = 900,
                |f| f.messages.used = 899,
                "messages.storage (900 B of",
            ),
            (
                Files,
                |f| f.files.used = 900,
                |f| f.files.used = 899,
                "files.storage (900 B of",
            ),
            (
                Bucket,
                |f| f.bucket = late(3, 99),
                |f| f.bucket = late(2, 2),
                "bucket",
            ),
            (
                Certificate,
                |f| f.expires = Some(172_809),
                |f| f.expires = Some(172_810),
                "renewed?",
            ),
            (
                Relays,
                |f| f.relays = share(2, 3),
                |f| f.relays = share(3, 3),
                "only 2 of the 3",
            ),
        ];
        assert_eq!(cases.map(|c| c.0), Problem::ALL);
        for (problem, shows, nearly, says) in cases {
            let (bad, nearly) = (with(&shows), with(&nearly));
            assert!(problem.signs(&bad).shows, "{problem:?}");
            assert!(!problem.signs(&bad).gone, "{problem:?}");
            assert!(!problem.signs(&nearly).shows, "{problem:?}");
            assert!(problem.signs(&well()).gone, "{problem:?}");
            let text = problem.says(&bad);
            assert!(text.contains(says), "{text}");
            let (mut alarms, mut looks) = (Alarms::default(), 0);
            while alarms.look(&bad).iter().all(|p| *p != problem) {
                looks += 1;
                assert!(looks < 20, "{problem:?} is never told");
            }
            assert!(alarms.on().any(|p| p == problem));
            looks = 0;
            while alarms.on().next().is_some() {
                alarms.look(&well());
                looks += 1;
                assert!(looks <= 40, "{problem:?} never ends");
            }
        }
        // a little room is not enough to say that there is some again
        let signs = |more| {
            let used = 97 * GIB + GIB / 2 + more;
            Disk.signs(&with(&|f| f.disk = Some(share(used, 100 * GIB))))
        };
        assert!(!signs(1).shows && !signs(1).gone);
        assert!(signs(0).gone);
        let ends: std::collections::HashSet<_> = Problem::ALL.map(Problem::over).into();
        assert_eq!(ends.len(), Problem::ALL.len(), "each has its own");
    }

    #[test]
    fn the_reason_of_slowness_is_looked_for() {
        let says = |writes, processor| {
            let facts = Facts {
                writes,
                processor: Some(processor),
                ..well()
            };
            Problem::Slow.says(&facts)
        };
        assert!(says(late(3, 3), 99).contains("disk is slow"));
        assert!(says(late(0, 3), 80).contains("processor"));
        assert!(says(late(0, 3), 79).contains("this machine does"));
    }

    #[test]
    fn people_hear_of_what_changes_something_for_them() {
        let told = Problem::ALL.map(Problem::told);
        let told: Vec<_> = told.into_iter().flatten().collect();
        use Trouble::*;
        assert_eq!(told, [NotStoring, MessagesFull, FilesFull, Slow, Slow]);
    }

    #[test]
    fn settings_that_the_disk_cannot_hold_are_told() {
        let facts = |used| Facts {
            messages: share(100, 1000),
            files: share(200, 2000),
            disk: Some(share(used, 5000)),
            ..well()
        };
        assert_eq!(promises_too_much(&facts(2300)), None, "2,700 and 300");
        let says = promises_too_much(&facts(2301)).unwrap();
        assert!(says.contains("allow 2.9 KiB together"), "{says}");
        let disk = None;
        assert_eq!(promises_too_much(&Facts { disk, ..facts(0) }), None);
    }

    #[test]
    fn the_processor_is_measured_over_all_its_cores() {
        // in the 14th and the 15th field, the name being the second
        let stat = "42 (a b) c) S 1 2 3 4 5 6 7 8 9 10 200 50 0 0";
        assert_eq!(taken(stat), Some(250));
        assert_eq!(taken("nonsense"), None);
        let at = Instant::now();
        let mut p = Processor {
            at,
            taken: Some(1000),
        };
        let cores = std::thread::available_parallelism().unwrap().get() as u64;
        let second = at + Duration::from_secs(1);
        assert_eq!(p.busy(second, Some(1000 + 50 * cores)), Some(50));
        assert_eq!(p.busy(second, Some(9999)), None, "no time went by");
        assert_eq!(p.busy(second + TURN, None), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_disk_is_measured() {
        let d = disk(&std::env::temp_dir()).unwrap();
        assert!(d.max > d.used && d.used > 0, "{d:?}");
        // others write on it meanwhile
        let s = rustix::fs::statvfs(std::env::temp_dir()).unwrap();
        let left = s.f_bavail * s.f_frsize;
        assert!(left.abs_diff(d.left()) < left / 2, "{left} {d:?}");
        let used = (s.f_blocks - s.f_bfree) * s.f_frsize;
        assert!(used.abs_diff(d.used) < used / 2, "{used} {d:?}");
        assert_eq!(disk(Path::new("/nowhere")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_time_of_processors_goes_up() {
        let (start, from) = (Instant::now(), processor_time().unwrap());
        while processor_time().unwrap() < from + 5 {
            assert!(start.elapsed() < Duration::from_secs(20));
        }
    }

    #[test]
    fn a_turn_is_late_from_350_ms_on() {
        let late = [349, 350, 351].map(|ms| is_late_turn(Duration::from_millis(ms)));
        assert_eq!(late, [false, true, true]);
    }

    #[tokio::test]
    async fn a_relay_that_runs_takes_turns() {
        let all = relays(1).await;
        let start = Instant::now();
        while all[0].shared.health.turns.all.load(Relaxed) == 0 {
            assert!(start.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn clients_hear_of_a_change_once() {
        let all = relays(1).await;
        let shared = &all[0].shared;
        // its own look comes first, and the next one in 15 s
        let start = Instant::now();
        while shared.health.last.lock().0.now == 0 {
            assert!(start.elapsed() < Duration::from_secs(10), "it never looks");
            tokio::task::yield_now().await;
        }
        shared.health.last.lock().0.disk = Some(share(1, 2));
        assert_eq!(shared.health.disk(), Some(share(1, 2)));
        let (s, mut rx) = session(10, false);
        shared.sessions.open(&s);
        tell(shared, 0);
        assert!(rx.try_recv().is_err(), "not welcomed yet, and all is well");
        s.catch_up(vec![]).await.unwrap();
        let set = |problem| {
            let problems = Vec::from([(Problem::Files, String::new()), (problem, String::new())]);
            shared.health.last.lock().1 = problems;
            tell(shared, 50);
        };
        let trouble = |trouble| {
            ServerMsg::Health(Health {
                trouble,
                maintenance: None,
            })
        };
        set(Problem::Network);
        assert!(shared.health.is_slow());
        assert_eq!(rx.try_recv(), Ok(trouble(Some(Trouble::Slow))));
        set(Problem::Slow);
        assert!(rx.try_recv().is_err(), "the same for them");
        set(Problem::Disk);
        assert_eq!(rx.try_recv(), Ok(trouble(None)));
        assert!(!shared.health.is_slow());

        let now = now_millis();
        let planned = Maintenance {
            start: now,
            end: now + 60_000,
            note: "x".into(),
        };
        announce(shared, Some(planned.clone())).unwrap();
        let told = Health {
            trouble: None,
            maintenance: Some(planned.clone()),
        };
        assert_eq!(rx.try_recv(), Ok(ServerMsg::Health(told.clone())));
        assert_eq!(shared.health.told(), told);
        tell(shared, planned.end - 1);
        assert!(rx.try_recv().is_err());
        tell(shared, planned.end);
        assert_eq!(rx.try_recv(), Ok(trouble(None)), "it is over by itself");
    }
}
