//! The backup of each day (desktop): one file with all the relays, in the
//! folder or the online storage that the user chose, in the place of the one
//! before.

use crate::background;
use crate::clouds::{self, Service};
use clos_client::{BackupPlace, Command, ProxySettings, join_backups, now_millis, write_backup};
use gpui::*;
use gpui_component::{WindowExt, notification::Notification};
use rust_i18n::t;
use std::path::PathBuf;
use std::time::Duration;

/// How often to see whether one is due: a timer stops while the computer
/// sleeps.
const TICK: Duration = Duration::from_secs(600);
/// The app has other things to do as it starts.
const FIRST: Duration = Duration::from_secs(30);
/// A client that has not given its part by then never will.
const ROUND_MS: u64 = 5 * 60 * 1000;
/// Before trying again after an error.
const AGAIN_MS: u64 = 3600 * 1000;

#[derive(Default)]
struct Daily {
    round: Option<Round>,
    /// Why the last one could not be made, and when that was.
    trouble: Option<(SharedString, u64)>,
    /// The user has just asked for them: tell how the first one goes.
    tells: bool,
}

impl Global for Daily {}

/// The folders that a service keeps online ([`clouds`]), once looked for.
#[derive(Default)]
struct Clouds(Vec<(Service, PathBuf)>);

impl Global for Clouds {}

/// Those where the backup of each day can go.
pub(crate) fn clouds(cx: &App) -> &[(Service, PathBuf)] {
    cx.try_global::<Clouds>().map_or(&[], |c| &c.0)
}

/// A backup being made: what each profile gives to it, as it comes.
struct Round {
    since: u64,
    place: BackupPlace,
    /// To reach a storage service.
    proxy: ProxySettings,
    parts: Vec<(String, Option<Vec<u8>>)>,
}

impl Round {
    /// Take the part of a profile. All of them, once they are there.
    fn take(&mut self, profile: &str, part: Vec<u8>) -> Option<Vec<Vec<u8>>> {
        let (_, place) = self.parts.iter_mut().find(|(p, _)| p == profile)?;
        *place = Some(part);
        let whole = self.parts.iter().all(|(_, part)| part.is_some());
        whole.then(|| self.parts.drain(..).filter_map(|(_, part)| part).collect())
    }
}

pub(crate) fn follow(cx: &mut App) {
    cx.set_global(Daily::default());
    // a disk of the network may be slow to answer
    let found = cx.background_spawn(async { clouds::found() });
    cx.spawn(async move |cx| {
        let found = found.await;
        cx.update(|cx| {
            cx.set_global(Clouds(found));
            cx.refresh_windows();
        });
    })
    .detach();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(FIRST).await;
        loop {
            cx.update(look);
            cx.background_executor().timer(TICK).await;
        }
    })
    .detach();
}

/// Why there was none lately.
pub(crate) fn trouble(cx: &App) -> Option<SharedString> {
    let daily = cx.try_global::<Daily>()?;
    daily.trouble.as_ref().map(|(why, _)| why.clone())
}

/// The user has just chosen to have them: make the first one, and say how it
/// went.
pub(crate) fn begin(cx: &mut App) {
    let daily = cx.global_mut::<Daily>();
    *daily = Daily {
        tells: true,
        ..Daily::default()
    };
    // once this click is over: `look` reads the app
    cx.spawn(async move |cx| cx.update(look)).detach();
}

/// Make the one of the day, if it is time.
fn look(cx: &mut App) {
    let now = now_millis();
    let clients = background::clients(cx);
    let Some((_, first)) = clients.iter().find_map(|(p, c)| Some((p, c.as_ref()?))) else {
        return;
    };
    let backups = first.together().backups().unwrap_or_default();
    let proxy = first.together().settings().map(|s| s.proxy);
    let Some(due) = backups.due(now) else {
        return;
    };
    let daily = cx.global::<Daily>();
    let recent = |since: u64, for_ms| now.abs_diff(since) < for_ms;
    let busy = daily
        .round
        .as_ref()
        .is_some_and(|r| recent(r.since, ROUND_MS))
        || (daily.trouble.as_ref()).is_some_and(|(_, at)| recent(*at, AGAIN_MS));
    // it would hold back what goes on in a call
    if busy || background::calling(cx).is_some() {
        return;
    }
    let mut open = Vec::new();
    for (profile, client) in clients {
        // without one of them, it would take the place of a better one
        let Some(client) = client else {
            let why = t!("One of your relays is not open.");
            return failed(why.into(), cx);
        };
        open.push((profile, client));
    }
    let parts = open.iter().map(|(p, _)| (p.clone(), None)).collect();
    cx.global_mut::<Daily>().round = Some(Round {
        since: now,
        place: due.place.clone(),
        proxy: proxy.unwrap_or_default(),
        parts,
    });
    for (_, client) in open {
        client.send_alone(Command::BackUpDaily);
    }
}

/// What a profile gives to it.
pub(crate) fn part(profile: &str, part: Option<Vec<u8>>, cx: &mut App) {
    let Some(round) = &mut cx.global_mut::<Daily>().round else {
        return;
    };
    let Some(part) = part else {
        return failed(t!("A profile could not be read.").into(), cx);
    };
    let Some(parts) = round.take(profile, part) else {
        return;
    };
    let (place, proxy) = (round.place.clone(), round.proxy.clone());
    let written = cx.background_spawn(async move {
        let whole = join_backups(parts);
        match place {
            BackupPlace::File(file) => write_backup(&file, &whole).map_err(|e| e.to_string()),
            BackupPlace::Bucket(bucket) => {
                let put = bucket.put(&whole, &proxy);
                put.map_err(|e| crate::i18n::say(&e).to_string())
            }
        }
    });
    cx.spawn(async move |cx| {
        let written = written.await;
        cx.update(|cx| match written {
            Ok(()) => done(cx),
            Err(e) => failed(e.into(), cx),
        });
    })
    .detach();
}

fn done(cx: &mut App) {
    tracing::info!("backup of the day made");
    let daily = cx.global_mut::<Daily>();
    (daily.round, daily.trouble) = (None, None);
    let tells = std::mem::take(&mut daily.tells);
    let client = background::clients(cx).into_iter().find_map(|(_, c)| c);
    if let Some(client) = client
        && let Some(mut backups) = client.together().backups()
    {
        backups.made_daily(now_millis());
        client.send(Command::SetBackups(backups));
    }
    let text = t!("Backup made. The next ones come by themselves, each day.");
    show(tells.then(|| Notification::success(text)), cx);
}

fn failed(why: SharedString, cx: &mut App) {
    tracing::warn!("no backup today: {why}");
    let daily = cx.global_mut::<Daily>();
    daily.round = None;
    daily.trouble = Some((why.clone(), now_millis()));
    let tells = std::mem::take(&mut daily.tells);
    let text = t!("Could not back up: %{error}", error = why);
    show(tells.then(|| Notification::error(text)), cx);
}

/// The settings show how it goes, and so may the list of conversations.
fn show(said: Option<Notification>, cx: &mut App) {
    if let Some(said) = said
        && let Some(window) = background::in_window(cx)
    {
        let _ = window.update(cx, |_, window, cx| window.push_notification(said, cx));
    }
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::Round;
    use clos_client::BackupPlace;

    #[test]
    fn a_backup_is_written_once_all_the_profiles_gave_their_part() {
        let parts = ["", "b"].map(|p| (p.to_string(), None)).to_vec();
        let mut round = Round {
            since: 0,
            place: BackupPlace::File("f".into()),
            proxy: Default::default(),
            parts,
        };
        assert_eq!(round.take("b", vec![2]), None);
        assert_eq!(round.take("gone", vec![9]), None);
        assert_eq!(round.take("b", vec![3]), None, "again");
        let whole = Some(vec![vec![1], vec![3]]);
        assert_eq!(round.take("", vec![1]), whole, "in their order");
        assert_eq!(round.take("", vec![1]), None, "once");
    }
}
