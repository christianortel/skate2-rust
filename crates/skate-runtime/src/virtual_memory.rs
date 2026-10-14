//! Native ownership of the observed large-page heap reservation/commit subset.
//! Reserved pages have no GuestMemory mapping until committed. This does not
//! implement protect/free/query, arbitrary flags, or a complete NT VM contract.
use ppc_runtime::{Fault, GuestAddr, Machine};

const PAGE_BYTES: u32 = 64 * 1024;
const ARENA_START: u32 = 0x1000_0000;
const ARENA_END: u32 = 0x6000_0000;
const RESERVE_HEAP_LARGE: u32 = 0x6000_2000;
const COMMIT_HEAP_LARGE: u32 = 0x6000_1000;
const PAGE_READWRITE: u32 = 4;
const STATUS_SUCCESS: u32 = 0;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_NO_MEMORY: u32 = 0xc000_0017;

#[derive(Debug)]
struct Reservation {
    base: u32,
    size: u32,
    committed: Vec<bool>,
}

/// This development allocator chooses deterministic guest addresses. They are
/// offsets into owned Rust buffers, never dereferenceable host pointers.
#[derive(Debug)]
pub struct NativeVirtualMemory {
    reservations: Vec<Reservation>,
    reserved_bytes: u64,
    committed_bytes: u64,
    reserve_limit: u64,
    commit_limit: u64,
}

impl Default for NativeVirtualMemory {
    fn default() -> Self {
        Self {
            reservations: Vec::new(),
            reserved_bytes: 0,
            committed_bytes: 0,
            // Explicit research resource limits, not the console's limits.
            reserve_limit: 256 * 1024 * 1024,
            commit_limit: 128 * 1024 * 1024,
        }
    }
}

impl NativeVirtualMemory {
    /// Arguments are BaseAddress*, RegionSize*, AllocationType, Protect,
    /// DebugMemory in guest order. Scalar pointers are checked before any
    /// allocator/memory mutation. Unexplored forms fail as unavailable.
    pub fn allocate(
        &mut self,
        machine: &mut Machine,
        args: [u32; 5],
        target: u32,
    ) -> Result<u32, Fault> {
        let [base_ptr, size_ptr, flags, protection, debug] = args;
        if flags != RESERVE_HEAP_LARGE && flags != COMMIT_HEAP_LARGE {
            return Err(Fault::ServiceUnavailable { target });
        }
        if protection != PAGE_READWRITE || debug != 0 {
            return Err(Fault::ServiceUnavailable { target });
        }
        if base_ptr == 0 || size_ptr == 0 {
            return Ok(STATUS_INVALID_PARAMETER);
        }
        if base_ptr == size_ptr {
            // Aliasing output cells have no verified contract in this subset.
            return Err(Fault::ServiceUnavailable { target });
        }
        machine.memory.validate_range(GuestAddr(base_ptr), 4, 4)?;
        machine.memory.validate_range(GuestAddr(size_ptr), 4, 4)?;
        let base = machine.memory.load_u32(GuestAddr(base_ptr))?;
        let size = machine.memory.load_u32(GuestAddr(size_ptr))?;
        if size == 0 {
            return Ok(STATUS_INVALID_PARAMETER);
        }
        // Negative size encodings occur in some software, but their behavior
        // is outside the observed positive-size startup contract.
        if size > i32::MAX as u32 {
            return Err(Fault::ServiceUnavailable { target });
        }
        let rounded = u64::from(size).div_ceil(u64::from(PAGE_BYTES)) * u64::from(PAGE_BYTES);
        let rounded = match u32::try_from(rounded) {
            Ok(size) => size,
            Err(_) => return Ok(STATUS_NO_MEMORY),
        };
        let address = if flags == RESERVE_HEAP_LARGE {
            if base != 0 {
                return Err(Fault::ServiceUnavailable { target });
            }
            match self.reserve(machine, rounded) {
                Some(address) => address,
                None => return Ok(STATUS_NO_MEMORY),
            }
        } else {
            if base == 0 || !base.is_multiple_of(PAGE_BYTES) {
                return Err(Fault::ServiceUnavailable { target });
            }
            match self.commit(machine, base, rounded)? {
                STATUS_SUCCESS => base,
                status => return Ok(status),
            }
        };
        // All mappings are currently read/write; validation above guarantees
        // these writes remain valid because this service never unmaps memory.
        machine.memory.store_u32(GuestAddr(base_ptr), address)?;
        machine.memory.store_u32(GuestAddr(size_ptr), rounded)?;
        Ok(STATUS_SUCCESS)
    }

    fn reserve(&mut self, machine: &Machine, size: u32) -> Option<u32> {
        if self.reserved_bytes + u64::from(size) > self.reserve_limit
            || self.reservations.len() >= 4096
        {
            return None;
        }
        let mut chosen = None;
        for address in (ARENA_START..ARENA_END).step_by(PAGE_BYTES as usize) {
            let end = u64::from(address) + u64::from(size);
            if end > u64::from(ARENA_END) {
                break;
            }
            if self.reservations.iter().any(|reservation| {
                u64::from(address) < u64::from(reservation.base) + u64::from(reservation.size)
                    && end > u64::from(reservation.base)
            }) || !machine
                .memory
                .range_is_unmapped(GuestAddr(address), size as usize)
            {
                continue;
            }
            chosen = Some(address);
            break;
        }
        let address = chosen?;
        let mut committed = Vec::new();
        let pages = (size / PAGE_BYTES) as usize;
        committed.try_reserve_exact(pages).ok()?;
        committed.resize(pages, false);
        self.reservations.try_reserve(1).ok()?;
        self.reservations.push(Reservation {
            base: address,
            size,
            committed,
        });
        self.reserved_bytes += u64::from(size);
        Some(address)
    }

    fn commit(&mut self, machine: &mut Machine, base: u32, size: u32) -> Result<u32, Fault> {
        let end = u64::from(base) + u64::from(size);
        let Some(index) = self.reservations.iter().position(|reservation| {
            base >= reservation.base
                && end <= u64::from(reservation.base) + u64::from(reservation.size)
        }) else {
            return Ok(STATUS_INVALID_PARAMETER);
        };
        let reservation = &self.reservations[index];
        let first = ((base - reservation.base) / PAGE_BYTES) as usize;
        let count = (size / PAGE_BYTES) as usize;
        let missing = reservation.committed[first..first + count]
            .iter()
            .filter(|&&committed| !committed)
            .count();
        let added_bytes = missing as u64 * u64::from(PAGE_BYTES);
        if self.committed_bytes + added_bytes > self.commit_limit {
            return Ok(STATUS_NO_MEMORY);
        }
        // Validate every page before allocating or installing any of them.
        for page in first..first + count {
            let address = reservation.base + page as u32 * PAGE_BYTES;
            if reservation.committed[page] {
                machine.memory.validate_range(
                    GuestAddr(address),
                    PAGE_BYTES as usize,
                    PAGE_BYTES,
                )?;
            } else if !machine
                .memory
                .range_is_unmapped(GuestAddr(address), PAGE_BYTES as usize)
            {
                return Ok(STATUS_NO_MEMORY);
            }
        }
        let mut regions = Vec::new();
        if regions.try_reserve_exact(missing).is_err() {
            return Ok(STATUS_NO_MEMORY);
        }
        for page in first..first + count {
            if reservation.committed[page] {
                continue;
            }
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(PAGE_BYTES as usize).is_err() {
                return Ok(STATUS_NO_MEMORY);
            }
            bytes.resize(PAGE_BYTES as usize, 0);
            regions.push((
                GuestAddr(reservation.base + page as u32 * PAGE_BYTES),
                bytes,
            ));
        }
        if !regions.is_empty() && machine.memory.map_regions_atomic(regions).is_err() {
            return Ok(STATUS_NO_MEMORY);
        }
        self.reservations[index].committed[first..first + count].fill(true);
        self.committed_bytes += added_bytes;
        Ok(STATUS_SUCCESS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CELLS: u32 = 0x1000;
    const TARGET: u32 = 0x2000;

    fn fixture() -> (Machine, NativeVirtualMemory) {
        let mut machine = Machine::default();
        machine.memory.map(GuestAddr(CELLS), vec![0; 16]).unwrap();
        (machine, NativeVirtualMemory::default())
    }
    fn call(
        machine: &mut Machine,
        vm: &mut NativeVirtualMemory,
        base: u32,
        size: u32,
        flags: u32,
    ) -> Result<u32, Fault> {
        machine.memory.store_u32(GuestAddr(CELLS), base).unwrap();
        machine
            .memory
            .store_u32(GuestAddr(CELLS + 4), size)
            .unwrap();
        vm.allocate(
            machine,
            [CELLS, CELLS + 4, flags, PAGE_READWRITE, 0],
            TARGET,
        )
    }
    #[test]
    fn reserve_is_inaccessible_and_repeat_commit_preserves_bytes() {
        let (mut machine, mut vm) = fixture();
        assert_eq!(
            call(&mut machine, &mut vm, 0, 4096, RESERVE_HEAP_LARGE),
            Ok(0)
        );
        let base = machine.memory.load_u32(GuestAddr(CELLS)).unwrap();
        assert_eq!(
            machine.memory.load_u32(GuestAddr(CELLS + 4)).unwrap(),
            PAGE_BYTES
        );
        assert!(machine.memory.load_u32(GuestAddr(base)).is_err());
        assert_eq!(
            call(&mut machine, &mut vm, base, 4096, COMMIT_HEAP_LARGE),
            Ok(0)
        );
        assert_eq!(machine.memory.load_u32(GuestAddr(base)).unwrap(), 0);
        machine
            .memory
            .store_u32(GuestAddr(base), 0x12345678)
            .unwrap();
        assert_eq!(
            call(&mut machine, &mut vm, base, PAGE_BYTES, COMMIT_HEAP_LARGE),
            Ok(0)
        );
        assert_eq!(
            machine.memory.load_u32(GuestAddr(base)).unwrap(),
            0x12345678
        );
        assert_eq!(vm.committed_bytes, u64::from(PAGE_BYTES));
    }
    #[test]
    fn partial_commit_leaves_other_pages_unmapped_and_preserves_overlap() {
        let (mut machine, mut vm) = fixture();
        call(&mut machine, &mut vm, 0, PAGE_BYTES * 3, RESERVE_HEAP_LARGE).unwrap();
        let base = machine.memory.load_u32(GuestAddr(CELLS)).unwrap();
        call(
            &mut machine,
            &mut vm,
            base + PAGE_BYTES,
            PAGE_BYTES,
            COMMIT_HEAP_LARGE,
        )
        .unwrap();
        machine
            .memory
            .store_u32(GuestAddr(base + PAGE_BYTES), 9)
            .unwrap();
        assert!(machine.memory.load_u32(GuestAddr(base)).is_err());
        assert!(
            machine
                .memory
                .load_u32(GuestAddr(base + PAGE_BYTES * 2))
                .is_err()
        );
        call(
            &mut machine,
            &mut vm,
            base,
            PAGE_BYTES * 2,
            COMMIT_HEAP_LARGE,
        )
        .unwrap();
        assert_eq!(machine.memory.load_u32(GuestAddr(base)).unwrap(), 0);
        assert_eq!(
            machine
                .memory
                .load_u32(GuestAddr(base + PAGE_BYTES))
                .unwrap(),
            9
        );
    }
    #[test]
    fn invalid_output_and_unsupported_forms_never_allocate() {
        let (mut machine, mut vm) = fixture();
        machine
            .memory
            .store_u32(GuestAddr(CELLS + 4), PAGE_BYTES)
            .unwrap();
        for args in [
            [CELLS, 0x3000, RESERVE_HEAP_LARGE, 4, 0],
            [CELLS, CELLS + 5, RESERVE_HEAP_LARGE, 4, 0],
            [CELLS, CELLS, RESERVE_HEAP_LARGE, 4, 0],
            [CELLS, CELLS + 4, 0x60003000, 4, 0],
            [CELLS, CELLS + 4, RESERVE_HEAP_LARGE, 2, 0],
            [CELLS, CELLS + 4, RESERVE_HEAP_LARGE, 4, 1],
        ] {
            assert!(vm.allocate(&mut machine, args, TARGET).is_err());
            assert!(vm.reservations.is_empty());
            assert_eq!(machine.memory.load_u32(GuestAddr(CELLS)).unwrap(), 0);
        }
        assert_eq!(
            vm.allocate(
                &mut machine,
                [0, CELLS + 4, RESERVE_HEAP_LARGE, 4, 0],
                TARGET
            ),
            Ok(STATUS_INVALID_PARAMETER)
        );
        assert_eq!(
            call(&mut machine, &mut vm, 0, 0, RESERVE_HEAP_LARGE),
            Ok(STATUS_INVALID_PARAMETER)
        );
    }
    #[test]
    fn existing_mapping_is_skipped_and_conflict_prevents_partial_commit() {
        let (mut machine, mut vm) = fixture();
        machine
            .memory
            .map(GuestAddr(ARENA_START + 3), vec![7])
            .unwrap();
        call(&mut machine, &mut vm, 0, PAGE_BYTES * 2, RESERVE_HEAP_LARGE).unwrap();
        let base = machine.memory.load_u32(GuestAddr(CELLS)).unwrap();
        assert_eq!(base, ARENA_START + PAGE_BYTES);
        machine
            .memory
            .map(GuestAddr(base + PAGE_BYTES), vec![8; 4])
            .unwrap();
        assert_eq!(
            call(
                &mut machine,
                &mut vm,
                base,
                PAGE_BYTES * 2,
                COMMIT_HEAP_LARGE
            ),
            Ok(STATUS_NO_MEMORY)
        );
        assert!(machine.memory.load_u32(GuestAddr(base)).is_err());
        assert_eq!(
            machine
                .memory
                .load_u32(GuestAddr(base + PAGE_BYTES))
                .unwrap(),
            0x08080808
        );
        assert_eq!(vm.committed_bytes, 0);
    }
    #[test]
    fn limits_and_out_of_reservation_commit_leave_state_unchanged() {
        let (mut machine, mut vm) = fixture();
        vm.reserve_limit = u64::from(PAGE_BYTES * 2);
        vm.commit_limit = u64::from(PAGE_BYTES);
        assert_eq!(
            call(&mut machine, &mut vm, 0, PAGE_BYTES * 3, RESERVE_HEAP_LARGE),
            Ok(STATUS_NO_MEMORY)
        );
        assert!(vm.reservations.is_empty());
        call(&mut machine, &mut vm, 0, PAGE_BYTES * 2, RESERVE_HEAP_LARGE).unwrap();
        let base = machine.memory.load_u32(GuestAddr(CELLS)).unwrap();
        assert_eq!(
            call(
                &mut machine,
                &mut vm,
                base,
                PAGE_BYTES * 2,
                COMMIT_HEAP_LARGE
            ),
            Ok(STATUS_NO_MEMORY)
        );
        assert!(machine.memory.load_u32(GuestAddr(base)).is_err());
        assert_eq!(
            call(
                &mut machine,
                &mut vm,
                base + PAGE_BYTES,
                PAGE_BYTES * 2,
                COMMIT_HEAP_LARGE
            ),
            Ok(STATUS_INVALID_PARAMETER)
        );
        assert_eq!(vm.committed_bytes, 0);
    }
}
