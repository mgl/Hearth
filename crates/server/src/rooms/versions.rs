//! Who gets which version of a voice or a video
//! ([`Version`](clos_proto::media::Version)). One member with a poor
//! connection does not lower what all the others get: the senders make a light
//! version for those like them.

use clos_proto::rate::TWO_VERSIONS_PCT;

/// What a member can take, and whether it gets the light version at present.
#[derive(Clone, Copy)]
pub(super) struct Takes {
    pub(super) bps: u32,
    pub(super) light: bool,
}

impl Takes {
    /// Who gets the light version needs some margin to leave it, so that
    /// nobody goes back and forth.
    fn sure(self) -> u32 {
        if self.light {
            self.bps / 5 * 4
        } else {
            self.bps
        }
    }

    /// Whether it gets the light version, given what [`split`] answered.
    pub(super) fn gets_light(self, from: Option<u32>) -> bool {
        from.is_some_and(|from| self.sure() < from)
    }
}

/// The rate from which members get the full version; `None` when one version
/// for all is as good. Both together take `most` at most.
///
/// Each version has the rate of the slowest member that gets it. Of all the
/// ways to share them out, it takes the one with the highest product of the
/// rates: to give someone twice as much is worth as much whatever they had.
pub(super) fn split(members: impl Iterator<Item = Takes>, most: u32) -> Option<u32> {
    let mut rates: Vec<u32> = members.map(|m| m.sure().clamp(1, most)).collect();
    rates.sort_unstable();
    let light = *rates.first()?;
    let rest = most - light;
    let worth = |full: u32| u64::from(full) * 100 >= u64::from(light) * u64::from(TWO_VERSIONS_PCT);
    let gain =
        |k: usize, full: u32| (rates.len() - k) as f64 * (f64::from(full) / f64::from(light)).ln();
    (1..rates.len())
        .filter(|&k| rates[k] > rates[k - 1])
        .map(|k| (k, rates[k].min(rest)))
        .filter(|&(_, full)| worth(full))
        .max_by(|a, b| gain(a.0, a.1).total_cmp(&gain(b.0, b.1)))
        .map(|(k, _)| rates[k])
}

/// What each video gets of `total`, b/s, when none takes more than it is
/// worth (`wishes`): what the small ones leave goes to the others, in equal
/// parts.
pub(super) fn share(total: u64, wishes: &[u32]) -> Vec<u32> {
    let mut order: Vec<usize> = (0..wishes.len()).collect();
    order.sort_unstable_by_key(|&i| wishes[i]);
    let mut gets = vec![0; wishes.len()];
    let mut left = total;
    for (done, i) in order.into_iter().enumerate() {
        let part = left / (wishes.len() - done) as u64;
        gets[i] = u64::from(wishes[i]).min(part) as u32;
        left -= u64::from(gets[i]);
    }
    gets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_small_videos_leave_goes_to_the_large_ones() {
        assert_eq!(share(900, &[]), [0u32; 0]);
        assert_eq!(share(900, &[5_000]), [900]);
        assert_eq!(share(900, &[5_000, 5_000, 5_000]), [300, 300, 300]);
        // in the order they came
        assert_eq!(share(900, &[5_000, 100, 200]), [600, 100, 200]);
        assert_eq!(share(900, &[100, 5_000, 5_000]), [100, 400, 400]);
        // none has more than it is worth
        assert_eq!(share(900, &[100, 200]), [100, 200]);
        assert_eq!(
            share(u64::from(u32::MAX) * 3, &[u32::MAX, 7]),
            [u32::MAX, 7]
        );
        assert_eq!(share(0, &[100, 200]), [0, 0]);
    }

    fn full(rates: &[u32]) -> Option<u32> {
        let bps = |&bps| Takes { bps, light: false };
        split(rates.iter().map(bps), 4_000)
    }

    #[test]
    fn one_version_is_enough_for_members_alike() {
        assert_eq!(full(&[]), None);
        assert_eq!(full(&[500]), None);
        assert_eq!(full(&[500, 500, 500]), None);
        assert_eq!(full(&[500, 749]), None);
        assert_eq!(full(&[500, 750]), Some(750));
        // who is at zero is no reason to divide by it
        assert_eq!(full(&[0, 0]), None);
        assert_eq!(full(&[0, 9]), Some(9));
    }

    #[test]
    fn the_slow_ones_hold_back_nobody_else() {
        assert_eq!(full(&[2_000, 100, 2_000]), Some(2_000));
        assert_eq!(full(&[100, 120, 2_000, 2_000]), Some(2_000));
        // nor does someone in between fall to the rate of the slowest for a
        // small gain of the others
        assert_eq!(full(&[100, 1_500, 3_000]), Some(1_500));
        // but one does for many
        assert_eq!(full(&[100, 200, 3_000, 3_000, 3_000]), Some(3_000));
        // what counts is how many times more each one gets
        assert_eq!(full(&[10, 150, 1_000]), Some(150));
        assert_eq!(full(&[10, 10, 40, 40, 330]), Some(40));
    }

    #[test]
    fn both_versions_have_to_fit() {
        // 1 600 and the 2 400 left
        assert_eq!(full(&[1_600, 4_000]), Some(4_000));
        assert_eq!(full(&[1_601, 4_000]), None);
        assert_eq!(full(&[9_000, 9_000]), None, "more than the most");
        assert_eq!(full(&[1_000, 9_000]), Some(4_000));
    }

    #[test]
    fn leaving_the_light_version_takes_a_margin() {
        let takes = |bps, light| Takes { bps, light };
        let gets = |bps, light| {
            let other = takes(900, false);
            let one = takes(bps, light);
            one.gets_light(split([one, other].into_iter(), 4_000))
        };
        assert!(gets(600, false) && !gets(601, false));
        assert!(gets(750, true) && !gets(755, true));
        assert!(!takes(1, true).gets_light(None));
        assert!(!takes(900, false).gets_light(Some(900)));
    }
}
