//! Sparse guest thread queries and uncontended critical sections.
//! No scheduler, host thread identity, waiter wakeup or DPC execution is assumed.
use ppc_runtime::{Fault, GuestAddr, Machine};

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

fn field(base: u32, offset: u32, target: u32) -> Result<GuestAddr, Fault> {
    base.checked_add(offset)
        .map(GuestAddr)
        .ok_or_else(|| unavailable(target))
}

pub(crate) fn current_thread(machine: &Machine, target: u32) -> Result<u32, Fault> {
    let pcr = u32::try_from(machine.ctx.gpr[13]).map_err(|_| unavailable(target))?;
    if pcr == 0 {
        return Err(unavailable(target));
    }
    if machine.memory.load_u32(field(pcr, 0x150, target)?)? != 0 {
        return Err(unavailable(target));
    }
    let thread = machine.memory.load_u32(field(pcr, 0x100, target)?)?;
    if thread == 0 || !thread.is_multiple_of(4) {
        return Err(unavailable(target));
    }
    // Require an explicitly mapped, recognized process type in that object.
    let [process_type] = machine.memory.read(field(thread, 0x73, target)?, 1)?;
    if process_type > 2 {
        return Err(unavailable(target));
    }
    Ok(thread)
}

pub fn current_process_type(machine: &Machine, target: u32) -> Result<u32, Fault> {
    let thread = current_thread(machine, target)?;
    let [value] = machine.memory.read(field(thread, 0x73, target)?, 1)?;
    Ok(u32::from(value))
}

/// This guest API is void; callers must not synthesize a return status in r3.
pub fn initialize_critical_section(machine: &mut Machine, address: u32) -> Result<(), Fault> {
    initialize_section(machine, address, 0)
}

fn initialize_section(machine: &mut Machine, address: u32, spin_units: u8) -> Result<(), Fault> {
    let mut bytes: [u8; 28] = machine.memory.read(GuestAddr(address), 4)?;
    bytes[0] = 1; // auto-reset event type
    bytes[1] = spin_units;
    bytes[4..8].fill(0); // signal state
    bytes[16..20].copy_from_slice(&(-1_i32).to_be_bytes());
    bytes[20..28].fill(0); // recursion count and guest KTHREAD owner
    // Size/inserted/list bytes are not written by the observed initialization API.
    machine.memory.write(GuestAddr(address), bytes, 4)
}

/// Console layout packs the rounded-up count in units of 256 into one byte.
/// The reached count is ten. Overflow of the rounding addition remains outside
/// the verified contract; no desktop critical-section layout is substituted.
pub fn initialize_critical_section_with_spin(
    machine: &mut Machine,
    address: u32,
    spin_count: u32,
    target: u32,
) -> Result<u32, Fault> {
    let rounded = spin_count
        .checked_add(255)
        .ok_or_else(|| unavailable(target))?
        >> 8;
    initialize_section(machine, address, rounded.min(255) as u8)?;
    Ok(0)
}

pub(crate) fn section(machine: &Machine, address: u32, target: u32) -> Result<[u8; 28], Fault> {
    let bytes: [u8; 28] = machine.memory.read(GuestAddr(address), 4)?;
    if bytes[0] != 1 || bytes[4..8] != [0; 4] {
        return Err(unavailable(target));
    }
    Ok(bytes)
}

pub(crate) fn word(bytes: &[u8; 28], offset: usize) -> u32 {
    u32::from_be_bytes(bytes[offset..offset + 4].try_into().expect("fixed field"))
}

/// Execute the no-waiter, single-current-thread ownership transitions.
/// Any contention or unverified state faults before changing guest memory.
pub fn enter_critical_section(
    machine: &mut Machine,
    address: u32,
    target: u32,
) -> Result<(), Fault> {
    let thread = current_thread(machine, target)?;
    let mut bytes = section(machine, address, target)?;
    let lock = word(&bytes, 16) as i32;
    let recursion = word(&bytes, 20) as i32;
    let owner = word(&bytes, 24);
    let next = if lock == -1 && recursion == 0 && owner == 0 {
        1_i32
    } else if owner == thread && recursion > 0 && lock == recursion - 1 {
        recursion
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?
    } else {
        return Err(unavailable(target));
    };
    bytes[16..20].copy_from_slice(&(next - 1).to_be_bytes());
    bytes[20..24].copy_from_slice(&next.to_be_bytes());
    bytes[24..28].copy_from_slice(&thread.to_be_bytes());
    machine.memory.write(GuestAddr(address), bytes, 4)
}

pub fn leave_critical_section(
    machine: &mut Machine,
    address: u32,
    target: u32,
) -> Result<(), Fault> {
    let thread = current_thread(machine, target)?;
    let mut bytes = section(machine, address, target)?;
    let lock = word(&bytes, 16) as i32;
    let recursion = word(&bytes, 20) as i32;
    if word(&bytes, 24) != thread || recursion <= 0 || lock != recursion - 1 {
        return Err(unavailable(target));
    }
    let next = recursion - 1;
    bytes[16..20].copy_from_slice(&(next - 1).to_be_bytes());
    bytes[20..24].copy_from_slice(&next.to_be_bytes());
    if next == 0 {
        bytes[24..28].fill(0);
    }
    machine.memory.write(GuestAddr(address), bytes, 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    const PCR: u32 = 0x1000;
    const THREAD: u32 = 0x2000;
    const CS: u32 = 0x3000;
    const TARGET: u32 = 0x4000;

    fn fixture() -> Machine {
        let mut machine = Machine::default();
        machine.ctx.gpr[13] = u64::from(PCR);
        machine
            .memory
            .map(GuestAddr(PCR + 0x100), THREAD.to_be_bytes().to_vec())
            .unwrap();
        machine
            .memory
            .map(GuestAddr(PCR + 0x150), vec![0; 4])
            .unwrap();
        machine
            .memory
            .map(GuestAddr(THREAD + 0x73), vec![1])
            .unwrap();
        machine.memory.map(GuestAddr(CS), vec![0x5a; 28]).unwrap();
        machine
    }
    fn bytes(machine: &Machine) -> [u8; 28] {
        machine.memory.read(GuestAddr(CS), 4).unwrap()
    }

    #[test]
    fn process_query_reads_sparse_guest_state_and_rejects_dpc() {
        let mut machine = fixture();
        assert_eq!(current_process_type(&machine, TARGET), Ok(1));
        machine
            .memory
            .write(GuestAddr(THREAD + 0x73), [2], 1)
            .unwrap();
        assert_eq!(current_process_type(&machine, TARGET), Ok(2));
        machine.memory.store_u32(GuestAddr(PCR + 0x150), 1).unwrap();
        assert_eq!(
            current_process_type(&machine, TARGET),
            Err(unavailable(TARGET))
        );
        machine.ctx.gpr[13] = 0;
        assert_eq!(
            current_process_type(&machine, TARGET),
            Err(unavailable(TARGET))
        );
    }

    #[test]
    fn initialization_preserves_unestablished_dispatcher_fields() {
        let mut machine = fixture();
        machine.ctx.gpr[3] = 0x12345678;
        initialize_critical_section(&mut machine, CS).unwrap();
        let data = bytes(&machine);
        assert_eq!(&data[0..2], &[1, 0]);
        assert_eq!(&data[2..4], &[0x5a; 2]);
        assert_eq!(&data[4..8], &[0; 4]);
        assert_eq!(&data[8..16], &[0x5a; 8]);
        assert_eq!(word(&data, 16), u32::MAX);
        assert_eq!(&data[20..28], &[0; 8]);
        assert_eq!(machine.ctx.gpr[3], 0x12345678);
    }

    #[test]
    fn recursive_ownership_round_trip_preserves_dispatcher_bytes() {
        let mut machine = fixture();
        initialize_critical_section(&mut machine, CS).unwrap();
        let initial = bytes(&machine);
        enter_critical_section(&mut machine, CS, TARGET).unwrap();
        enter_critical_section(&mut machine, CS, TARGET).unwrap();
        assert_eq!(word(&bytes(&machine), 16), 1);
        assert_eq!(word(&bytes(&machine), 20), 2);
        assert_eq!(word(&bytes(&machine), 24), THREAD);
        leave_critical_section(&mut machine, CS, TARGET).unwrap();
        assert_eq!(word(&bytes(&machine), 20), 1);
        leave_critical_section(&mut machine, CS, TARGET).unwrap();
        assert_eq!(bytes(&machine), initial);
    }

    #[test]
    fn spin_count_quantization_preserves_the_rest_of_the_section() {
        for (count, packed) in [
            (0, 0),
            (10, 1),
            (255, 1),
            (256, 1),
            (257, 2),
            (65280, 255),
            (65281, 255),
            (u32::MAX - 255, 255),
        ] {
            let mut machine = fixture();
            assert_eq!(
                initialize_critical_section_with_spin(&mut machine, CS, count, TARGET),
                Ok(0)
            );
            let initial = bytes(&machine);
            assert_eq!(initial[1], packed);
            assert_eq!(&initial[2..4], &[0x5a; 2]);
            assert_eq!(&initial[8..16], &[0x5a; 8]);
            enter_critical_section(&mut machine, CS, TARGET).unwrap();
            leave_critical_section(&mut machine, CS, TARGET).unwrap();
            assert_eq!(bytes(&machine), initial);
        }
    }

    #[test]
    fn unsupported_spin_rounding_and_bad_output_do_not_write() {
        let mut machine = fixture();
        let initial = bytes(&machine);
        assert!(initialize_critical_section_with_spin(&mut machine, CS, u32::MAX, TARGET).is_err());
        assert!(initialize_critical_section_with_spin(&mut machine, CS + 4, 10, TARGET).is_err());
        assert_eq!(bytes(&machine), initial);
    }

    #[test]
    fn contention_wrong_owner_and_waiters_fault_without_mutation() {
        let mut machine = fixture();
        initialize_critical_section(&mut machine, CS).unwrap();
        enter_critical_section(&mut machine, CS, TARGET).unwrap();
        machine
            .memory
            .store_u32(GuestAddr(CS + 24), THREAD + 4)
            .unwrap();
        let contended = bytes(&machine);
        assert!(enter_critical_section(&mut machine, CS, TARGET).is_err());
        assert!(leave_critical_section(&mut machine, CS, TARGET).is_err());
        assert_eq!(bytes(&machine), contended);
        machine
            .memory
            .store_u32(GuestAddr(CS + 24), THREAD)
            .unwrap();
        machine.memory.store_u32(GuestAddr(CS + 16), 1).unwrap();
        let waiting = bytes(&machine);
        assert!(enter_critical_section(&mut machine, CS, TARGET).is_err());
        assert!(leave_critical_section(&mut machine, CS, TARGET).is_err());
        assert_eq!(bytes(&machine), waiting);
    }

    #[test]
    fn recursion_overflow_and_uninitialized_state_are_unchanged() {
        let mut machine = fixture();
        let initial = bytes(&machine);
        assert!(enter_critical_section(&mut machine, CS, TARGET).is_err());
        assert_eq!(bytes(&machine), initial);
        initialize_critical_section(&mut machine, CS).unwrap();
        machine
            .memory
            .store_u32(GuestAddr(CS + 16), i32::MAX as u32 - 1)
            .unwrap();
        machine
            .memory
            .store_u32(GuestAddr(CS + 20), i32::MAX as u32)
            .unwrap();
        machine
            .memory
            .store_u32(GuestAddr(CS + 24), THREAD)
            .unwrap();
        let full = bytes(&machine);
        assert!(enter_critical_section(&mut machine, CS, TARGET).is_err());
        assert_eq!(bytes(&machine), full);
    }

    #[test]
    fn missing_thread_fields_and_bad_section_pointer_do_not_modify_memory() {
        let mut machine = fixture();
        initialize_critical_section(&mut machine, CS).unwrap();
        let initial = bytes(&machine);
        assert!(initialize_critical_section(&mut machine, CS + 1).is_err());
        assert!(initialize_critical_section(&mut machine, u32::MAX - 3).is_err());
        machine
            .memory
            .store_u32(GuestAddr(PCR + 0x100), 0x6000)
            .unwrap();
        assert!(enter_critical_section(&mut machine, CS, TARGET).is_err());
        assert_eq!(bytes(&machine), initial);
    }
}
