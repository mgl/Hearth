//! The history of the browser, which follows what is open in the app.

/// The page's own entries in the browser's history: one for each thing that
/// "back" can leave.
#[derive(Default)]
pub struct Steps {
    /// How many there should be.
    pub wanted: u32,
    /// How many are behind the page: the number that the entry shown keeps.
    pub at: u32,
    /// We went back ourselves, and the browser has not said so yet.
    going: bool,
}

/// What to do for the history to follow the app.
#[derive(Debug, PartialEq, Eq)]
pub enum Move {
    Stay,
    /// Add these entries, one after the other.
    Add(std::ops::RangeInclusive<u32>),
    Leave(u32),
}

impl Steps {
    pub fn follow(&mut self) -> Move {
        if self.going || self.at == self.wanted {
            return Move::Stay;
        }
        if self.at < self.wanted {
            let added = self.at + 1..=self.wanted;
            self.at = self.wanted;
            return Move::Add(added);
        }
        self.going = true;
        Move::Leave(self.at - self.wanted)
    }

    /// The browser shows the entry `at`. Whether the person asked to go back.
    pub fn arrive(&mut self, at: u32) -> bool {
        self.at = at;
        !std::mem::take(&mut self.going) && at < self.wanted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_follows_the_app() {
        let mut s = Steps::default();
        assert_eq!(s.follow(), Move::Stay);
        s.wanted = 2;
        assert_eq!(s.follow(), Move::Add(1..=2));
        assert_eq!(s.follow(), Move::Stay);
        // the person goes back once: the app leaves one thing
        assert!(s.arrive(1));
        s.wanted = 1;
        assert_eq!(s.follow(), Move::Stay);
        // the app closes it itself, and opens another before the browser
        // has gone back
        s.wanted = 0;
        assert_eq!(s.follow(), Move::Leave(1));
        s.wanted = 1;
        assert_eq!(s.follow(), Move::Stay);
        assert!(!s.arrive(0));
        assert_eq!(s.follow(), Move::Add(1..=1));
        // "forward" finds nothing: back again
        assert!(!s.arrive(2));
        assert_eq!(s.follow(), Move::Leave(1));
    }
}
