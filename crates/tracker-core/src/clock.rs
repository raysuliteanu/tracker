//! The hybrid logical clock (architecture §6.1): timestamps that order ops by
//! wall time, a counter and the device, and absorb a remote clock that is ahead.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::{DeviceId, Error};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hlc {
    wall_ms: u64,
    counter: u32,
    device: DeviceId,
}

impl Hlc {
    pub const fn new(wall_ms: u64, counter: u32, device: DeviceId) -> Self {
        Self {
            wall_ms,
            counter,
            device,
        }
    }

    pub const fn wall_ms(self) -> u64 {
        self.wall_ms
    }

    pub const fn counter(self) -> u32 {
        self.counter
    }

    pub const fn device(self) -> DeviceId {
        self.device
    }
}

impl Ord for Hlc {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.wall_ms, self.counter, self.device).cmp(&(other.wall_ms, other.counter, other.device))
    }
}

impl PartialOrd for Hlc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone)]
pub struct HlcClock {
    last: Hlc,
}

impl HlcClock {
    pub const fn new(device: DeviceId) -> Self {
        Self {
            last: Hlc::new(0, 0, device),
        }
    }

    /// Continues after `last`, which may have been issued by another device.
    pub const fn resume(device: DeviceId, last: Hlc) -> Self {
        Self {
            last: Hlc::new(last.wall_ms, last.counter, device),
        }
    }

    pub const fn last(&self) -> Hlc {
        self.last
    }

    pub fn tick(&mut self, now_ms: u64) -> Result<Hlc, Error> {
        let next = if now_ms > self.last.wall_ms {
            Hlc::new(now_ms, 0, self.last.device)
        } else {
            Hlc::new(
                self.last.wall_ms,
                increment(self.last.counter)?,
                self.last.device,
            )
        };
        self.last = next;
        Ok(next)
    }

    pub fn merge(&mut self, remote: Hlc, now_ms: u64) -> Result<Hlc, Error> {
        let wall_ms = now_ms.max(self.last.wall_ms).max(remote.wall_ms);
        let counter = if wall_ms == self.last.wall_ms && wall_ms == remote.wall_ms {
            increment(self.last.counter.max(remote.counter))?
        } else if wall_ms == self.last.wall_ms {
            increment(self.last.counter)?
        } else if wall_ms == remote.wall_ms {
            increment(remote.counter)?
        } else {
            0
        };

        let next = Hlc::new(wall_ms, counter, self.last.device);
        self.last = next;
        Ok(next)
    }
}

const fn increment(counter: u32) -> Result<u32, Error> {
    match counter.checked_add(1) {
        Some(next) => Ok(next),
        None => Err(Error::ClockOverflow),
    }
}

#[cfg(test)]
mod tests {
    use crate::DeviceId;

    use super::{Hlc, HlcClock};

    const LOCAL: DeviceId = DeviceId::from_bytes([1; 16]);
    const REMOTE: DeviceId = DeviceId::from_bytes([2; 16]);

    #[test]
    fn timestamps_order_by_wall_counter_then_device() {
        let base = Hlc::new(100, 2, LOCAL);

        assert!(base < Hlc::new(101, 0, LOCAL));
        assert!(base < Hlc::new(100, 3, LOCAL));
        assert!(base < Hlc::new(100, 2, REMOTE));
    }

    #[test]
    fn tick_never_moves_backwards() {
        let mut clock = HlcClock::new(LOCAL);

        assert_eq!(
            clock.tick(100).expect("first tick should work"),
            Hlc::new(100, 0, LOCAL)
        );
        assert_eq!(
            clock.tick(90).expect("second tick should work"),
            Hlc::new(100, 1, LOCAL)
        );
        assert_eq!(
            clock.tick(101).expect("third tick should work"),
            Hlc::new(101, 0, LOCAL)
        );
    }

    #[test]
    fn resume_continues_after_another_device() {
        let last = Hlc::new(1_000, 7, REMOTE);
        let mut clock = HlcClock::resume(LOCAL, last);

        let next = clock.tick(100).expect("tick should work");

        assert_eq!(next, Hlc::new(1_000, 8, LOCAL));
        assert!(next > last);
    }

    #[test]
    fn merge_absorbs_a_remote_clock_that_is_ahead() {
        let mut clock = HlcClock::new(LOCAL);
        clock.tick(100).expect("local tick should work");
        let remote = Hlc::new(1_000, 7, REMOTE);

        let merged = clock.merge(remote, 200).expect("merge should work");

        assert_eq!(merged, Hlc::new(1_000, 8, LOCAL));
        assert!(merged > remote);
        assert_eq!(
            clock.tick(300).expect("tick after merge should work"),
            Hlc::new(1_000, 9, LOCAL)
        );
    }

    #[test]
    fn merge_uses_the_largest_counter_when_all_times_match() {
        let mut clock = HlcClock::new(LOCAL);
        clock.tick(100).expect("local tick should work");

        let merged = clock
            .merge(Hlc::new(100, 9, REMOTE), 100)
            .expect("merge should work");

        assert_eq!(merged, Hlc::new(100, 10, LOCAL));
    }
}
