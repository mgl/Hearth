//! Whether a client does what Clos's apps do (`connections.check_clients`).
//!
//! Nothing proves which program is at the other end of a connection: the code
//! is public, and whatever an app would answer, a modified one can answer too.
//! So a client is not asked what it is, and is held to what the apps do:
//!
//! - what none of them ever asks for is a fault, and a connection with too many
//!   is closed ([`Faults`]);
//! - requests that make the relay, or the others in a call, work more than
//!   their size says take more of the pace of requests ([`weight`]);
//! - the sound and the video that someone sends in a call have each a rate of
//!   their own ([`CallCheck`]).
//!
//! All of it is counted on the connection itself: no lock, and nothing that
//! would tell whose an anonymous connection is.

use crate::limits::TokenBucket;
use crate::telemetry::METRICS;
use anyhow::{Result, bail};
use clos_proto::ClientMsg;
use clos_proto::media::{MediaHeader, MediaKind};
use clos_proto::rate::TRANSPORT_OVERHEAD_BYTES;

/// Faults per second (at once) before the connection is closed. Some are
/// let go: a mistake of ours must not cut people off.
const FAULTS: (f64, f64) = (1.0 / 60.0, 10.0);
/// Bytes of voice per second (at once), headers included: more than twice the
/// most that an app sends, in a full call, and several seconds of it that
/// arrive together after a cut.
const VOICE: (f64, f64) = (40_000.0, 120_000.0);
/// The apps send a video faster than its rate, by as much, to catch up after a
/// large picture.
const CATCH_UP: f64 = 1.5;
/// Bytes per second for what members tell each other about their videos, which
/// is not part of the rate of these.
const ABOUT_VIDEOS: f64 = 30_000.0;

/// What no app of ours does, on one connection.
pub struct Faults {
    /// `None`: nobody counts.
    left: Option<TokenBucket>,
    too_many: bool,
}

impl Faults {
    pub fn new(check: bool) -> Self {
        Self {
            left: check.then(|| TokenBucket::new(FAULTS.0, FAULTS.1)),
            too_many: false,
        }
    }

    pub fn add(&mut self) {
        if let Some(left) = &mut self.left {
            self.too_many |= !left.take(1.0);
        }
    }

    /// An error once the connection is to be closed.
    pub fn check(&self) -> Result<()> {
        if self.too_many {
            METRICS.misbehaved.add(1, &[]);
            bail!("asked too often for what no Clos app asks for");
        }
        Ok(())
    }
}

/// How many ordinary requests `msg` counts for. The apps never come near the
/// limit with these, and who does is slowed down.
pub fn weight(msg: &ClientMsg) -> f64 {
    match msg {
        // a signature to check, and a write to the disk
        ClientMsg::PublishBundle { .. } => 100.0,
        // everyone in the call is told who is there
        ClientMsg::JoinRoom { .. } => 50.0,
        // everyone in the call may have to change their rate; the apps send
        // four a second at most, and the sizes of the videos twice
        ClientMsg::DownlinkBudget { .. } | ClientMsg::WatchVideos(_) | ClientMsg::VideoSizes(_) => {
            15.0
        }
        _ => 1.0,
    }
}

/// What a connection sends in calls.
pub struct CallCheck {
    faults: Faults,
    voice: TokenBucket,
    video: TokenBucket,
    /// What `video` is for, bits per second.
    video_bps: u32,
}

impl CallCheck {
    pub fn new(video_bps: u32) -> Self {
        Self {
            faults: Faults::new(true),
            voice: TokenBucket::new(VOICE.0, VOICE.1),
            video: TokenBucket::new(video_rate(video_bps), video_rate(video_bps)),
            video_bps,
        }
    }

    /// Why `packet` is not to be forwarded, if so; an error once the
    /// connection is to be closed. `video_bps`: the most that one may send.
    pub fn refuses(&mut self, packet: &[u8], video_bps: u32) -> Result<Option<&'static str>> {
        let Ok((header, ..)) = MediaHeader::parse(packet) else {
            self.faults.add();
            self.faults.check()?;
            return Ok(Some("malformed"));
        };
        if video_bps != self.video_bps {
            let rate = video_rate(video_bps);
            self.video.change(rate, rate);
            self.video_bps = video_bps;
        }
        let bytes = packet.len() as f64 + f64::from(TRANSPORT_OVERHEAD_BYTES);
        let fits = match header.kind {
            MediaKind::Voice => self.voice.take(bytes),
            MediaKind::Video | MediaKind::Sound | MediaKind::Control => self.video.take(bytes),
        };
        Ok((!fits).then_some("call_rate"))
    }
}

/// Bytes of a video of `bps` per second, and at once.
fn video_rate(bps: u32) -> f64 {
    f64::from(bps) / 8.0 * CATCH_UP + ABOUT_VIDEOS
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_proto::media::{HEADER_LEN, MAX_MEDIA_PACKET, MAX_PROOFS, PROOF_LEN};
    use clos_proto::rate::{MAX_BITRATE, MAX_VIDEO, MIN_VIDEO};
    use std::time::Duration;

    fn packet(kind: MediaKind, len: usize) -> Vec<u8> {
        let mut p = vec![0; len];
        p[0] = kind as u8;
        p
    }

    /// How many of `n` packets go through, one each `every`.
    async fn through(c: &mut CallCheck, p: &[u8], bps: u32, n: usize, every: Duration) -> usize {
        let mut passed = 0;
        for _ in 0..n {
            tokio::time::advance(every).await;
            passed += usize::from(c.refuses(p, bps).unwrap().is_none());
        }
        passed
    }

    #[tokio::test(start_paused = true)]
    async fn ten_faults_are_let_go_then_one_a_minute() {
        let mut f = Faults::new(true);
        for _ in 0..10 {
            f.add();
            assert!(f.check().is_ok());
        }
        tokio::time::advance(Duration::from_secs(61)).await;
        f.add();
        assert!(f.check().is_ok());
        f.add();
        assert!(f.check().is_err());
        tokio::time::advance(Duration::from_secs(3600)).await;
        assert!(f.check().is_err(), "it stays so");
    }

    #[test]
    fn nobody_counts_when_it_is_off() {
        let mut f = Faults::new(false);
        (0..1000).for_each(|_| f.add());
        assert!(f.check().is_ok());
    }

    #[test]
    fn what_costs_the_others_weighs_more() {
        let budget = ClientMsg::DownlinkBudget { bps: 1 };
        let join = ClientMsg::JoinRoom {
            room: [0; 16],
            member: [0; 32],
            seat: [0; 16],
        };
        let id = clos_crypto::identity::Identity::generate();
        let publish = ClientMsg::PublishBundle {
            key: Box::new(id.key().clone()),
            signed_prekey: Box::new(clos_crypto::x3dh::PrekeyStore::new(0).signed_prekey(&id)),
            pass: [0; 16],
            wake: None,
        };
        let weights = [
            weight(&ClientMsg::Ping { t: 0 }),
            weight(&budget),
            weight(&ClientMsg::WatchVideos(true)),
            weight(&ClientMsg::VideoSizes(vec![])),
            weight(&join),
            weight(&publish),
        ];
        assert_eq!(weights, [1.0, 15.0, 15.0, 15.0, 50.0, 100.0]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_best_voice_and_video_of_our_apps_go_through_for_as_long_as_they_last() {
        let mut c = CallCheck::new(MAX_VIDEO);
        // 20 ms of the best voice, in a full call
        let voice = MAX_BITRATE as usize / 8 / 50 + HEADER_LEN + 16 + MAX_PROOFS * PROOF_LEN;
        let voice = packet(MediaKind::Voice, voice);
        let tick = Duration::from_millis(20);
        assert_eq!(through(&mut c, &voice, MAX_VIDEO, 5000, tick).await, 5000);
        // ten seconds of it at once, after a cut: most of it
        let late = through(&mut c, &voice, MAX_VIDEO, 500, Duration::ZERO).await;
        assert!(late > 300, "{late}");
        // the fastest that an app sends a video of each rate
        for bps in [MAX_VIDEO, MIN_VIDEO] {
            let video = packet(MediaKind::Video, MAX_MEDIA_PACKET);
            let wire = (MAX_MEDIA_PACKET as u32 + TRANSPORT_OVERHEAD_BYTES) as f64;
            let each = Duration::from_secs_f64(wire / (f64::from(bps) / 8.0 * 1.5));
            assert_eq!(through(&mut c, &video, bps, 5000, each).await, 5000);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_flood_is_held_to_the_rate_of_what_it_says_it_is() {
        let ms = Duration::from_millis(1);
        for (kind, rate, burst) in [
            (MediaKind::Voice, 40_000, 120_000),
            (MediaKind::Video, 48_750, 48_750),
            (MediaKind::Sound, 48_750, 48_750),
            (MediaKind::Control, 48_750, 48_750),
        ] {
            let mut c = CallCheck::new(MIN_VIDEO);
            let passed = through(&mut c, &packet(kind, 942), MIN_VIDEO, 10_000, ms).await;
            // ten seconds of packets that take 1,000 bytes each
            let most = (rate * 10 + burst) / 1000;
            assert!((most - 2..=most).contains(&passed), "{kind:?}: {passed}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_flood_of_video_leaves_the_voice_alone_and_follows_the_settings() {
        let mut c = CallCheck::new(MIN_VIDEO);
        let video = packet(MediaKind::Video, 942);
        assert_eq!(
            through(&mut c, &video, MIN_VIDEO, 100, Duration::ZERO).await,
            48
        );
        assert_eq!(c.refuses(&video, MIN_VIDEO).unwrap(), Some("call_rate"));
        let voice = packet(MediaKind::Voice, 200);
        assert_eq!(c.refuses(&voice, MIN_VIDEO).unwrap(), None);
        // more is allowed, from now on
        assert_eq!(c.refuses(&video, MAX_VIDEO).unwrap(), Some("call_rate"));
        let ms = Duration::from_millis(1);
        assert_eq!(through(&mut c, &video, MAX_VIDEO, 2000, ms).await, 1560);
        // and less: what was left does not stay
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(
            through(&mut c, &video, MIN_VIDEO, 100, Duration::ZERO).await,
            48
        );
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_no_media_is_dropped_then_ends_the_connection() {
        let mut c = CallCheck::new(MAX_VIDEO);
        let junk = [
            vec![],
            vec![9; 100],
            packet(MediaKind::Voice, HEADER_LEN + 15),
        ];
        for p in junk.iter().cycle().take(10) {
            assert_eq!(c.refuses(p, MAX_VIDEO).unwrap(), Some("malformed"));
        }
        assert!(c.refuses(&junk[1], MAX_VIDEO).is_err());
    }
}
