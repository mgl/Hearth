//! Which packets of a call came already, so that each is taken once.
//!
//! Proved in Lean, from this code: see `formal/README.md`.

/// Sliding replay window over the last `size` packets: a ring of bits.
pub(crate) struct ReplayWindow {
    top: Option<u64>,
    bits: Box<[u64]>,
}

impl ReplayWindow {
    /// `size` is a multiple of 64.
    pub fn new(size: u64) -> Self {
        Self {
            top: None,
            bits: vec![0; (size / 64) as usize].into(),
        }
    }
    fn size(&self) -> u64 {
        self.bits.len() as u64 * 64
    }
    fn bit(&self, c: u64) -> (usize, u64) {
        let at = c % self.size();
        ((at / 64) as usize, 1 << (at % 64))
    }
    pub fn check(&self, c: u64) -> bool {
        let (word, bit) = self.bit(c);
        match self.top {
            None => true,
            Some(t) if c > t => true,
            Some(t) => t - c < self.size() && self.bits[word] & bit == 0,
        }
    }
    pub fn mark(&mut self, c: u64) {
        if let Some(t) = self.top.filter(|t| c > *t) {
            if c - t >= self.size() {
                self.bits.fill(0);
            } else {
                for skipped in t + 1..c {
                    let (word, bit) = self.bit(skipped);
                    self.bits[word] &= !bit;
                }
            }
        }
        self.top = self.top.max(Some(c));
        let (word, bit) = self.bit(c);
        self.bits[word] |= bit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_replay_window_remembers_exactly_what_came() {
        let mut w = ReplayWindow::new(128);
        let mut seen = std::collections::HashSet::new();
        let (mut top, mut noise) = (0u64, 1u32);
        for _ in 0..5_000 {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            // up to 140 behind the last one, or a little ahead of it
            let c = (top + u64::from(noise % 150)).saturating_sub(140);
            let new = top.saturating_sub(c) < 128 && !seen.contains(&c);
            assert_eq!(w.check(c), new, "{c}, the last one being {top}");
            if new {
                w.mark(c);
                seen.insert(c);
                top = top.max(c);
            }
        }
        assert!(top > 1000, "{top}");
    }

    #[test]
    fn replay_window_edges() {
        let mut w = ReplayWindow::new(128);
        w.mark(200);
        assert!(!w.check(200), "the newest counter again");
        assert!(w.check(201));
        assert!(w.check(73), "127 behind: inside the window");
        assert!(!w.check(72), "128 behind: outside");
        w.mark(202);
        assert!(!w.check(202));
        assert!(!w.check(200), "still marked after the window moved");
        assert!(w.check(201));
        w.mark(201);
        assert!(!w.check(201));
        w.mark(1000);
        assert!(
            !w.check(202),
            "a jump past the window forgets everything older"
        );
        assert!(w.check(999));
    }
}
