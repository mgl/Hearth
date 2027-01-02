//! The recipients of the last messages of a connection, which both ends keep
//! so that they are named once.
//!
//! Someone who writes to a group names each of its devices with every message:
//! 50 bytes for each, 50 kB for a group of a thousand, when the message itself
//! takes a few hundred. The relay saw the same ones in the same order a moment
//! ago, on the same connection: [`crate::ClientMsg::SendAgain`] tells it which
//! message that was, and it learns nothing that it did not know.
//!
//! Both ends do the same with what goes over the connection, in the same
//! order, so that each knows what the other has without asking.

use crate::{IdentityKey, MAX_RECIPIENTS, Pass, Recipient, Tag};
use std::collections::VecDeque;
use std::sync::Arc;

/// The recipients that a connection keeps, in all its lists: those of a
/// message to the largest group.
pub const KEPT_RECIPIENTS: usize = 1024;

/// To whom something goes: a [`Recipient`] but for what comes with each
/// message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Address {
    pub who: IdentityKey,
    pub pass: Option<Pass>,
    pub wake: bool,
}

impl Recipient {
    pub fn address(&self) -> Address {
        Address {
            who: self.who,
            pass: self.pass,
            wake: self.wake,
        }
    }
}

impl Address {
    /// The recipient of a message that has this for them.
    pub fn with(self, tag: Tag) -> Recipient {
        Recipient {
            who: self.who,
            pass: self.pass,
            wake: self.wake,
            tag,
        }
    }
}

/// The lists of a connection, each named by the `req` of the
/// [`crate::ClientMsg::Send`] that it came with. Those that served longest ago
/// go first when there are more than [`KEPT_RECIPIENTS`] in all.
#[derive(Debug, Default)]
pub struct Lists {
    /// From the one that served longest ago.
    kept: VecDeque<(u32, Arc<[Address]>)>,
    recipients: usize,
}

impl Lists {
    /// A message named these. The relay takes none that is empty or has over
    /// [`MAX_RECIPIENTS`]: neither is kept.
    pub fn keep(&mut self, req: u32, to: impl IntoIterator<Item = Address>) {
        let to: Arc<[Address]> = to.into_iter().collect();
        if to.is_empty() || to.len() > MAX_RECIPIENTS {
            return;
        }
        // a name serves once: the list that had it is not the one meant
        self.kept.retain(|(r, _)| *r != req);
        self.kept.push_back((req, to));
        self.recipients = self.kept.iter().map(|(_, to)| to.len()).sum();
        while self.recipients > KEPT_RECIPIENTS {
            let Some((_, gone)) = self.kept.pop_front() else {
                break;
            };
            self.recipients -= gone.len();
        }
    }

    /// The list that came with `req`, which serves again.
    pub fn again(&mut self, req: u32) -> Option<Arc<[Address]>> {
        let at = self.kept.iter().position(|(r, _)| *r == req)?;
        let list = self.kept.remove(at)?;
        let to = list.1.clone();
        self.kept.push_back(list);
        Some(to)
    }

    /// The last message that named exactly these, in this order.
    pub fn find(&self, to: &[Address]) -> Option<u32> {
        let same = |(_, kept): &&(u32, Arc<[Address]>)| **kept == *to;
        self.kept.iter().rev().find(same).map(|(req, _)| *req)
    }

    /// How many recipients are kept.
    pub fn len(&self) -> usize {
        self.recipients
    }

    pub fn is_empty(&self) -> bool {
        self.recipients == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(n: std::ops::Range<u16>) -> Vec<Address> {
        let address = |i: u16| Address {
            who: [i.to_be_bytes(), [0; 2]]
                .concat()
                .repeat(8)
                .try_into()
                .unwrap(),
            pass: None,
            wake: false,
        };
        n.map(address).collect()
    }

    #[test]
    fn an_address_is_a_recipient_without_its_tag() {
        let r = Recipient {
            who: [1; 32],
            pass: Some([2; 16]),
            wake: true,
            tag: [3; 16],
        };
        assert_eq!(r.address().with([3; 16]), r);
        assert_eq!(r.address().with([4; 16]).tag, [4; 16]);
        let plain = Recipient::from([1; 32]);
        assert_eq!(plain.address().with([0; 16]), plain);
    }

    #[test]
    fn a_list_is_found_by_exactly_what_it_holds() {
        let mut lists = Lists::default();
        assert!(lists.is_empty());
        lists.keep(7, to(0..3));
        lists.keep(8, to(0..2));
        assert_eq!((lists.len(), lists.is_empty()), (5, false));
        assert_eq!(lists.find(&to(0..3)), Some(7));
        assert_eq!(lists.find(&to(0..2)), Some(8));
        assert_eq!(lists.find(&to(1..3)), None);
        assert_eq!(lists.find(&[]), None);
        let mut other = to(0..3);
        other.swap(0, 1);
        assert_eq!(lists.find(&other), None, "in another order");
        other = to(0..3);
        other[2].wake = true;
        assert_eq!(lists.find(&other), None);
        other[2] = to(2..3)[0];
        other[1].pass = Some([0; 16]);
        assert_eq!(lists.find(&other), None);
        assert_eq!(lists.again(7).as_deref(), Some(&to(0..3)[..]));
        assert_eq!(lists.again(9), None);
        // the last of two that are the same
        lists.keep(9, to(0..3));
        assert_eq!(lists.find(&to(0..3)), Some(9));
        assert_eq!(lists.len(), 8);
    }

    #[test]
    fn a_name_used_twice_is_that_of_the_last_list() {
        let mut lists = Lists::default();
        lists.keep(1, to(0..3));
        lists.keep(1, to(5..6));
        assert_eq!(lists.len(), 1);
        assert_eq!(lists.again(1).as_deref(), Some(&to(5..6)[..]));
    }

    #[test]
    fn lists_that_the_relay_refuses_are_not_kept() {
        let mut lists = Lists::default();
        lists.keep(1, to(0..0));
        lists.keep(2, to(0..MAX_RECIPIENTS as u16 + 1));
        assert!(lists.is_empty());
        assert_eq!((lists.again(1), lists.again(2)), (None, None));
        lists.keep(3, to(0..MAX_RECIPIENTS as u16));
        assert_eq!(lists.len(), MAX_RECIPIENTS);
    }

    #[test]
    fn the_lists_that_served_longest_ago_go_first() {
        let mut lists = Lists::default();
        let full = KEPT_RECIPIENTS as u16;
        for req in 1..=4 {
            lists.keep(req, to((req - 1) as u16 * 200..req as u16 * 200));
        }
        lists.keep(5, to(800..full - 1));
        assert_eq!(lists.len(), KEPT_RECIPIENTS - 1);
        lists.keep(6, to(0..1));
        assert_eq!(lists.len(), KEPT_RECIPIENTS, "all of them fit");
        assert!(lists.again(1).is_some(), "it serves");
        // one too many: the second goes, which is now the oldest
        lists.keep(7, to(1..2));
        assert_eq!(lists.len(), KEPT_RECIPIENTS + 1 - 200);
        assert_eq!(lists.again(2), None);
        for req in [1, 3, 4, 5, 6, 7] {
            assert!(lists.again(req).is_some(), "{req}");
        }
        // as many as it takes go, the oldest first
        lists.keep(8, to(0..MAX_RECIPIENTS as u16));
        assert!(lists.again(1).is_none());
        assert!(lists.again(3).is_some());
        assert_eq!(lists.len(), KEPT_RECIPIENTS + 1 - 400 + MAX_RECIPIENTS);
        lists.keep(9, to(0..MAX_RECIPIENTS as u16));
        assert!(lists.again(4).is_none());
        assert!(lists.again(5).is_some());
        assert_eq!(lists.len(), KEPT_RECIPIENTS + 1 - 600 + 2 * MAX_RECIPIENTS);
    }
}
