//! Where a test cuts what is written, as a crash or a power cut does: nothing
//! more happens then. Outside the tests, nothing is cut.

#[cfg(test)]
use std::cell::Cell;

#[cfg(test)]
thread_local!(static LEFT: Cell<usize> = const { Cell::new(usize::MAX) });

/// Cut before step `n` from here on this thread.
#[cfg(test)]
pub fn before(n: usize) {
    LEFT.set(n);
}

/// Steps left before the cut.
#[cfg(test)]
pub fn left() -> usize {
    LEFT.get()
}

/// Before each thing that changes the disk.
pub fn step() -> std::io::Result<()> {
    #[cfg(test)]
    {
        let left = LEFT.get().checked_sub(1);
        LEFT.set(left.unwrap_or(0));
        left.map(drop).ok_or_else(|| std::io::Error::other("cut"))?;
    }
    Ok(())
}
