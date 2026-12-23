//! When a Keelbot job is tried again, and why a run started late.

use serde::{Deserialize, Serialize};

/// Waits before a failed run is tried again: 5, 15 and 30 minutes, then the
/// job waits for its next time. Same steps as Hermes Agent's scheduler.
const RETRY_WAITS: [u64; 3] = [5 * 60, 15 * 60, 30 * 60];

/// When to try again after the run's `attempt`th failure (1 = the first).
///
/// `next_run_at` is the job's own next time, if it has one. A retry that would
/// come later than that is pointless.
pub fn retry_time(attempt: u32, now: u64, next_run_at: Option<u64>) -> Option<u64> {
    let wait = RETRY_WAITS.get(attempt.checked_sub(1)? as usize)?;
    let at = now.saturating_add(*wait);
    next_run_at.is_none_or(|next| at < next).then_some(at)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LateReason {
    /// The computer slept through the planned time.
    Asleep,
    /// Keel, or the whole computer, was off.
    NotOpen,
}

/// The scheduler looks for due jobs every few seconds. A much longer pause
/// means that the computer slept.
const SLEPT_AFTER: u64 = 120;

/// Remembers when the scheduler could not look, to explain late runs.
#[derive(Debug)]
pub struct LateClock {
    opened_at: u64,
    last_look: u64,
    slept: Option<(u64, u64)>,
}

impl LateClock {
    pub fn new(now: u64) -> Self {
        Self {
            opened_at: now,
            last_look: now,
            slept: None,
        }
    }

    pub fn look(&mut self, now: u64) {
        if now.saturating_sub(self.last_look) > SLEPT_AFTER {
            self.slept = Some((self.last_look, now));
        }
        self.last_look = now;
    }

    /// Why a run planned for `due` starts only at `now`. `None` when it is on
    /// time, or only waited for another job.
    pub fn reason(&self, due: u64, now: u64) -> Option<LateReason> {
        if now.saturating_sub(due) <= SLEPT_AFTER {
            return None;
        }
        if due < self.opened_at {
            return Some(LateReason::NotOpen);
        }
        self.slept
            .filter(|(from, until)| (*from..=*until).contains(&due))
            .map(|_| LateReason::Asleep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_run_is_tried_three_more_times() {
        assert_eq!(retry_time(1, 1000, None), Some(1300));
        assert_eq!(retry_time(2, 1000, None), Some(1900));
        assert_eq!(retry_time(3, 1000, None), Some(2800));
        assert_eq!(retry_time(4, 1000, None), None);
        assert_eq!(retry_time(0, 1000, None), None);
    }

    #[test]
    fn a_retry_never_passes_the_next_planned_run() {
        assert_eq!(retry_time(2, 1000, Some(1901)), Some(1900));
        assert_eq!(retry_time(2, 1000, Some(1900)), None);
    }

    #[test]
    fn late_runs_say_why() {
        let mut clock = LateClock::new(10_000);
        clock.look(10_015);
        assert_eq!(clock.reason(10_010, 10_015), None);
        assert_eq!(clock.reason(5_000, 10_015), Some(LateReason::NotOpen));
        clock.look(20_000);
        assert_eq!(clock.reason(15_000, 20_000), Some(LateReason::Asleep));
        // Awake again: a job that waited for another job has no reason to show.
        clock.look(20_015);
        clock.look(20_100);
        clock.look(20_200);
        clock.look(20_300);
        assert_eq!(clock.reason(20_010, 20_300), None);
    }
}
