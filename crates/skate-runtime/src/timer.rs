//! Checked native deadlines for the reached relative one-shot timer policy.
//! No periodic scheduling, callbacks, absolute clock or resume policy is inferred.
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TimerArmReceipt {
    pub handle: u32,
    pub object_id: u32,
    pub generation: u64,
    pub due_time_100ns: i64,
    pub delay_nanoseconds: u128,
    pub armed_elapsed_nanoseconds: u128,
    pub deadline_elapsed_nanoseconds: u128,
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
        if due_time_100ns >= 0 {
            return Err(TimerError::UnsupportedDueTime);
        }
        let ticks = due_time_100ns.unsigned_abs();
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
        for due in [0, 1, i64::MAX] {
            assert_eq!(
                NativeTimer::prepare_arm(Some(&original), now, 4, 1, due).unwrap_err(),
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
