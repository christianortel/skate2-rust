//! Reached wall-clock service, separate from simulation or monotonic time.
use ppc_runtime::{Fault, GuestAddr, Machine};
use std::time::{SystemTime, UNIX_EPOCH};

// Gregorian days from 1601-01-01 to 1970-01-01, in 100 ns units.
const UNIX_EPOCH_FILETIME: u128 = 116_444_736_000_000_000;

pub(super) fn file_time(time: SystemTime) -> Option<u64> {
    let ticks = match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => UNIX_EPOCH_FILETIME.checked_add(elapsed.as_nanos() / 100)?,
        Err(before) => {
            // Round the absolute timestamp down, including before Unix epoch.
            UNIX_EPOCH_FILETIME.checked_sub(before.duration().as_nanos().div_ceil(100))?
        }
    };
    u64::try_from(ticks).ok()
}

fn write_system_time(
    machine: &mut Machine,
    address: u32,
    target: u32,
    now: SystemTime,
) -> Result<u64, Fault> {
    // Only the reached non-null, naturally aligned output form is established.
    if address == 0 {
        return Err(Fault::ServiceUnavailable { target });
    }
    machine.memory.validate_range(GuestAddr(address), 8, 8)?;
    let value = file_time(now).ok_or(Fault::ServiceUnavailable { target })?;
    machine.memory.store_u64(GuestAddr(address), value)?;
    Ok(value)
}

/// Write actual host UTC wall time as a big-endian guest u64. The returned
/// value is for the service audit, not the guest's void return register.
pub(super) fn query_system_time(
    machine: &mut Machine,
    address: u32,
    target: u32,
) -> Result<u64, Fault> {
    write_system_time(machine, address, target, SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn epoch_units_and_sub_tick_rounding_are_independent_of_host_clock() {
        assert_eq!(file_time(UNIX_EPOCH), Some(116_444_736_000_000_000));
        for (nanos, ticks) in [
            (1, 0),
            (99, 0),
            (100, 1),
            (101, 1),
            (1_000_000_099, 10_000_000),
        ] {
            assert_eq!(
                file_time(UNIX_EPOCH + Duration::from_nanos(nanos)),
                Some(116_444_736_000_000_000 + ticks)
            );
        }
        // Windows SystemTime itself has 100 ns resolution; test negative
        // values exactly representable on every supported host.
        for (nanos, ticks) in [(100, 1), (200, 2), (1_000_000_000, 10_000_000)] {
            assert_eq!(
                file_time(UNIX_EPOCH - Duration::from_nanos(nanos)),
                Some(116_444_736_000_000_000 - ticks)
            );
        }
        let file_epoch = UNIX_EPOCH - Duration::from_secs(11_644_473_600);
        assert_eq!(file_time(file_epoch), Some(0));
    }

    #[test]
    fn output_is_big_endian_and_failures_preserve_all_mapped_bytes() {
        let mut m = Machine::default();
        m.memory.map(GuestAddr(0x1000), vec![0xa5; 24]).unwrap();
        m.ctx.gpr[3] = 0x12345678;
        let value = write_system_time(&mut m, 0x1008, 0x2000, UNIX_EPOCH).unwrap();
        assert_eq!(value, 116_444_736_000_000_000);
        assert_eq!(
            m.memory.read::<8>(GuestAddr(0x1008), 8).unwrap(),
            value.to_be_bytes()
        );
        assert_eq!(m.memory.read::<8>(GuestAddr(0x1000), 8).unwrap(), [0xa5; 8]);
        assert_eq!(m.memory.read::<8>(GuestAddr(0x1010), 8).unwrap(), [0xa5; 8]);
        let expected = m.memory.read::<24>(GuestAddr(0x1000), 8).unwrap();
        for address in [0, 0x1001, 0x1018, 0xffff_fff8] {
            assert!(write_system_time(&mut m, address, 0x2000, UNIX_EPOCH).is_err());
            assert_eq!(m.memory.read::<24>(GuestAddr(0x1000), 8).unwrap(), expected);
            assert_eq!(m.ctx.gpr[3], 0x12345678);
        }
    }

    #[test]
    fn production_query_reads_the_host_wall_clock() {
        let mut m = Machine::default();
        m.memory.map(GuestAddr(0x1000), vec![0; 8]).unwrap();
        let before = file_time(SystemTime::now()).unwrap();
        let observed = query_system_time(&mut m, 0x1000, 0x2000).unwrap();
        let after = file_time(SystemTime::now()).unwrap();
        assert!((before.min(after)..=before.max(after)).contains(&observed));
        assert_eq!(m.memory.load_u64(GuestAddr(0x1000)).unwrap(), observed);
    }
}
