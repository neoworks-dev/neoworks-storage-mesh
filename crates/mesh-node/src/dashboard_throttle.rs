//! A limit on failed setup codes and passwords, so nobody can guess them at
//! the speed of the network.
//!
//! The dashboard has one password, so failures are counted in one place for
//! everyone rather than per address. Per address would not help: behind a
//! container's port mapping or a reverse proxy, every request comes from the
//! same address, and a guesser with several addresses would get a fresh
//! count on each. The price is that a stranger who reaches the port can keep
//! the operator waiting; the wait is at most [`MAX_LOCK_SECONDS`], and
//! someone who can reach the port is on the operator's own network.
//!
//! After [`FREE_FAILURES`] failures in a row, further attempts are refused
//! for a while, twice as long after each further failure. The count lives in
//! memory, so a restart of the node forgets it.

/// Failures in a row that are answered as usual. Enough for someone who
/// mistypes their password a few times.
const FREE_FAILURES: u32 = 5;

/// How long the first lock lasts.
const FIRST_LOCK_SECONDS: u64 = 60;

/// The longest lock. It holds a guesser to about 24 guesses a day, and keeps
/// an operator whose dashboard a stranger keeps locking from waiting longer
/// than an hour.
const MAX_LOCK_SECONDS: u64 = 60 * 60;

/// After a day without a failure, the failures before no longer count.
const FORGET_AFTER_SECONDS: u64 = 24 * 60 * 60;

/// Failed attempts in a row.
#[derive(Default)]
pub(crate) struct Throttle {
    in_a_row: u32,
    last_failure_at: u64,
}

impl Throttle {
    /// How many seconds an attempt at `now` has to wait, or `None` when it
    /// may go ahead.
    pub(crate) fn wait(&self, now: u64) -> Option<u64> {
        if self.in_a_row < FREE_FAILURES || self.is_stale(now) {
            return None;
        }
        let lock = 2u64
            .saturating_pow(self.in_a_row - FREE_FAILURES)
            .saturating_mul(FIRST_LOCK_SECONDS)
            .min(MAX_LOCK_SECONDS);
        let lock_end = self.last_failure_at + lock;
        lock_end.checked_sub(now).filter(|wait| *wait > 0)
    }

    /// Counts a failed attempt at `now`.
    pub(crate) fn record_failure(&mut self, now: u64) {
        let before = if self.is_stale(now) { 0 } else { self.in_a_row };
        self.in_a_row = before.saturating_add(1);
        self.last_failure_at = now;
    }

    /// Forgets the failures after someone got in with the right secret.
    pub(crate) fn record_success(&mut self) {
        self.in_a_row = 0;
    }

    fn is_stale(&self, now: u64) -> bool {
        now >= self.last_failure_at + FORGET_AFTER_SECONDS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fail(throttle: &mut Throttle, times: u32, now: u64) {
        for _ in 0..times {
            throttle.record_failure(now);
        }
    }

    #[test]
    fn a_few_failures_are_free_and_then_the_wait_doubles() {
        let mut throttle = Throttle::default();

        fail(&mut throttle, FREE_FAILURES - 1, 0);
        assert_eq!(throttle.wait(0), None);

        fail(&mut throttle, 1, 0);
        assert_eq!(throttle.wait(0), Some(60));
        assert_eq!(throttle.wait(60), None);

        fail(&mut throttle, 1, 60);
        assert_eq!(throttle.wait(60), Some(120));
    }

    #[test]
    fn the_wait_stops_growing_at_the_longest_lock() {
        let mut throttle = Throttle::default();

        fail(&mut throttle, 100, 0);

        assert_eq!(throttle.wait(0), Some(MAX_LOCK_SECONDS));
    }

    #[test]
    fn getting_in_clears_the_failures() {
        let mut throttle = Throttle::default();
        fail(&mut throttle, FREE_FAILURES, 0);

        throttle.record_success();

        assert_eq!(throttle.wait(1), None);
    }

    #[test]
    fn failures_are_forgotten_after_a_quiet_day() {
        let mut throttle = Throttle::default();
        fail(&mut throttle, FREE_FAILURES + 3, 0);

        throttle.record_failure(FORGET_AFTER_SECONDS);

        assert_eq!(throttle.wait(FORGET_AFTER_SECONDS), None);
    }
}
