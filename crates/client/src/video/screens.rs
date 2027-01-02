//! The screens and windows that can be shown, looked at again and again while
//! the user chooses: what opens or closes meanwhile, and a small picture of
//! each as it is now.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::Thread;
#[cfg(any(native_video, test))]
pub(crate) use watching::{EVERY, PREVIEW, watch};

/// Someone is choosing, until this is dropped.
#[derive(Default)]
pub struct Watch {
    over: Arc<AtomicBool>,
    /// Who looks, asleep between two looks.
    looking: Option<Thread>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        if let Some(looking) = &self.looking {
            looking.unpark();
        }
    }
}

/// Where a list of screens can be had: not in a page, which the browser asks.
#[cfg(any(native_video, test))]
mod watching {
    use super::super::Picture;
    use super::Watch;
    use crate::api::{Event, ScreenView};
    use std::collections::HashMap;
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    /// The largest small picture: what a card of the chooser shows, on a screen
    /// of twice as many dots.
    pub(crate) const PREVIEW: (u32, u32) = (480, 300);
    /// From the end of a look to the next one.
    pub(crate) const EVERY: Duration = Duration::from_secs(2);

    /// Looks on a thread, then again `every` so long after it is done, until
    /// the watch is dropped: `list` says what can be shown, `preview` takes
    /// the small picture of one.
    pub(crate) fn watch(
        events: async_channel::Sender<Event>,
        mut list: impl FnMut() -> Vec<ScreenView> + Send + 'static,
        mut preview: impl FnMut(&str) -> Option<Picture> + Send + 'static,
        every: Duration,
    ) -> Option<Watch> {
        let over = Arc::<AtomicBool>::default();
        let stop = over.clone();
        let run = move || {
            let mut seen = Seen::default();
            while seen.look(&stop, list(), &mut preview, |e| events.try_send(e).is_ok()) {
                // the end of the watch wakes it
                thread::park_timeout(every);
            }
        };
        let spawned = thread::Builder::new()
            .name("clos-screens".into())
            .spawn(run);
        match spawned {
            Ok(handle) => Some(Watch {
                over,
                looking: Some(handle.thread().clone()),
            }),
            Err(e) => {
                tracing::warn!("cannot list screens: {e}");
                None
            }
        }
    }

    /// What was told so far.
    #[derive(Default)]
    pub(crate) struct Seen {
        list: Option<Vec<ScreenView>>,
        /// Of each small picture, enough to know it from the next.
        pictures: HashMap<String, u64>,
    }

    impl Seen {
        /// Tells what changed: the list, then each small picture, which `preview`
        /// takes. `false` once `over`, or when nobody listens.
        pub(crate) fn look(
            &mut self,
            over: &AtomicBool,
            list: Vec<ScreenView>,
            mut preview: impl FnMut(&str) -> Option<Picture>,
            mut tell: impl FnMut(Event) -> bool,
        ) -> bool {
            let on = || !over.load(Ordering::Relaxed);
            if self.list.as_ref() != Some(&list) {
                self.pictures
                    .retain(|id, _| list.iter().any(|s| s.id == *id));
                self.list = Some(list.clone());
                if !on() || !tell(Event::Screens(list.clone())) {
                    return false;
                }
            }
            // a window put away keeps the picture it had
            for s in list.iter().filter(|s| !s.minimized) {
                if !on() {
                    return false;
                }
                let Some(picture) = preview(&s.id) else {
                    continue;
                };
                let mut hasher = DefaultHasher::new();
                (picture.width, picture.height, &picture.bgra).hash(&mut hasher);
                if self.pictures.insert(s.id.clone(), hasher.finish()) != Some(hasher.finish()) {
                    let id = s.id.clone();
                    if !on() || !tell(Event::ScreenPreview { id, picture }) {
                        return false;
                    }
                }
            }
            on()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Picture;
    use super::watching::Seen;
    use super::*;
    use crate::api::{Event, ScreenView};
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    fn view(id: &str, minimized: bool) -> ScreenView {
        ScreenView {
            id: id.into(),
            name: id.to_uppercase(),
            window: true,
            about: String::new(),
            minimized,
        }
    }

    fn picture(shade: u8) -> Picture {
        Picture {
            width: 2,
            height: 1,
            bgra: vec![shade; 8],
        }
    }

    /// What a look tells, as text, and whether to go on.
    fn look(seen: &mut Seen, list: &[ScreenView], shade: impl Fn(&str) -> Option<u8>) -> String {
        let over = AtomicBool::new(false);
        let mut told = Vec::new();
        let on = seen.look(
            &over,
            list.to_vec(),
            |id| shade(id).map(picture),
            |e| {
                told.push(match e {
                    Event::Screens(l) => {
                        let ids: Vec<_> = l.iter().map(|s| s.id.as_str()).collect();
                        format!("list {}", ids.join(" "))
                    }
                    Event::ScreenPreview { id, picture } => format!("{id}={}", picture.bgra[0]),
                    other => format!("{other:?}"),
                });
                true
            },
        );
        assert!(on);
        told.join(", ")
    }

    #[test]
    fn only_what_changed_is_told() {
        let mut seen = Seen::default();
        let both = [view("a", false), view("b", false)];
        assert_eq!(look(&mut seen, &both, |_| Some(1)), "list a b, a=1, b=1");
        assert_eq!(look(&mut seen, &both, |_| Some(1)), "");
        let b_moved = |id: &str| Some(if id == "b" { 2 } else { 1 });
        assert_eq!(look(&mut seen, &both, b_moved), "b=2");
        // one that has no picture now keeps the one it had
        assert_eq!(look(&mut seen, &both, |id| (id == "a").then_some(1)), "");
        assert_eq!(look(&mut seen, &both, b_moved), "");
        // the same pixels in another shape are another picture
        let over = AtomicBool::new(false);
        let wide = |_: &str| {
            Some(Picture {
                width: 1,
                height: 2,
                ..picture(1)
            })
        };
        let mut told = 0;
        assert!(seen.look(&over, both[..1].to_vec(), wide, |_| {
            told += 1;
            true
        }));
        assert_eq!(told, 2); // the list and the picture
    }

    #[test]
    fn a_window_that_comes_back_is_shown_again() {
        let mut seen = Seen::default();
        let (a, b) = (view("a", false), view("b", false));
        assert_eq!(
            look(&mut seen, &[a.clone(), b.clone()], |_| Some(1)),
            "list a b, a=1, b=1"
        );
        assert_eq!(
            look(&mut seen, std::slice::from_ref(&a), |_| Some(1)),
            "list a"
        );
        // the app forgot its picture with it
        assert_eq!(look(&mut seen, &[a, b], |_| Some(1)), "list a b, b=1");
    }

    #[test]
    fn a_window_put_away_is_not_asked_for_a_picture() {
        let mut seen = Seen::default();
        let list = [view("a", true), view("b", false)];
        let only_b = |id: &str| {
            assert_eq!(id, "b");
            Some(1)
        };
        assert_eq!(look(&mut seen, &list, only_b), "list a b, b=1");
        // an empty list is told too, once
        assert_eq!(look(&mut seen, &[], |_| None), "list ");
        assert_eq!(look(&mut seen, &[], |_| None), "");
    }

    #[test]
    fn it_stops_when_nobody_chooses_or_listens() {
        let list = vec![view("a", false), view("b", false)];
        let over = Arc::<AtomicBool>::default();
        let watch = Watch {
            over: over.clone(),
            looking: None,
        };
        assert!(Seen::default().look(&over, list.clone(), |_| Some(picture(1)), |_| true));
        // nobody listens: to the list, to a picture
        assert!(!Seen::default().look(&over, list.clone(), |_| Some(picture(1)), |_| false));
        let mut told = 0;
        let listens_once = |_| {
            told += 1;
            told < 2
        };
        assert!(!Seen::default().look(&over, list.clone(), |_| Some(picture(1)), listens_once));
        assert_eq!(told, 2);
        // the choice is made while the pictures are taken: no more is taken
        let mut seen = Seen::default();
        let mut taken = 0;
        let chosen = |_: &str| {
            taken += 1;
            over.store(true, Ordering::Relaxed);
            Some(picture(1))
        };
        let mut told = Vec::new();
        assert!(!seen.look(&over, list.clone(), chosen, |e| {
            told.push(e);
            true
        }));
        assert_eq!((taken, told.len()), (1, 1));
        // nor anything told once it is made
        assert!(!Seen::default().look(&over, list.clone(), |_| None, |_| panic!("told")));
        over.store(false, Ordering::Relaxed);
        drop(watch);
        assert!(over.load(Ordering::Relaxed));
        // a look that ends as the choice is made says so, even with nothing to tell
        assert!(!seen.look(&over, list, |_| panic!("asked"), |_| true));
    }

    #[test]
    fn it_looks_again_after_a_while_until_the_choice_is_made() {
        let (tx, events) = async_channel::unbounded();
        let looks = Arc::new(AtomicUsize::new(0));
        let counted = looks.clone();
        // the third look finds a window more
        let list = move || match counted.fetch_add(1, Ordering::Relaxed) {
            0 | 1 => vec![view("a", false)],
            _ => vec![view("a", false), view("b", false)],
        };
        let every = Duration::from_millis(20);
        let start = Instant::now();
        let watch = watch(tx, list, |_| Some(picture(1)), every).unwrap();
        let mut told = Vec::new();
        while told.len() < 4 {
            assert!(start.elapsed() < Duration::from_secs(30), "{told:?}");
            if let Ok(e) = events.try_recv() {
                told.push(match e {
                    Event::Screens(l) => format!("list {}", l.len()),
                    Event::ScreenPreview { id, .. } => id,
                    other => format!("{other:?}"),
                });
            }
        }
        assert_eq!(told, ["list 1", "a", "list 2", "b"]);
        drop(watch);
        // it is woken, and looks no more: nobody sends any longer
        while !events.is_closed() {
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(every);
        }
        let done = looks.load(Ordering::Relaxed);
        std::thread::sleep(every * 5);
        assert_eq!(looks.load(Ordering::Relaxed), done);
    }
}
