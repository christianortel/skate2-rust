//! Checked native deadlines for reached one-shot timers, including absolute
//! dates already due at an actual UTC observation. Future absolute scheduling,
//! periodic scheduling, callbacks and other resume policies remain unavailable.
use serde::Serialize;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TimerArmReceipt {
    pub handle: u32,
    pub object_id: u32,
    pub generation: u64,
    pub due_time_100ns: i64,
    pub delay_nanoseconds: u128,
    pub armed_elapsed_nanoseconds: u128,
    pub deadline_elapsed_nanoseconds: u128,
    /// Present only when an absolute due date was checked against real UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_system_time_100ns: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerWaitPoll {
    Pending {
        deadline: Option<Instant>,
        generation: u64,
    },
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TimerScheduleSnapshot {
    pub arm: TimerArmReceipt,
    pub expired: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TimerError {
    UnsupportedDueTime,
    ClockReversed,
    ClockUnavailable,
    Overflow,
}

#[derive(Clone, Debug)]
pub(super) struct NativeTimer {
    epoch: Instant,
    last_observed: Instant,
    deadline: Instant,
    receipt: TimerArmReceipt,
    expired: bool,
}

impl NativeTimer {
    /// Construct an unpublished arm. All arithmetic and validation finish before
    /// the owner replaces an existing schedule or clears its signaled state.
    pub(super) fn prepare_arm(
        previous: Option<&Self>,
        now: Instant,
        handle: u32,
        object_id: u32,
        due_time_100ns: i64,
    ) -> Result<Self, TimerError> {
        let observed_system_time = if due_time_100ns >= 0 {
            Some(crate::time::file_time(SystemTime::now()).ok_or(TimerError::ClockUnavailable)?)
        } else {
            None
        };
        Self::prepare_arm_observed(
            previous,
            now,
            handle,
            object_id,
            due_time_100ns,
            observed_system_time,
        )
    }

    fn prepare_arm_observed(
        previous: Option<&Self>,
        now: Instant,
        handle: u32,
        object_id: u32,
        due_time_100ns: i64,
        observed_system_time: Option<u64>,
    ) -> Result<Self, TimerError> {
        let (ticks, observed_system_time_100ns) = if due_time_100ns < 0 {
            (due_time_100ns.unsigned_abs(), None)
        } else {
            let utc = observed_system_time.ok_or(TimerError::ClockUnavailable)?;
            // A future absolute deadline must follow later wall-clock changes;
            // converting it once into an Instant would silently change semantics.
            if due_time_100ns as u64 > utc {
                return Err(TimerError::UnsupportedDueTime);
            }
            // This date was already due at the recorded UTC observation. The
            // regular retained-wait poll observes and commits its expiration.
            (0, Some(utc))
        };
        let delay = Duration::new(ticks / 10_000_000, ((ticks % 10_000_000) * 100) as u32);
        let deadline = now.checked_add(delay).ok_or(TimerError::Overflow)?;
        let epoch = previous.map_or(now, |timer| timer.epoch);
        let generation = if let Some(timer) = previous {
            now.checked_duration_since(timer.last_observed)
                .ok_or(TimerError::ClockReversed)?;
            timer
                .receipt
                .generation
                .checked_add(1)
                .ok_or(TimerError::Overflow)?
        } else {
            1
        };
        let armed_elapsed = now
            .checked_duration_since(epoch)
            .ok_or(TimerError::ClockReversed)?;
        let deadline_elapsed = deadline
            .checked_duration_since(epoch)
            .ok_or(TimerError::ClockReversed)?;
        Ok(Self {
            epoch,
            last_observed: now,
            deadline,
            receipt: TimerArmReceipt {
                handle,
                object_id,
                generation,
                due_time_100ns,
                delay_nanoseconds: delay.as_nanos(),
                armed_elapsed_nanoseconds: armed_elapsed.as_nanos(),
                deadline_elapsed_nanoseconds: deadline_elapsed.as_nanos(),
                observed_system_time_100ns,
            },
            expired: false,
        })
    }

    pub(super) fn receipt(&self) -> TimerArmReceipt {
        self.receipt.clone()
    }

    pub(super) fn snapshot(&self) -> TimerScheduleSnapshot {
        TimerScheduleSnapshot {
            arm: self.receipt(),
            expired: self.expired,
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.receipt.generation
    }
    pub(super) fn expired(&self) -> bool {
        self.expired
    }
    pub(super) fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Return an unpublished observation so audit allocation failure cannot
    /// partly expire a timer. Re-check the latest schedule after every wake.
    pub(super) fn observe(&self, now: Instant) -> Result<Self, TimerError> {
        now.checked_duration_since(self.last_observed)
            .ok_or(TimerError::ClockReversed)?;
        let mut observed = self.clone();
        observed.last_observed = now;
        observed.expired |= now >= self.deadline;
        Ok(observed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_due_units_and_real_deadline_do_not_round_to_a_periodic_frame() {
        let now = Instant::now();
        let timer = NativeTimer::prepare_arm(None, now, 4, 1, -166666).unwrap();
        assert_eq!(timer.receipt.delay_nanoseconds, 16_666_600);
        assert_eq!(
            timer
                .deadline
                .checked_duration_since(now)
                .unwrap()
                .as_nanos(),
            16_666_600
        );
        assert!(
            !timer
                .observe(now + Duration::from_nanos(16_666_599))
                .unwrap()
                .expired
        );
        assert!(
            timer
                .observe(now + Duration::from_nanos(16_666_600))
                .unwrap()
                .expired
        );
        assert!(timer.observe(now + Duration::from_secs(1)).unwrap().expired);
        assert_eq!(timer.receipt.observed_system_time_100ns, None);
        assert!(
            !serde_json::to_value(timer.receipt())
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("observed_system_time_100ns")
        );
    }

    #[test]
    fn absolute_dates_require_observed_utc_and_only_already_due_dates_are_admitted() {
        let now = Instant::now();
        let utc = 116_444_736_000_000_000;
        for due in [0, 1237, utc as i64] {
            let timer = NativeTimer::prepare_arm_observed(None, now, 4, 1, due, Some(utc)).unwrap();
            assert_eq!(timer.receipt.due_time_100ns, due);
            assert_eq!(timer.receipt.observed_system_time_100ns, Some(utc));
            assert_eq!(timer.receipt.delay_nanoseconds, 0);
            assert_eq!(timer.deadline(), now);
            assert!(!timer.expired());
            assert!(timer.observe(now).unwrap().expired());
        }
        assert_eq!(
            NativeTimer::prepare_arm_observed(None, now, 4, 1, 1237, None).unwrap_err(),
            TimerError::ClockUnavailable
        );
        // A date cannot be accepted merely because it resembles a small relative
        // interval. Nor can a future UTC date be pinned to a monotonic deadline.
        for (due, observed) in [(1237, 1236), (utc as i64 + 1, utc), (i64::MAX, utc)] {
            assert_eq!(
                NativeTimer::prepare_arm_observed(None, now, 4, 1, due, Some(observed))
                    .unwrap_err(),
                TimerError::UnsupportedDueTime
            );
        }
        let before = crate::time::file_time(SystemTime::now()).unwrap();
        let actual = NativeTimer::prepare_arm(None, now, 4, 1, 1237).unwrap();
        let after = crate::time::file_time(SystemTime::now()).unwrap();
        assert!((before..=after).contains(&actual.receipt.observed_system_time_100ns.unwrap()));
    }

    #[test]
    fn past_absolute_rearm_preserves_generation_checks_and_failed_arms_do_not_mutate() {
        let now = Instant::now();
        let original = NativeTimer::prepare_arm(None, now, 4, 1, -100).unwrap();
        let saved = original.snapshot();
        let rearmed =
            NativeTimer::prepare_arm_observed(Some(&original), now, 4, 1, 1237, Some(1237))
                .unwrap();
        assert_eq!(rearmed.generation(), 2);
        assert!(rearmed.observe(now).unwrap().expired());
        assert_eq!(original.snapshot(), saved);
        let later = rearmed.observe(now + Duration::from_micros(1)).unwrap();
        assert_eq!(
            NativeTimer::prepare_arm_observed(Some(&later), now, 4, 1, 0, Some(1237)).unwrap_err(),
            TimerError::ClockReversed
        );
        let mut exhausted = original.clone();
        exhausted.receipt.generation = u64::MAX;
        let before = exhausted.snapshot();
        assert_eq!(
            NativeTimer::prepare_arm_observed(Some(&exhausted), now, 4, 1, 0, Some(1237))
                .unwrap_err(),
            TimerError::Overflow
        );
        assert_eq!(exhausted.snapshot(), before);
    }

    #[test]
    fn rearm_replaces_expired_generation_and_checked_failures_preserve_previous() {
        let now = Instant::now();
        let original = NativeTimer::prepare_arm(None, now, 4, 1, -10).unwrap();
        let expired = original.observe(now + Duration::from_micros(1)).unwrap();
        let rearmed =
            NativeTimer::prepare_arm(Some(&expired), now + Duration::from_micros(2), 4, 1, -20)
                .unwrap();
        assert_eq!(rearmed.generation(), 2);
        assert!(!rearmed.expired());
        assert_eq!(rearmed.receipt.deadline_elapsed_nanoseconds, 4000);
        for due in [1, i64::MAX] {
            assert_eq!(
                NativeTimer::prepare_arm_observed(Some(&original), now, 4, 1, due, Some(0))
                    .unwrap_err(),
                TimerError::UnsupportedDueTime
            );
        }
        assert_eq!(
            NativeTimer::prepare_arm(Some(&expired), now, 4, 1, -10).unwrap_err(),
            TimerError::ClockReversed
        );
        assert_eq!(expired.observe(now).unwrap_err(), TimerError::ClockReversed);
        let mut exhausted = original.clone();
        exhausted.receipt.generation = u64::MAX;
        assert_eq!(
            NativeTimer::prepare_arm(Some(&exhausted), now, 4, 1, -10).unwrap_err(),
            TimerError::Overflow
        );
        // i64::MIN is handled without signed negation overflow; the host may
        // reject an Instant outside its range, otherwise the units remain exact.
        if let Ok(large) = NativeTimer::prepare_arm(None, now, 4, 1, i64::MIN) {
            assert_eq!(large.receipt.delay_nanoseconds, (1_u128 << 63) * 100);
        }
        assert_eq!(original.generation(), 1);
        assert!(!original.expired());
    }
}
