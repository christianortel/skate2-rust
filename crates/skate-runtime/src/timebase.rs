//! Shared native monotonic epoch for MFTB and the reached millisecond data field.
use serde::Serialize;
use std::time::{Duration, Instant};

/// The supported title authors 0x02f90838 in its original timing initializer.
/// This is also its authored 3,192,000,000 Hz processor frequency divided by 64.
pub const SKATE2_TIMEBASE_HZ: u64 = 49_875_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TimebaseRead {
    pub pc: u32,
    pub elapsed_nanoseconds: u128,
    pub ticks: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TimebaseSnapshot {
    pub source: &'static str,
    pub epoch_origin: &'static str,
    pub frequency_hz: u64,
    pub reads: Vec<TimebaseRead>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TimebaseError {
    BeforeEpoch,
    Reversed,
    Overflow,
    ReceiptAllocation,
}

pub(super) struct NativeTimebase {
    epoch: Instant,
    last_elapsed: Option<Duration>,
    reads: Vec<TimebaseRead>,
}

impl Default for NativeTimebase {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            last_elapsed: None,
            reads: Vec::new(),
        }
    }
}

fn scale_nanoseconds(nanoseconds: u128) -> Option<u64> {
    let ticks = nanoseconds.checked_mul(u128::from(SKATE2_TIMEBASE_HZ))? / 1_000_000_000;
    u64::try_from(ticks).ok()
}

impl NativeTimebase {
    pub(super) fn read_milliseconds(&mut self) -> Result<(u128, u64), TimebaseError> {
        let elapsed = Instant::now()
            .checked_duration_since(self.epoch)
            .ok_or(TimebaseError::BeforeEpoch)?;
        if self.last_elapsed.is_some_and(|previous| elapsed < previous) {
            return Err(TimebaseError::Reversed);
        }
        let milliseconds =
            u64::try_from(elapsed.as_millis()).map_err(|_| TimebaseError::Overflow)?;
        self.last_elapsed = Some(elapsed);
        Ok((elapsed.as_nanos(), milliseconds))
    }
    pub(super) fn snapshot(&self) -> TimebaseSnapshot {
        TimebaseSnapshot {
            source: "std::time::Instant",
            epoch_origin: "native_kernel_creation",
            frequency_hz: SKATE2_TIMEBASE_HZ,
            reads: self.reads.clone(),
        }
    }

    pub(super) fn read(&mut self, pc: u32) -> Result<u64, TimebaseError> {
        self.read_at(pc, Instant::now())
    }

    fn read_at(&mut self, pc: u32, now: Instant) -> Result<u64, TimebaseError> {
        let elapsed = now
            .checked_duration_since(self.epoch)
            .ok_or(TimebaseError::BeforeEpoch)?;
        self.record_elapsed(pc, elapsed)
    }

    fn record_elapsed(&mut self, pc: u32, elapsed: Duration) -> Result<u64, TimebaseError> {
        if self.last_elapsed.is_some_and(|previous| elapsed < previous) {
            return Err(TimebaseError::Reversed);
        }
        let elapsed_nanoseconds = elapsed.as_nanos();
        let ticks = scale_nanoseconds(elapsed_nanoseconds).ok_or(TimebaseError::Overflow)?;
        self.reads
            .try_reserve(1)
            .map_err(|_| TimebaseError::ReceiptAllocation)?;
        self.reads.push(TimebaseRead {
            pc,
            elapsed_nanoseconds,
            ticks,
        });
        self.last_elapsed = Some(elapsed);
        Ok(ticks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_frequency_and_floor_rounding_are_exact() {
        assert_eq!(SKATE2_TIMEBASE_HZ, 0x02f9_0838);
        assert_eq!(SKATE2_TIMEBASE_HZ * 64, 3_192_000_000);
        for (nanoseconds, ticks) in [
            (0, 0),
            (1, 0),
            (20, 0),
            (21, 1),
            (1_000, 49),
            (1_000_000, 49_875),
            (1_000_000_000, 49_875_000),
            (86_400_000_000_000, 4_309_200_000_000),
        ] {
            assert_eq!(scale_nanoseconds(nanoseconds), Some(ticks));
        }
    }

    #[test]
    fn checked_scaling_rejects_both_intermediate_and_output_overflow() {
        let first_overflow =
            ((u128::from(u64::MAX) + 1) * 1_000_000_000).div_ceil(u128::from(SKATE2_TIMEBASE_HZ));
        assert_eq!(scale_nanoseconds(first_overflow - 1), Some(u64::MAX));
        assert_eq!(scale_nanoseconds(first_overflow), None);
        assert_eq!(scale_nanoseconds(u128::MAX), None);
    }

    #[test]
    fn repeated_samples_preserve_real_equal_ticks_without_invented_progress() {
        let mut clock = NativeTimebase::default();
        for (pc, nanos, ticks) in [
            (0x1000, 20, 0),
            (0x1004, 20, 0),
            (0x1008, 21, 1),
            (0x100c, 40, 1),
            (0x1010, 41, 2),
        ] {
            assert_eq!(
                clock.read_at(pc, clock.epoch + Duration::from_nanos(nanos)),
                Ok(ticks)
            );
        }
        let snapshot = clock.snapshot();
        assert_eq!(snapshot.frequency_hz, SKATE2_TIMEBASE_HZ);
        assert_eq!(snapshot.source, "std::time::Instant");
        assert_eq!(snapshot.epoch_origin, "native_kernel_creation");
        assert_eq!(
            snapshot
                .reads
                .iter()
                .map(|read| (read.pc, read.elapsed_nanoseconds, read.ticks))
                .collect::<Vec<_>>(),
            [
                (0x1000, 20, 0),
                (0x1004, 20, 0),
                (0x1008, 21, 1),
                (0x100c, 40, 1),
                (0x1010, 41, 2)
            ]
        );
    }

    #[test]
    fn clock_reversal_and_overflow_preserve_receipts_and_last_success() {
        let mut clock = NativeTimebase::default();
        let epoch = clock.epoch;
        assert_eq!(
            clock.read_at(0x1000, epoch + Duration::from_nanos(20)),
            Ok(0)
        );
        let before = clock.snapshot();
        let last_elapsed = clock.last_elapsed;
        assert_eq!(
            clock.read_at(0x1004, epoch - Duration::from_secs(1)),
            Err(TimebaseError::BeforeEpoch)
        );
        // This regression still rounds to the same tick, but is not concealed.
        assert_eq!(
            clock.read_at(0x1008, epoch + Duration::from_nanos(19)),
            Err(TimebaseError::Reversed)
        );
        assert_eq!(
            clock.record_elapsed(0x100c, Duration::MAX),
            Err(TimebaseError::Overflow)
        );
        assert_eq!(clock.snapshot(), before);
        assert_eq!(clock.last_elapsed, last_elapsed);
        assert_eq!(
            clock.read_at(0x1010, epoch + Duration::from_nanos(21)),
            Ok(1)
        );
    }

    #[test]
    fn production_read_is_bounded_by_real_host_monotonic_samples() {
        let mut clock = NativeTimebase::default();
        let before = Instant::now().checked_duration_since(clock.epoch).unwrap();
        let observed = clock.read(0x8237_0408).unwrap();
        let after = Instant::now().checked_duration_since(clock.epoch).unwrap();
        let minimum = scale_nanoseconds(before.as_nanos()).unwrap();
        let maximum = scale_nanoseconds(after.as_nanos()).unwrap();
        assert!((minimum..=maximum).contains(&observed));
        let receipt = &clock.snapshot().reads[0];
        assert_eq!(receipt.pc, 0x8237_0408);
        assert_eq!(receipt.ticks, observed);
        assert!((before.as_nanos()..=after.as_nanos()).contains(&receipt.elapsed_nanoseconds));
    }
}
