//! What the statistics are told of a decoder that comes and goes with its surface. The playout
//! controller reads the time between two frames as the health of the connection, and adds delay when
//! it jumps; a surface that was away says nothing about the connection.

use super::decode_loop::Dropped;
use crate::timing::{Duration, Instant};

/// The time between two frames given to the surface.
#[derive(Debug, Default)]
pub(crate) struct Cadence {
    last: Option<Instant>,
}

impl Cadence {
    /// A frame was given to the surface: the time since the one before, if one codec gave both.
    pub(crate) fn frame(&mut self, now: Instant) -> Option<Duration> {
        let last = self.last.replace(now)?;
        Some(now.saturating_duration_since(last))
    }

    /// The codec goes, whatever the reason: the time until the next one's first frame is no interval.
    pub(crate) fn interrupted(&mut self) {
        self.last = None;
    }
}

/// Units that a decoder which keeps up would have taken, and that were dropped, a few at a time. The
/// nearest thing here to what the other platforms count: decoded frames that were not shown.
#[derive(Debug, Default)]
pub(crate) struct Missed {
    told: u64,
}

impl Missed {
    /// How many more there are in `dropped` than at the last call. Not among them: those dropped for
    /// want of a surface, on which nobody would have seen them, and those that cannot be decoded for
    /// want of a unit before them, which the connection lost or which is counted itself.
    pub(crate) fn more(&mut self, dropped: Dropped) -> u64 {
        let Dropped {
            parked: _,
            awaiting_key: _,
            leading: _,
            overflow,
            failed,
            too_large,
        } = dropped;
        let all = overflow + failed + too_large;
        all - std::mem::replace(&mut self.told, all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_of_one_codec_have_a_time_between_them() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut cadence = Cadence::default();
        assert_eq!(cadence.frame(at(0)), None);
        assert_eq!(cadence.frame(at(16)), Some(Duration::from_millis(16)));
        // A stall of the connection is one: the codec was there all along.
        assert_eq!(cadence.frame(at(900)), Some(Duration::from_millis(884)));
        assert_eq!(cadence.frame(at(800)), Some(Duration::ZERO), "never back");
    }

    /// The app in the background, or the device turned: no frame for a while, and no freeze.
    #[test]
    fn the_time_without_a_codec_is_no_interval() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut cadence = Cadence::default();
        cadence.frame(at(0));
        cadence.interrupted();
        assert_eq!(cadence.frame(at(60_000)), None);
        assert_eq!(cadence.frame(at(60_016)), Some(Duration::from_millis(16)));
    }

    #[test]
    fn each_unit_the_decoder_had_no_place_for_is_told_once_and_no_other() {
        let mut missed = Missed::default();
        let mut dropped = Dropped::default();
        assert_eq!(missed.more(dropped), 0);
        dropped.parked = 100;
        assert_eq!(missed.more(dropped), 0);
        dropped.overflow = 4;
        dropped.awaiting_key = 10;
        assert_eq!(missed.more(dropped), 4);
        assert_eq!(missed.more(dropped), 0);
        dropped.leading = 1;
        dropped.failed = 2;
        dropped.too_large = 1;
        dropped.parked = 200;
        assert_eq!(missed.more(dropped), 3);
    }
}
