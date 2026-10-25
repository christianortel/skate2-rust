//! Native ownership of observed virtual and physical allocation subsets.
//! Reserved pages have no GuestMemory mapping until committed. Statistics
//! describe this runtime's enforced budget, never host RAM or console counters.
//! This does not implement virtual protect/free, aliases or a complete NT VM API.
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;

const PAGE_BYTES: u32 = 64 * 1024;
const ARENA_START: u32 = 0x1000_0000;
const ARENA_END: u32 = 0x6000_0000;
const RESERVE_HEAP_LARGE: u32 = 0x6000_2000;
const COMMIT_HEAP_LARGE: u32 = 0x6000_1000;
const COMMIT_LARGE: u32 = 0x2000_1000;
const ACCOUNTING_PAGE_BYTES: u32 = 4096;
const PAGE_READWRITE: u32 = 4;
const STATUS_SUCCESS: u32 = 0;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_NO_MEMORY: u32 = 0xc000_0017;
const PHYSICAL_CPU_BASE: u32 = 0xa000_0000;
const PHYSICAL_SPAN: u32 = 0x2000_0000;
const PHYSICAL_PROTECTION: u32 = 0x2000_0404;
// Exact original graphics scratch-buffer request reached at 82C72270.
// This is a native CPU-memory policy, not host write-combined or GPU memory.
const SMALL_GRAPHICS_BUFFER: [u32; 6] = [0, 4800, 0x404, 0, u32::MAX, 32];

/// An owned ordinary-RAM allocation identity, not a host physical address,
/// pinned buffer, cache-mode guarantee, GPU resource or address alias.
/// Reusing a freed CPU address produces a new monotonically increasing ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PhysicalAllocationSnapshot {
    pub id: u64,
    pub cpu_base: u32,
    pub logical_offset: u32,
    pub size: u32,
    /// Original requested attributes; not protection applied to the host Vec.
    pub protection: u32,
}

#[derive(Debug)]
struct Reservation {
    base: u32,
    size: u32,
    committed: Vec<bool>,
    heap: bool,
}

/// This development allocator chooses deterministic guest addresses. They are
/// offsets into owned Rust buffers, never dereferenceable host pointers.
#[derive(Debug)]
pub struct NativeVirtualMemory {
    reservations: Vec<Reservation>,
    physical_allocations: Vec<PhysicalAllocationSnapshot>,
    next_physical_id: u64,
    reserved_bytes: u64,
    committed_bytes: u64,
    reserve_limit: u64,
    commit_limit: u64,
    image_range: Option<(u32, u64)>,
    stack_range: Option<(u32, u64)>,
}

impl Default for NativeVirtualMemory {
    fn default() -> Self {
        Self {
            reservations: Vec::new(),
            physical_allocations: Vec::new(),
            next_physical_id: 1,
            reserved_bytes: 0,
            committed_bytes: 0,
            // Explicit research resource limits, not the console's limits.
            reserve_limit: 256 * 1024 * 1024,
            commit_limit: 512 * 1024 * 1024,
            image_range: None,
            stack_range: None,
        }
    }
}

impl NativeVirtualMemory {
    pub(super) fn validate_runtime_pages(
        &self,
        machine: &Machine,
        added_bytes: u64,
        target: u32,
    ) -> Result<(), Fault> {
        let counts = self
            .mapped_page_counts(machine)
            .ok_or(Fault::ServiceUnavailable { target })?;
        let current =
            counts.into_iter().map(u64::from).sum::<u64>() * u64::from(ACCOUNTING_PAGE_BYTES);
        if current
            .checked_add(added_bytes)
            .is_none_or(|bytes| bytes > self.commit_limit)
        {
            return Err(Fault::ServiceUnavailable { target });
        }
        Ok(())
    }

    pub fn for_title(image_base: u32, image_size: u32, stack_base: u32, stack_size: u32) -> Self {
        Self {
            image_range: Some((image_base, u64::from(image_base) + u64::from(image_size))),
            stack_range: Some((stack_base, u64::from(stack_base) + u64::from(stack_size))),
            ..Self::default()
        }
    }

    pub(super) fn initial_stack_contains(&self, address: u32, bytes: usize) -> bool {
        self.stack_range.is_some_and(|(base, end)| {
            bytes != 0
                && address >= base
                && u64::from(address)
                    .checked_add(bytes as u64)
                    .is_some_and(|span_end| span_end <= end && span_end <= 1_u64 << 32)
        })
    }

    // The sparse module/thread fields can share pages. Charge their union,
    // rather than rounding each individual mapping and counting it twice.
    // Counts are image, stack, flagged heap, other virtual and physical pages.
    fn mapped_page_counts(&self, machine: &Machine) -> Option<[u32; 5]> {
        let mut intervals = Vec::new();
        intervals
            .try_reserve_exact(machine.memory.regions().count())
            .ok()?;
        for (address, bytes) in machine.memory.regions() {
            if bytes.is_empty() {
                continue;
            }
            let first = address.0 / ACCOUNTING_PAGE_BYTES;
            let end = (u64::from(address.0) + bytes.len() as u64)
                .div_ceil(u64::from(ACCOUNTING_PAGE_BYTES));
            intervals.push((first, end as u32));
        }
        intervals.sort_unstable();
        let mut counts = [0; 5];
        let mut next = 0;
        for (first, end) in intervals {
            // Sorted intervals visit every mapped page exactly once, without
            // allocating an infallible tree node for each page.
            for page in first.max(next)..end {
                let address = page * ACCOUNTING_PAGE_BYTES;
                let in_range = |range: Option<(u32, u64)>| {
                    range.is_some_and(|(base, end)| address >= base && u64::from(address) < end)
                };
                let category = if self.physical_allocations.iter().any(|allocation| {
                    address >= allocation.cpu_base
                        && u64::from(address)
                            < u64::from(allocation.cpu_base) + u64::from(allocation.size)
                }) {
                    4
                } else if in_range(self.image_range) {
                    0
                } else if in_range(self.stack_range) {
                    1
                } else if self.reservations.iter().any(|r| {
                    r.heap
                        && address >= r.base
                        && u64::from(address) < u64::from(r.base) + u64::from(r.size)
                        && r.committed[((address - r.base) / PAGE_BYTES) as usize]
                }) {
                    2
                } else {
                    3
                };
                counts[category] += 1;
            }
            next = next.max(end);
        }
        Some(counts)
    }

    /// The published 104-byte MMSTATISTICS layout carries native accounting:
    /// a 512 MiB mapped-page budget and a 256 MiB reservation quota. Categories
    /// with no corresponding native allocations are zero. No console snapshot
    /// or host physical address is invented. Unsupported sizes fault unchanged.
    pub fn query_statistics(
        &self,
        machine: &mut Machine,
        output: u32,
        target: u32,
    ) -> Result<u32, Fault> {
        if output == 0 || machine.memory.load_u32(GuestAddr(output))? != 104 {
            return Err(Fault::ServiceUnavailable { target });
        }
        machine.memory.validate_range(GuestAddr(output), 104, 4)?;
        let counts = self
            .mapped_page_counts(machine)
            .ok_or(Fault::ServiceUnavailable { target })?;
        let used: u32 = counts.iter().sum();
        let total = u32::try_from(self.commit_limit / u64::from(ACCOUNTING_PAGE_BYTES))
            .map_err(|_| Fault::ServiceUnavailable { target })?;
        let available = total
            .checked_sub(used)
            .ok_or(Fault::ServiceUnavailable { target })?;
        let reserved =
            u32::try_from(self.reserved_bytes).map_err(|_| Fault::ServiceUnavailable { target })?;
        let virtual_limit =
            u32::try_from(self.reserve_limit).map_err(|_| Fault::ServiceUnavailable { target })?;
        let mut words = [0_u32; 26];
        words[0] = 104;
        words[1] = total;
        words[3] = available;
        words[4] = virtual_limit;
        words[5] = reserved;
        words[6] = counts[4];
        words[8] = counts[1];
        words[9] = counts[0];
        words[10] = counts[2];
        words[11] = counts[3];
        words[25] = total
            .checked_sub(1)
            .ok_or(Fault::ServiceUnavailable { target })?;
        let mut bytes = [0_u8; 104];
        for (word, out) in words.iter().zip(bytes.as_chunks_mut::<4>().0.iter_mut()) {
            out.copy_from_slice(&word.to_be_bytes());
        }
        machine.memory.write(GuestAddr(output), bytes, 4)?;
        Ok(STATUS_SUCCESS)
    }

    pub fn physical_allocation_snapshot(
        &self,
        cpu_base: u32,
    ) -> Option<PhysicalAllocationSnapshot> {
        self.physical_allocations
            .iter()
            .find(|allocation| allocation.cpu_base == cpu_base)
            .copied()
    }

    /// Own one zeroed CPU buffer for the observed 64 KiB allocation form or
    /// the exact 4,800-byte graphics scratch-buffer request. The latter's
    /// requested 32-byte alignment is satisfied by our 64 KiB placement.
    /// Arguments are type, size, protection, lowest logical address, highest
    /// inclusive logical address and alignment. Alignment zero uses 64 KiB.
    /// The canonical CPU aperture is A0000000..C0000000; logical offsets are
    /// separate from those CPU addresses. Only the requested bytes are mapped;
    /// quota charges their full 4 KiB page extent. No physical mirror, host
    /// write-combine mode or GPU allocation is fabricated.
    /// A null result means genuine budget/address/storage exhaustion. Other
    /// unsupported forms fault before mutating mappings or ownership metadata.
    pub fn allocate_physical(
        &mut self,
        machine: &mut Machine,
        args: [u32; 6],
        target: u32,
    ) -> Result<u64, Fault> {
        let [kind, size, protection, lower, upper, alignment] = args;
        let large_form = kind == 0
            && protection == PHYSICAL_PROTECTION
            && matches!(alignment, 0 | PAGE_BYTES)
            && size != 0
            && size.is_multiple_of(PAGE_BYTES)
            && lower <= upper;
        if !large_form && args != SMALL_GRAPHICS_BUFFER {
            return Err(Fault::ServiceUnavailable { target });
        }
        let accounting_bytes = u64::from(size).div_ceil(u64::from(ACCOUNTING_PAGE_BYTES))
            * u64::from(ACCOUNTING_PAGE_BYTES);
        let Some(counts) = self.mapped_page_counts(machine) else {
            return Ok(0);
        };
        let mapped_bytes = u64::from(counts.iter().sum::<u32>()) * u64::from(ACCOUNTING_PAGE_BYTES);
        if mapped_bytes + accounting_bytes > self.commit_limit {
            return Ok(0);
        }
        let first = u64::from(lower).div_ceil(u64::from(PAGE_BYTES)) * u64::from(PAGE_BYTES);
        let last = u64::from(upper.min(PHYSICAL_SPAN - 1));
        let mut chosen = None;
        for logical in (first..=last).step_by(PAGE_BYTES as usize) {
            let end = logical + accounting_bytes;
            if end > last + 1 {
                break;
            }
            if self.physical_allocations.iter().any(|allocation| {
                logical < u64::from(allocation.logical_offset) + u64::from(allocation.size)
                    && end > u64::from(allocation.logical_offset)
            }) {
                continue;
            }
            let cpu_base = PHYSICAL_CPU_BASE + logical as u32;
            if machine
                .memory
                // Keep each charged page free of foreign mappings, including
                // the small buffer's unmapped tail. This makes the added
                // union-page charge exact without packing unrelated owners
                // into one accounting page.
                .range_is_unmapped(GuestAddr(cpu_base), accounting_bytes as usize)
            {
                chosen = Some((cpu_base, logical as u32));
                break;
            }
        }
        let Some((cpu_base, logical_offset)) = chosen else {
            return Ok(0);
        };
        let Some(next_id) = self.next_physical_id.checked_add(1) else {
            return Ok(0);
        };
        // Reserve all metadata and backing before installing anything. A whole
        // buffer also keeps checked scalar reads valid across 64 KiB boundaries.
        if self.physical_allocations.try_reserve(1).is_err() {
            return Ok(0);
        }
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(size as usize).is_err() {
            return Ok(0);
        }
        bytes.resize(size as usize, 0);
        let mut mappings = Vec::new();
        if mappings.try_reserve_exact(1).is_err() {
            return Ok(0);
        }
        mappings.push((GuestAddr(cpu_base), bytes));
        if machine.memory.map_regions_atomic(mappings).is_err() {
            return Ok(0);
        }
        self.physical_allocations.push(PhysicalAllocationSnapshot {
            id: self.next_physical_id,
            cpu_base,
            logical_offset,
            size,
            protection,
        });
        self.next_physical_id = next_id;
        // Native pointer policy: preserve the signed word address in the full
        // register. The following original MR. therefore sees a negative value
        // under either word or doubleword sign classification, and never zero.
        Ok(cpu_base as i32 as i64 as u64)
    }

    /// Release exactly one complete owned physical allocation. Interior,
    /// unknown and duplicate frees fault; failure preserves ownership metadata.
    /// The reached original caller consumes no return value.
    pub fn free_physical(
        &mut self,
        machine: &mut Machine,
        args: [u32; 2],
        target: u32,
    ) -> Result<(), Fault> {
        let [kind, cpu_base] = args;
        if kind != 0 {
            return Err(Fault::ServiceUnavailable { target });
        }
        let Some(index) = self
            .physical_allocations
            .iter()
            .position(|allocation| allocation.cpu_base == cpu_base)
        else {
            return Err(Fault::ServiceUnavailable { target });
        };
        let allocation = self.physical_allocations[index];
        machine
            .memory
            .unmap_exact(GuestAddr(cpu_base), allocation.size as usize)?;
        self.physical_allocations.remove(index);
        Ok(())
    }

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
        if !matches!(flags, RESERVE_HEAP_LARGE | COMMIT_HEAP_LARGE | COMMIT_LARGE) {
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
            match self.reserve(machine, rounded, true) {
                Some(address) => address,
                None => return Ok(STATUS_NO_MEMORY),
            }
        } else if flags == COMMIT_LARGE && base == 0 {
            // This reached form chooses and commits its own reservation. A
            // failed commit must not leak reservation metadata or output cells.
            let Some(address) = self.reserve(machine, rounded, false) else {
                return Ok(STATUS_NO_MEMORY);
            };
            let committed = self.commit(machine, address, rounded);
            if committed != Ok(STATUS_SUCCESS) {
                self.reservations.pop();
                self.reserved_bytes -= u64::from(rounded);
                return committed;
            }
            address
        } else {
            if flags == COMMIT_LARGE {
                return Err(Fault::ServiceUnavailable { target });
            }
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

    fn reserve(&mut self, machine: &Machine, size: u32, heap: bool) -> Option<u32> {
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
            heap,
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
        let Some(counts) = self.mapped_page_counts(machine) else {
            return Ok(STATUS_NO_MEMORY);
        };
        let mapped_bytes = u64::from(counts.iter().sum::<u32>()) * u64::from(ACCOUNTING_PAGE_BYTES);
        if mapped_bytes + added_bytes > self.commit_limit {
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

    #[test]
    fn child_runtime_pages_share_the_existing_process_commit_budget() {
        let mut machine = Machine::default();
        let vm = NativeVirtualMemory {
            commit_limit: 4 * 4096,
            ..NativeVirtualMemory::default()
        };
        machine
            .memory
            .map_regions_atomic(vec![
                (GuestAddr(0x1000), vec![0; 4]),
                (GuestAddr(0x1008), vec![0; 4]),
                (GuestAddr(0x8000), vec![0; 4096]),
            ])
            .unwrap();
        assert_eq!(
            vm.validate_runtime_pages(&machine, 2 * 4096, 0x1234),
            Ok(())
        );
        assert!(
            vm.validate_runtime_pages(&machine, 3 * 4096, 0x1234)
                .is_err()
        );
        assert!(
            vm.validate_runtime_pages(&machine, u64::MAX, 0x1234)
                .is_err()
        );
        assert_eq!(machine.memory.regions().count(), 3);
        assert_eq!(vm.committed_bytes, 0);
    }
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

    #[test]
    fn statistics_count_unique_pages_and_real_native_categories() {
        let (mut machine, _) = fixture();
        let mut vm = NativeVirtualMemory::for_title(0x2000, 4096, 0x4000, 8192);
        machine
            .memory
            .map(GuestAddr(0x1800), vec![0xa5; 112])
            .unwrap();
        machine
            .memory
            .map(GuestAddr(0x2000), vec![0; 4096])
            .unwrap();
        machine.memory.map(GuestAddr(0x4000), vec![0; 4]).unwrap();
        machine.memory.map(GuestAddr(0x4ffc), vec![0; 4]).unwrap();
        machine.memory.map(GuestAddr(0x5000), vec![0; 4]).unwrap();
        machine.memory.map(GuestAddr(0x6001), vec![0]).unwrap();
        call(&mut machine, &mut vm, 0, PAGE_BYTES * 2, RESERVE_HEAP_LARGE).unwrap();
        let base = machine.memory.load_u32(GuestAddr(CELLS)).unwrap();
        call(&mut machine, &mut vm, base, PAGE_BYTES, COMMIT_HEAP_LARGE).unwrap();
        machine.memory.store_u32(GuestAddr(0x1804), 104).unwrap();
        assert_eq!(vm.query_statistics(&mut machine, 0x1804, TARGET), Ok(0));
        let bytes = machine.memory.read::<104>(GuestAddr(0x1804), 4).unwrap();
        let words: Vec<_> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_be_bytes(*b))
            .collect();
        let mut expected = [0_u32; 26];
        expected[0] = 104;
        expected[1] = 131072;
        expected[3] = 131072 - 21;
        expected[4] = 256 * 1024 * 1024;
        expected[5] = PAGE_BYTES * 2;
        expected[8] = 2;
        expected[9] = 1;
        expected[10] = 16;
        expected[11] = 2;
        expected[25] = 131071;
        assert_eq!(words, expected);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x1800)).unwrap(),
            0xa5a5a5a5
        );
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x186c)).unwrap(),
            0xa5a5a5a5
        );
    }

    #[test]
    fn statistics_faults_preserve_all_output_bytes() {
        let (mut machine, vm) = fixture();
        machine
            .memory
            .map(GuestAddr(0x3000), vec![0xa5; 108])
            .unwrap();
        for size in [0, 100, 108, u32::MAX] {
            machine.memory.store_u32(GuestAddr(0x3000), size).unwrap();
            let before = machine.memory.read::<108>(GuestAddr(0x3000), 4).unwrap();
            assert_eq!(
                vm.query_statistics(&mut machine, 0x3000, TARGET),
                Err(Fault::ServiceUnavailable { target: TARGET })
            );
            assert_eq!(
                machine.memory.read::<108>(GuestAddr(0x3000), 4).unwrap(),
                before
            );
        }
        machine.memory.store_u32(GuestAddr(0x3008), 104).unwrap();
        let before = machine.memory.read::<108>(GuestAddr(0x3000), 4).unwrap();
        assert!(vm.query_statistics(&mut machine, 0x3008, TARGET).is_err());
        assert!(vm.query_statistics(&mut machine, 0x3001, TARGET).is_err());
        assert!(vm.query_statistics(&mut machine, 0, TARGET).is_err());
        assert_eq!(
            machine.memory.read::<108>(GuestAddr(0x3000), 4).unwrap(),
            before
        );
    }

    #[test]
    fn null_base_large_commit_allocates_zeroes_and_preserves_existing_reservation() {
        let (mut machine, mut vm) = fixture();
        call(&mut machine, &mut vm, 0, PAGE_BYTES * 2, RESERVE_HEAP_LARGE).unwrap();
        call(
            &mut machine,
            &mut vm,
            ARENA_START,
            PAGE_BYTES,
            COMMIT_HEAP_LARGE,
        )
        .unwrap();
        machine
            .memory
            .store_u32(GuestAddr(ARENA_START), 0x12345678)
            .unwrap();
        assert_eq!(
            call(&mut machine, &mut vm, 0, 16 * 1024 * 1024, COMMIT_LARGE),
            Ok(0)
        );
        assert_eq!(
            machine.memory.load_u32(GuestAddr(CELLS)).unwrap(),
            ARENA_START + PAGE_BYTES * 2
        );
        assert_eq!(
            machine.memory.load_u32(GuestAddr(CELLS + 4)).unwrap(),
            16 * 1024 * 1024
        );
        for (address, bytes) in machine
            .memory
            .regions()
            .filter(|(address, _)| address.0 >= ARENA_START + PAGE_BYTES * 2)
        {
            assert!(address.0 < ARENA_START + PAGE_BYTES * 2 + 16 * 1024 * 1024);
            assert!(bytes.iter().all(|&b| b == 0));
        }
        assert_eq!(
            machine.memory.load_u32(GuestAddr(ARENA_START)).unwrap(),
            0x12345678
        );
        assert!(
            machine
                .memory
                .load_u32(GuestAddr(ARENA_START + PAGE_BYTES))
                .is_err()
        );
        assert_eq!(
            vm.reserved_bytes,
            u64::from(PAGE_BYTES * 2 + 16 * 1024 * 1024)
        );
        assert_eq!(vm.committed_bytes, u64::from(PAGE_BYTES + 16 * 1024 * 1024));
        assert_eq!(vm.mapped_page_counts(&machine), Some([0, 0, 16, 4097, 0]));
    }

    #[test]
    fn native_budget_counts_existing_mappings_and_failed_combined_commit_rolls_back() {
        let (mut machine, mut vm) = fixture();
        vm.commit_limit = u64::from(PAGE_BYTES);
        assert_eq!(
            call(&mut machine, &mut vm, 0, PAGE_BYTES, COMMIT_LARGE),
            Ok(STATUS_NO_MEMORY)
        );
        assert!(vm.reservations.is_empty());
        assert_eq!(vm.reserved_bytes, 0);
        assert_eq!(vm.committed_bytes, 0);
        assert_eq!(machine.memory.load_u32(GuestAddr(CELLS)).unwrap(), 0);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(CELLS + 4)).unwrap(),
            PAGE_BYTES
        );
        assert!(machine.memory.load_u32(GuestAddr(ARENA_START)).is_err());
        vm.commit_limit += u64::from(ACCOUNTING_PAGE_BYTES);
        assert_eq!(call(&mut machine, &mut vm, 0, 1, COMMIT_LARGE), Ok(0));
        assert_eq!(
            machine.memory.load_u32(GuestAddr(CELLS)).unwrap(),
            ARENA_START
        );
        assert_eq!(
            machine.memory.load_u32(GuestAddr(CELLS + 4)).unwrap(),
            PAGE_BYTES
        );
    }

    fn physical(
        machine: &mut Machine,
        vm: &mut NativeVirtualMemory,
        size: u32,
        lower: u32,
        upper: u32,
    ) -> Result<u64, Fault> {
        vm.allocate_physical(
            machine,
            [0, size, PHYSICAL_PROTECTION, lower, upper, PAGE_BYTES],
            TARGET,
        )
    }

    #[test]
    fn physical_buffer_is_zeroed_contiguous_and_reuse_has_a_new_identity() {
        let (mut machine, mut vm) = fixture();
        let args = [0, PAGE_BYTES * 2, PHYSICAL_PROTECTION, 0, u32::MAX, 0];
        assert_eq!(
            vm.allocate_physical(&mut machine, args, TARGET),
            Ok(0xffff_ffff_a000_0000)
        );
        let base = PHYSICAL_CPU_BASE;
        let first = vm.physical_allocation_snapshot(base).unwrap();
        assert_eq!(
            first,
            PhysicalAllocationSnapshot {
                id: 1,
                cpu_base: base,
                logical_offset: 0,
                size: PAGE_BYTES * 2,
                protection: PHYSICAL_PROTECTION,
            }
        );
        let data = machine
            .memory
            .regions()
            .find(|(address, _)| address.0 == base)
            .unwrap()
            .1;
        assert_eq!(data.len(), PAGE_BYTES as usize * 2);
        assert!(data.iter().all(|&byte| byte == 0));
        let crossing = GuestAddr(base + PAGE_BYTES - 8);
        machine.memory.write(crossing, [0xa5; 16], 8).unwrap();
        assert_eq!(machine.memory.read::<16>(crossing, 8).unwrap(), [0xa5; 16]);
        assert!(
            machine
                .memory
                .load_u32(GuestAddr(base + PAGE_BYTES * 2))
                .is_err()
        );
        vm.free_physical(&mut machine, [0, base], TARGET).unwrap();
        assert!(vm.physical_allocation_snapshot(base).is_none());
        assert!(machine.memory.load_u32(GuestAddr(base)).is_err());
        assert_eq!(
            vm.free_physical(&mut machine, [0, base], TARGET),
            Err(Fault::ServiceUnavailable { target: TARGET })
        );
        assert_eq!(
            vm.allocate_physical(&mut machine, args, TARGET),
            Ok(0xffff_ffff_a000_0000)
        );
        let second = vm.physical_allocation_snapshot(base).unwrap();
        assert_eq!(second.id, first.id + 1);
        assert_eq!(machine.memory.read::<16>(crossing, 8).unwrap(), [0; 16]);
    }

    #[test]
    fn small_graphics_buffer_has_exact_extent_and_owned_free_reuse() {
        let (mut machine, mut vm) = fixture();
        let pointer = vm
            .allocate_physical(&mut machine, SMALL_GRAPHICS_BUFFER, TARGET)
            .unwrap();
        assert_eq!(pointer, 0xffff_ffff_a000_0000);
        let base = pointer as u32;
        assert!(base.is_multiple_of(32));
        let first = vm.physical_allocation_snapshot(base).unwrap();
        assert_eq!(first.size, 4800);
        assert_eq!(first.protection, 0x404);
        assert_eq!(first.logical_offset, 0);
        assert_eq!(
            machine
                .memory
                .regions()
                .find(|(address, _)| address.0 == base)
                .unwrap()
                .1,
            &[0; 4800]
        );
        machine
            .memory
            .write(GuestAddr(base + 4799), [0xa5], 1)
            .unwrap();
        assert!(machine.memory.read::<1>(GuestAddr(base + 4800), 1).is_err());
        assert!(machine.memory.read::<1>(GuestAddr(0xc000_0000), 1).is_err());
        for args in [[1, base], [0, base + 32], [0, base + 4800], [0, 0]] {
            assert!(vm.free_physical(&mut machine, args, TARGET).is_err());
            assert_eq!(vm.physical_allocation_snapshot(base), Some(first));
            assert_eq!(
                machine.memory.read::<1>(GuestAddr(base + 4799), 1).unwrap(),
                [0xa5]
            );
        }
        vm.free_physical(&mut machine, [0, base], TARGET).unwrap();
        assert!(vm.physical_allocation_snapshot(base).is_none());
        assert!(machine.memory.read::<1>(GuestAddr(base), 1).is_err());
        assert!(vm.free_physical(&mut machine, [0, base], TARGET).is_err());
        assert_eq!(
            vm.allocate_physical(&mut machine, SMALL_GRAPHICS_BUFFER, TARGET),
            Ok(pointer)
        );
        assert_eq!(
            vm.physical_allocation_snapshot(base).unwrap().id,
            first.id + 1
        );
        assert_eq!(
            machine.memory.read::<1>(GuestAddr(base + 4799), 1).unwrap(),
            [0]
        );
    }

    #[test]
    fn small_graphics_buffer_charges_two_pages_and_free_restores_quota() {
        let (mut machine, mut vm) = fixture();
        machine.memory.map(GuestAddr(0x1800), vec![0; 104]).unwrap();
        assert_eq!(vm.mapped_page_counts(&machine), Some([0, 0, 0, 1, 0]));
        vm.commit_limit = u64::from(ACCOUNTING_PAGE_BYTES) + 8191;
        let regions = machine.memory.regions().count();
        assert_eq!(
            vm.allocate_physical(&mut machine, SMALL_GRAPHICS_BUFFER, TARGET),
            Ok(0)
        );
        assert_eq!(machine.memory.regions().count(), regions);
        assert!(vm.physical_allocations.is_empty());
        assert_eq!(vm.next_physical_id, 1);
        vm.commit_limit += 1;
        assert_eq!(
            vm.allocate_physical(&mut machine, SMALL_GRAPHICS_BUFFER, TARGET),
            Ok(0xffff_ffff_a000_0000)
        );
        assert_eq!(vm.mapped_page_counts(&machine), Some([0, 0, 0, 1, 2]));
        machine.memory.store_u32(GuestAddr(0x1800), 104).unwrap();
        vm.query_statistics(&mut machine, 0x1800, TARGET).unwrap();
        assert_eq!(machine.memory.load_u32(GuestAddr(0x180c)).unwrap(), 0);
        assert_eq!(machine.memory.load_u32(GuestAddr(0x1818)).unwrap(), 2);
        assert_eq!(
            vm.allocate_physical(&mut machine, SMALL_GRAPHICS_BUFFER, TARGET),
            Ok(0)
        );
        assert_eq!(vm.next_physical_id, 2);
        assert_eq!(vm.reserved_bytes, 0);
        assert_eq!(vm.committed_bytes, 0);
        vm.free_physical(&mut machine, [0, PHYSICAL_CPU_BASE], TARGET)
            .unwrap();
        vm.query_statistics(&mut machine, 0x1800, TARGET).unwrap();
        assert_eq!(machine.memory.load_u32(GuestAddr(0x180c)).unwrap(), 2);
        assert_eq!(machine.memory.load_u32(GuestAddr(0x1818)).unwrap(), 0);
    }

    #[test]
    fn small_graphics_buffer_skips_foreign_padding_and_coexists_with_large_buffers() {
        let (mut machine, mut vm) = fixture();
        // Outside the 4,800 requested bytes, but inside its second charged page.
        let foreign = GuestAddr(PHYSICAL_CPU_BASE + 5000);
        machine.memory.map(foreign, vec![0xab]).unwrap();
        let small = vm
            .allocate_physical(&mut machine, SMALL_GRAPHICS_BUFFER, TARGET)
            .unwrap() as u32;
        assert_eq!(small, PHYSICAL_CPU_BASE + PAGE_BYTES);
        let large = physical(&mut machine, &mut vm, PAGE_BYTES, 0, u32::MAX).unwrap() as u32;
        assert_eq!(large, PHYSICAL_CPU_BASE + PAGE_BYTES * 2);
        assert_eq!(vm.mapped_page_counts(&machine), Some([0, 0, 0, 2, 18]));
        machine
            .memory
            .store_u32(GuestAddr(large), 0x1234_5678)
            .unwrap();
        vm.free_physical(&mut machine, [0, small], TARGET).unwrap();
        assert_eq!(vm.mapped_page_counts(&machine), Some([0, 0, 0, 2, 16]));
        assert_eq!(
            machine.memory.load_u32(GuestAddr(large)).unwrap(),
            0x1234_5678
        );
        assert_eq!(machine.memory.read::<1>(foreign, 1).unwrap(), [0xab]);
        let again = vm
            .allocate_physical(&mut machine, SMALL_GRAPHICS_BUFFER, TARGET)
            .unwrap() as u32;
        assert_eq!(again, small);
        assert_eq!(vm.physical_allocation_snapshot(again).unwrap().id, 3);
    }

    #[test]
    fn small_graphics_buffer_rejects_other_forms_and_identity_exhaustion_unchanged() {
        let (mut machine, mut vm) = fixture();
        for (index, value) in [
            (0, 1),
            (1, 0),
            (1, 4799),
            (1, 4801),
            (1, PAGE_BYTES),
            (2, 4),
            (2, PHYSICAL_PROTECTION),
            (3, 32),
            (4, u32::MAX - 1),
            (5, 0),
            (5, 16),
            (5, 64),
            (5, PAGE_BYTES),
        ] {
            let mut args = SMALL_GRAPHICS_BUFFER;
            args[index] = value;
            assert_eq!(
                vm.allocate_physical(&mut machine, args, TARGET),
                Err(Fault::ServiceUnavailable { target: TARGET })
            );
            assert!(vm.physical_allocations.is_empty());
            assert_eq!(vm.next_physical_id, 1);
            assert_eq!(machine.memory.regions().count(), 1);
        }
        vm.next_physical_id = u64::MAX;
        assert_eq!(
            vm.allocate_physical(&mut machine, SMALL_GRAPHICS_BUFFER, TARGET),
            Ok(0)
        );
        assert!(vm.physical_allocations.is_empty());
        assert_eq!(vm.next_physical_id, u64::MAX);
        assert_eq!(machine.memory.regions().count(), 1);
        assert_eq!(
            machine.memory.read::<16>(GuestAddr(CELLS), 4).unwrap(),
            [0; 16]
        );
    }

    #[test]
    fn physical_bounds_use_logical_offsets_and_skip_all_existing_mappings() {
        let (mut machine, mut vm) = fixture();
        machine
            .memory
            .map(GuestAddr(PHYSICAL_CPU_BASE + 7), vec![0xab])
            .unwrap();
        assert_eq!(
            physical(&mut machine, &mut vm, PAGE_BYTES, 0, PAGE_BYTES * 2 - 1),
            Ok(0xffff_ffff_a001_0000)
        );
        let receipt = vm
            .physical_allocation_snapshot(PHYSICAL_CPU_BASE + PAGE_BYTES)
            .unwrap();
        assert_eq!(receipt.logical_offset, PAGE_BYTES);
        assert_eq!(
            physical(&mut machine, &mut vm, PAGE_BYTES, 0, PAGE_BYTES * 2 - 1),
            Ok(0)
        );
        // The original bounded wrapper passes a one-past upper bound. A fully
        // contained extent also satisfies the inclusive service contract.
        assert_eq!(
            physical(
                &mut machine,
                &mut vm,
                PAGE_BYTES,
                PAGE_BYTES * 4,
                PAGE_BYTES * 5
            ),
            Ok(0xffff_ffff_a004_0000)
        );
        assert_eq!(
            physical(&mut machine, &mut vm, PAGE_BYTES, u32::MAX, u32::MAX),
            Ok(0)
        );
        assert_eq!(
            physical(
                &mut machine,
                &mut vm,
                PAGE_BYTES,
                PHYSICAL_SPAN - PAGE_BYTES,
                u32::MAX
            ),
            Ok(0xffff_ffff_bfff_0000)
        );
        assert_eq!(
            machine
                .memory
                .read::<1>(GuestAddr(PHYSICAL_CPU_BASE + 7), 1)
                .unwrap(),
            [0xab]
        );
        assert!(machine.memory.load_u32(GuestAddr(0xc000_0000)).is_err());
        assert_eq!(vm.next_physical_id, 4);
    }

    #[test]
    fn virtual_and_physical_allocations_share_budget_and_free_restores_it() {
        let (mut machine, mut vm) = fixture();
        vm.commit_limit = u64::from(ACCOUNTING_PAGE_BYTES + PAGE_BYTES * 2);
        assert_eq!(
            call(&mut machine, &mut vm, 0, PAGE_BYTES, COMMIT_LARGE),
            Ok(0)
        );
        assert_eq!(
            physical(&mut machine, &mut vm, PAGE_BYTES, 0, u32::MAX),
            Ok(0xffff_ffff_a000_0000)
        );
        assert_eq!(
            call(&mut machine, &mut vm, 0, PAGE_BYTES, COMMIT_LARGE),
            Ok(STATUS_NO_MEMORY)
        );
        assert_eq!(vm.reserved_bytes, u64::from(PAGE_BYTES));
        assert_eq!(vm.committed_bytes, u64::from(PAGE_BYTES));
        assert_eq!(
            physical(&mut machine, &mut vm, PAGE_BYTES, 0, u32::MAX),
            Ok(0)
        );
        assert_eq!(vm.next_physical_id, 2);
        assert_eq!(vm.physical_allocations.len(), 1);
        vm.free_physical(&mut machine, [0, PHYSICAL_CPU_BASE], TARGET)
            .unwrap();
        assert_eq!(
            call(&mut machine, &mut vm, 0, PAGE_BYTES, COMMIT_LARGE),
            Ok(0)
        );
        assert_eq!(vm.reserved_bytes, u64::from(PAGE_BYTES * 2));
        assert_eq!(vm.committed_bytes, u64::from(PAGE_BYTES * 2));
        assert_eq!(
            physical(&mut machine, &mut vm, PAGE_BYTES, 0, u32::MAX),
            Ok(0)
        );
        assert!(vm.physical_allocations.is_empty());
    }

    #[test]
    fn physical_free_rejects_unknown_interior_and_missing_complete_mapping() {
        let (mut machine, mut vm) = fixture();
        physical(&mut machine, &mut vm, PAGE_BYTES * 2, 0, u32::MAX).unwrap();
        machine
            .memory
            .store_u32(GuestAddr(PHYSICAL_CPU_BASE), 0x12345678)
            .unwrap();
        for args in [
            [1, PHYSICAL_CPU_BASE],
            [0, PHYSICAL_CPU_BASE + PAGE_BYTES],
            [0, PHYSICAL_CPU_BASE + PAGE_BYTES * 3],
            [0, 0],
        ] {
            assert_eq!(
                vm.free_physical(&mut machine, args, TARGET),
                Err(Fault::ServiceUnavailable { target: TARGET })
            );
            assert_eq!(vm.physical_allocations.len(), 1);
            assert_eq!(
                machine
                    .memory
                    .load_u32(GuestAddr(PHYSICAL_CPU_BASE))
                    .unwrap(),
                0x12345678
            );
        }
        // An externally disturbed map must not erase the ownership ledger on
        // a failed exact unmap or accidentally remove its replacement neighbor.
        machine
            .memory
            .unmap_exact(GuestAddr(PHYSICAL_CPU_BASE), PAGE_BYTES as usize * 2)
            .unwrap();
        machine
            .memory
            .map(GuestAddr(PHYSICAL_CPU_BASE), vec![0xab; 4])
            .unwrap();
        assert_eq!(
            vm.free_physical(&mut machine, [0, PHYSICAL_CPU_BASE], TARGET),
            Err(Fault::InvalidMapping)
        );
        assert_eq!(vm.physical_allocations.len(), 1);
        assert_eq!(vm.next_physical_id, 2);
        assert_eq!(
            machine
                .memory
                .load_u32(GuestAddr(PHYSICAL_CPU_BASE))
                .unwrap(),
            0xabababab
        );
    }

    #[test]
    fn unsupported_physical_forms_leave_all_state_unchanged() {
        let (mut machine, mut vm) = fixture();
        let supported = [0, PAGE_BYTES, PHYSICAL_PROTECTION, 0, u32::MAX, 0];
        for (index, value) in [
            (0, 1),
            (1, 0),
            (1, PAGE_BYTES - 1),
            (1, u32::MAX),
            (2, PAGE_READWRITE),
            (5, PAGE_BYTES / 2),
        ] {
            let mut args = supported;
            args[index] = value;
            assert_eq!(
                vm.allocate_physical(&mut machine, args, TARGET),
                Err(Fault::ServiceUnavailable { target: TARGET })
            );
            assert!(vm.physical_allocations.is_empty());
            assert_eq!(vm.next_physical_id, 1);
            assert_eq!(machine.memory.regions().count(), 1);
        }
        assert_eq!(
            physical(&mut machine, &mut vm, PAGE_BYTES, PAGE_BYTES, 0),
            Err(Fault::ServiceUnavailable { target: TARGET })
        );
        assert_eq!(machine.memory.regions().count(), 1);
    }

    #[test]
    fn statistics_distinguish_physical_pages_without_virtual_reservation_charge() {
        let (mut machine, mut vm) = fixture();
        machine.memory.map(GuestAddr(0x1800), vec![0; 104]).unwrap();
        physical(&mut machine, &mut vm, PAGE_BYTES * 2, 0, u32::MAX).unwrap();
        assert_eq!(vm.reserved_bytes, 0);
        assert_eq!(vm.committed_bytes, 0);
        assert_eq!(vm.mapped_page_counts(&machine), Some([0, 0, 0, 1, 32]));
        machine.memory.store_u32(GuestAddr(0x1800), 104).unwrap();
        vm.query_statistics(&mut machine, 0x1800, TARGET).unwrap();
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x180c)).unwrap(),
            131072 - 33
        );
        assert_eq!(machine.memory.load_u32(GuestAddr(0x1814)).unwrap(), 0);
        assert_eq!(machine.memory.load_u32(GuestAddr(0x1818)).unwrap(), 32);
        assert_eq!(machine.memory.load_u32(GuestAddr(0x182c)).unwrap(), 1);
        vm.free_physical(&mut machine, [0, PHYSICAL_CPU_BASE], TARGET)
            .unwrap();
        vm.query_statistics(&mut machine, 0x1800, TARGET).unwrap();
        assert_eq!(
            machine.memory.load_u32(GuestAddr(0x180c)).unwrap(),
            131072 - 1
        );
        assert_eq!(machine.memory.load_u32(GuestAddr(0x1818)).unwrap(), 0);
    }
}
