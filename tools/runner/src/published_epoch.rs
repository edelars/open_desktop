//! The published epoch `E` shared by the executor channels (`protocols/control/EXECUTOR_CHANNELS_V1.md`,
//! section 4): `E = board epoch + offset`, never decreasing through the whole run of the executor,
//! including the restarts of the board (a guest reset builds a new board whose own epoch starts
//! again). The input channel compares the epoch of a record with it; the frame channel publishes it
//! as `mode_epoch`. One value serves both, so they always agree. Plain atomics: the hot path of
//! the input channel reads it without a lock.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[derive(Debug, Default)]
pub struct PublishedEpoch {
    offset: AtomicU64,
    max: AtomicU64,
    boards: AtomicU32,
}

/// One owner per run, handed to both channels.
pub type SharedEpoch = Arc<PublishedEpoch>;

pub fn shared() -> SharedEpoch {
    Arc::new(PublishedEpoch::default())
}

impl PublishedEpoch {
    /// A new board starts: from now on its epochs are published above everything published so far.
    /// Called once per board by the runner, before the channels are bound to it.
    pub fn new_board(&self) {
        if self.boards.fetch_add(1, Ordering::AcqRel) > 0 {
            self.offset
                .store(self.max.load(Ordering::Acquire), Ordering::Release);
        }
    }

    /// The published epoch of a board epoch, without recording it.
    pub fn convert(&self, board_epoch: u64) -> u64 {
        board_epoch.saturating_add(self.offset.load(Ordering::Acquire))
    }

    /// The published epoch of a board epoch; an active mode raises the largest published value.
    pub fn observe(&self, board_epoch: u64, active: bool) -> u64 {
        let epoch = self.convert(board_epoch);
        if active {
            self.max.fetch_max(epoch, Ordering::AcqRel);
        }
        epoch
    }

    /// The largest epoch published so far (the epoch of a slot without a mode).
    pub fn max(&self) -> u64 {
        self.max.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_epoch_continues_above_everything_published_after_a_new_board() {
        let epoch = PublishedEpoch::default();
        epoch.new_board();
        assert_eq!(epoch.observe(1, true), 1);
        assert_eq!(epoch.observe(3, true), 3);
        // An inactive board epoch is converted but does not raise the maximum.
        assert_eq!(epoch.observe(9, false), 9);
        assert_eq!(epoch.max(), 3);
        epoch.new_board();
        // The new board's first active epoch (1) is above every earlier one.
        assert_eq!(epoch.observe(1, true), 4);
        assert_eq!(epoch.observe(2, true), 5);
        epoch.new_board();
        assert_eq!(epoch.observe(1, true), 6);
        assert!(epoch.max() >= 6);
    }
}
