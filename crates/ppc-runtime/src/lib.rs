//! Bounded PowerPC state and checked guest memory for the research AOT slice.
//! This is not a CPU interpreter and does not implement a complete Xenon CPU.
#![forbid(unsafe_code)]

mod byte_buffer;
mod native64;
pub mod process;
mod scalar_fp;
pub mod vector_fp;
pub use native64::ReconstructedBlock64;
pub use scalar_fp::{
    bounded_fctid, bounded_fdiv, bounded_fmadd, bounded_fmsub, bounded_fmsubs, bounded_fmul,
    bounded_fnmsub,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestAddr(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Unmapped {
        address: GuestAddr,
        length: usize,
    },
    Misaligned {
        address: GuestAddr,
        alignment: u32,
    },
    InvalidMapping,
    UnsupportedTarget(u32),
    UnsupportedReturn {
        expected: u32,
        actual: u32,
    },
    UnsupportedFloatingPoint,
    CallBudgetExhausted,
    ExecutionBudgetExhausted,
    UntranslatedCode(u32),
    ServiceUnavailable {
        target: u32,
    },
    TimebaseUnavailable {
        pc: u32,
    },
    UnsupportedBranchState,
    UnsupportedIntegerState,
    GuestTrap {
        pc: u32,
        word: u32,
    },
    UnknownGpr {
        register: usize,
        provenance_pc: u32,
    },
    NativeReconstructionUnavailable {
        pc: u32,
    },
    NativeProcessUnavailable,
    NativeMemoryOrderingUnavailable {
        pc: u32,
    },
    /// Native thread termination: unwinds only the compiled caller's stack.
    ThreadExited {
        code: u32,
    },
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Fault {}

#[derive(Clone, Debug)]
struct Region {
    base: u32,
    bytes: Vec<u8>,
}

/// Sparse host allocations, independent of guest addresses or host pointer width.
/// Scalar structure accesses are naturally aligned. Explicit ordinary-RAM
/// instruction helpers also admit unaligned accesses; no access spans mappings.
#[derive(Debug, Default)]
pub struct GuestMemory {
    regions: Vec<Region>,
    // Only ProcessServices retains a strong live guard. A copied RAM image must
    // never acquire the provenance of the actual coordinator-owned allocation.
    process_lease: Option<std::sync::Weak<ProcessRamLease>>,
}

#[derive(Debug)]
struct ProcessRamLease {
    owner: std::thread::ThreadId,
    live: std::sync::atomic::AtomicBool,
}

impl Clone for GuestMemory {
    fn clone(&self) -> Self {
        Self {
            regions: self.regions.clone(),
            process_lease: None,
        }
    }
}

impl GuestMemory {
    fn begin_process_lease(&mut self) -> std::sync::Arc<ProcessRamLease> {
        let guard = std::sync::Arc::new(ProcessRamLease {
            owner: std::thread::current().id(),
            live: std::sync::atomic::AtomicBool::new(true),
        });
        self.process_lease = Some(std::sync::Arc::downgrade(&guard));
        guard
    }

    fn has_current_process_lease(&self) -> bool {
        self.process_lease
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|guard| {
                guard.owner == std::thread::current().id()
                    && guard.live.load(std::sync::atomic::Ordering::Acquire)
            })
    }
    /// Immutable regions in insertion order. Evidence writers should sort by
    /// guest address when canonicalizing independently constructed mappings.
    pub fn regions(&self) -> impl Iterator<Item = (GuestAddr, &[u8])> {
        self.regions
            .iter()
            .map(|r| (GuestAddr(r.base), r.bytes.as_slice()))
    }
    pub fn validate_range(
        &self,
        address: GuestAddr,
        length: usize,
        alignment: u32,
    ) -> Result<(), Fault> {
        if length == 0 || !alignment.is_power_of_two() {
            return Err(Fault::InvalidMapping);
        }
        self.locate(address, length, alignment).map(|_| ())
    }
    pub fn range_is_unmapped(&self, address: GuestAddr, length: usize) -> bool {
        let Some(end) = u64::from(address.0).checked_add(length as u64) else {
            return false;
        };
        length != 0
            && end <= 1_u64 << 32
            && !self.regions.iter().any(|r| {
                u64::from(address.0) < u64::from(r.base) + r.bytes.len() as u64
                    && end > u64::from(r.base)
            })
    }
    /// Validate every mapping and reserve metadata capacity before mutating.
    /// Rejected input leaves the entire existing guest memory map unchanged.
    pub fn map_regions_atomic(&mut self, regions: Vec<(GuestAddr, Vec<u8>)>) -> Result<(), Fault> {
        for (i, (address, bytes)) in regions.iter().enumerate() {
            if !self.range_is_unmapped(*address, bytes.len()) {
                return Err(Fault::InvalidMapping);
            }
            let end = u64::from(address.0) + bytes.len() as u64;
            if regions[..i].iter().any(|(other, data)| {
                u64::from(address.0) < u64::from(other.0) + data.len() as u64
                    && end > u64::from(other.0)
            }) {
                return Err(Fault::InvalidMapping);
            }
        }
        self.regions
            .try_reserve(regions.len())
            .map_err(|_| Fault::InvalidMapping)?;
        self.regions
            .extend(regions.into_iter().map(|(address, bytes)| Region {
                base: address.0,
                bytes,
            }));
        Ok(())
    }
    pub fn map(&mut self, base: GuestAddr, bytes: Vec<u8>) -> Result<(), Fault> {
        let end = u64::from(base.0)
            .checked_add(bytes.len() as u64)
            .ok_or(Fault::InvalidMapping)?;
        if bytes.is_empty()
            || end > (1_u64 << 32)
            || self.regions.iter().any(|r| {
                u64::from(base.0) < u64::from(r.base) + r.bytes.len() as u64
                    && end > u64::from(r.base)
            })
        {
            return Err(Fault::InvalidMapping);
        }
        self.regions.push(Region {
            base: base.0,
            bytes,
        });
        Ok(())
    }
    /// Remove exactly one complete mapping. Missing, interior and partial
    /// requests fail before mutation; ownership is checked by the native service.
    pub fn unmap_exact(&mut self, address: GuestAddr, length: usize) -> Result<(), Fault> {
        let index = self
            .regions
            .iter()
            .position(|region| region.base == address.0 && region.bytes.len() == length)
            .ok_or(Fault::InvalidMapping)?;
        self.regions.remove(index);
        Ok(())
    }
    fn locate(
        &self,
        address: GuestAddr,
        length: usize,
        alignment: u32,
    ) -> Result<(usize, usize), Fault> {
        if !address.0.is_multiple_of(alignment) {
            return Err(Fault::Misaligned { address, alignment });
        }
        let end = u64::from(address.0)
            .checked_add(length as u64)
            .ok_or(Fault::Unmapped { address, length })?;
        if end > (1_u64 << 32) {
            return Err(Fault::Unmapped { address, length });
        }
        self.regions
            .iter()
            .enumerate()
            .find_map(|(i, r)| {
                if address.0 >= r.base && end <= u64::from(r.base) + r.bytes.len() as u64 {
                    Some((i, (address.0 - r.base) as usize))
                } else {
                    None
                }
            })
            .ok_or(Fault::Unmapped { address, length })
    }
    pub fn read<const N: usize>(
        &self,
        address: GuestAddr,
        alignment: u32,
    ) -> Result<[u8; N], Fault> {
        if !alignment.is_power_of_two() {
            return Err(Fault::InvalidMapping);
        }
        let (i, offset) = self.locate(address, N, alignment)?;
        Ok(self.regions[i].bytes[offset..offset + N]
            .try_into()
            .expect("validated length"))
    }
    pub fn write<const N: usize>(
        &mut self,
        address: GuestAddr,
        value: [u8; N],
        alignment: u32,
    ) -> Result<(), Fault> {
        self.write_slice(address, &value, alignment)
    }
    /// Copy an entire host slice into one checked mapping. Validation precedes
    /// all writes, and no temporary guest-sized allocation is required.
    pub fn write_slice(
        &mut self,
        address: GuestAddr,
        value: &[u8],
        alignment: u32,
    ) -> Result<(), Fault> {
        if !alignment.is_power_of_two() {
            return Err(Fault::InvalidMapping);
        }
        let (i, offset) = self.locate(address, value.len(), alignment)?;
        self.regions[i].bytes[offset..offset + value.len()].copy_from_slice(value);
        Ok(())
    }
    pub fn load_u32(&self, address: GuestAddr) -> Result<u32, Fault> {
        Ok(u32::from_be_bytes(self.read(address, 4)?))
    }
    /// Ordinary big-endian RAM word load, including unaligned addresses.
    /// All mappings here are owned RAM; MMIO and special cache attributes are
    /// unsupported. Retain this restriction if other region types are added.
    /// Native structures and reservation operations use the aligned API above.
    pub fn load_u32_ram(&self, address: GuestAddr) -> Result<u32, Fault> {
        Self::validate_ram_scalar_boundary(address, 4)?;
        Ok(u32::from_be_bytes(self.read(address, 1)?))
    }
    fn validate_ram_scalar_boundary(address: GuestAddr, width: u32) -> Result<(), Fault> {
        let last = address.0.checked_add(width - 1).ok_or(Fault::Unmapped {
            address,
            length: width as usize,
        })?;
        // The admitted 32-bit address space has 256 MiB segments. Ordinary
        // big-endian scalar accesses may be unaligned within a segment, but
        // crossing a segment still raises an alignment exception (Book III 5.5.8).
        if address.0 >> 28 != last >> 28 {
            return Err(Fault::Misaligned {
                address,
                alignment: width,
            });
        }
        Ok(())
    }
    /// Load the addressed suffix of one aligned vector into its left bytes,
    /// zeroing the tail. Bytes before the effective address are not accessed.
    pub fn load_vector_left(&self, address: GuestAddr) -> Result<[u8; 16], Fault> {
        let length = 16 - (address.0 & 15) as usize;
        let (region, offset) = self.locate(address, length, 1)?;
        let mut value = [0; 16];
        value[..length].copy_from_slice(&self.regions[region].bytes[offset..offset + length]);
        Ok(value)
    }
    /// Load the aligned prefix ending immediately before the effective address
    /// into the rightmost vector bytes. An aligned address loads no memory.
    pub fn load_vector_right(&self, address: GuestAddr) -> Result<[u8; 16], Fault> {
        let length = (address.0 & 15) as usize;
        let mut value = [0; 16];
        if length != 0 {
            let (region, offset) = self.locate(GuestAddr(address.0 & !15), length, 1)?;
            value[16 - length..]
                .copy_from_slice(&self.regions[region].bytes[offset..offset + length]);
        }
        Ok(value)
    }
    /// Store the leading vector bytes into the addressed suffix of its aligned
    /// block. Bytes before the effective address are neither read nor written.
    pub fn store_vector_left(&mut self, address: GuestAddr, value: [u8; 16]) -> Result<(), Fault> {
        let length = 16 - (address.0 & 15) as usize;
        self.write_slice(address, &value[..length], 1)
    }
    /// Store trailing vector bytes into the aligned prefix before the effective
    /// address. An aligned effective address performs no memory access.
    pub fn store_vector_right(&mut self, address: GuestAddr, value: [u8; 16]) -> Result<(), Fault> {
        let length = (address.0 & 15) as usize;
        if length != 0 {
            self.write_slice(GuestAddr(address.0 & !15), &value[16 - length..], 1)?;
        }
        Ok(())
    }
    pub fn store_u32(&mut self, address: GuestAddr, value: u32) -> Result<(), Fault> {
        self.write(address, value.to_be_bytes(), 4)
    }
    /// Ordinary big-endian RAM word store, including unaligned addresses.
    /// Validate one complete owned mapping and segment before any bytes change.
    /// Device/cache-inhibited memory and atomic access are unsupported.
    pub fn store_u32_ram(&mut self, address: GuestAddr, value: u32) -> Result<(), Fault> {
        Self::validate_ram_scalar_boundary(address, 4)?;
        self.write(address, value.to_be_bytes(), 1)
    }
    pub fn load_u64(&self, address: GuestAddr) -> Result<u64, Fault> {
        Ok(u64::from_be_bytes(self.read(address, 8)?))
    }
    /// Ordinary big-endian RAM doubleword load, including unaligned addresses.
    /// The complete access must fit one owned mapping and one architectural
    /// segment. Device/cache-inhibited memory and atomic access are unsupported.
    pub fn load_u64_ram(&self, address: GuestAddr) -> Result<u64, Fault> {
        Self::validate_ram_scalar_boundary(address, 8)?;
        Ok(u64::from_be_bytes(self.read(address, 1)?))
    }
    pub fn store_u64(&mut self, address: GuestAddr, value: u64) -> Result<(), Fault> {
        self.write(address, value.to_be_bytes(), 8)
    }
    /// Ordinary big-endian RAM doubleword store. Validate all eight bytes in a
    /// single owned mapping before writing, including for unaligned addresses.
    /// This is not an atomic store or an access to device/cache-inhibited memory.
    pub fn store_u64_ram(&mut self, address: GuestAddr, value: u64) -> Result<(), Fault> {
        Self::validate_ram_scalar_boundary(address, 8)?;
        self.write(address, value.to_be_bytes(), 1)
    }
}

/// Register widths remain those of Xenon; effective addresses are explicitly u32.
/// Vector bytes use guest order, so element zero is the lowest guest address.
#[derive(Clone, Debug)]
pub struct Context {
    pub gpr: [u64; 32],
    pub fpr: [f64; 32],
    pub vr: [[u8; 16]; 128],
    pub lr: u64,
    pub ctr: u64,
    pub cr: u32,
    /// CR bits whose value depends on an unestablished integer execution mode.
    /// Numeric storage for these bits is zero; a consumer must check this mask.
    pub cr_unknown_mask: u32,
    pub xer: u32,
    pub fpscr: u32,
    /// Bits whose architectural value is undefined. Consumers must not infer
    /// a value from the corresponding numeric storage in `fpscr`.
    pub fpscr_unknown_mask: u32,
    /// FPRs produced by FCTIDZ or a preserving move/select of that raw result.
    /// STFIWX currently accepts only this independently established subset.
    pub fpr_integer_mask: u32,
}
impl Default for Context {
    fn default() -> Self {
        Self {
            gpr: [0; 32],
            fpr: [0.0; 32],
            vr: [[0; 16]; 128],
            lr: 0,
            ctr: 0,
            cr: 0,
            cr_unknown_mask: 0,
            xer: 0,
            fpscr: 0,
            fpscr_unknown_mask: 0,
            fpr_integer_mask: 0,
        }
    }
}

/// Audited native operation, distinct from execution of original instructions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconstructedBlock {
    pub pc: u32,
    pub kind: &'static str,
    pub address: GuestAddr,
    pub previous: u32,
    pub result: u64,
    /// Exact low-word memory value, distinct from the result register.
    pub stored: u32,
}

pub struct Machine {
    pub ctx: Context,
    pub memory: GuestMemory,
    pub calls: Vec<u32>,
    pub call_budget: usize,
    pub instruction_budget: usize,
    pub last_pc: Option<u32>,
    /// Explicit contract: no concurrent guest thread, interrupt callback, or
    /// device can observe or mutate this Machine during a native operation.
    pub exclusive_single_thread: bool,
    pub native_block_budget: usize,
    pub reconstructed_blocks: Vec<ReconstructedBlock>,
    /// Full-width receipts for the separately approved doubleword recipes.
    /// Existing word32 receipts and serialized values retain their old shape.
    pub reconstructed_blocks64: Vec<ReconstructedBlock64>,
    unknown_gprs: [Option<u32>; 32],
}
impl Default for Machine {
    fn default() -> Self {
        Self {
            ctx: Context::default(),
            memory: GuestMemory::default(),
            calls: Vec::new(),
            call_budget: 64,
            instruction_budget: 1_000_000,
            last_pc: None,
            exclusive_single_thread: false,
            native_block_budget: 100_000,
            reconstructed_blocks: Vec::new(),
            reconstructed_blocks64: Vec::new(),
            unknown_gprs: [None; 32],
        }
    }
}
impl Machine {
    pub fn set_fpr_integer_origin(&mut self, index: usize, integer: bool) {
        let bit = 1_u32 << index;
        self.ctx.fpr_integer_mask =
            (self.ctx.fpr_integer_mask & !bit) | if integer { bit } else { 0 };
    }
    pub fn fpr_has_integer_origin(&self, index: usize) -> bool {
        self.ctx.fpr_integer_mask & (1_u32 << index) != 0
    }
    /// Stores the low raw word, not a host float-to-integer cast. A single-
    /// precision producer makes this operation architecturally undefined;
    /// unknown and other unestablished producers are also rejected here.
    pub fn store_fpr_word(&mut self, index: usize, address: GuestAddr) -> Result<(), Fault> {
        if !self.fpr_has_integer_origin(index) {
            return Err(Fault::UnsupportedFloatingPoint);
        }
        self.memory
            .store_u32(address, self.ctx.fpr[index].to_bits() as u32)
    }
    pub fn gpr_known(&self, index: usize) -> bool {
        self.unknown_gprs[index].is_none()
    }
    pub fn gpr_unknown_origin(&self, index: usize) -> Option<u32> {
        self.unknown_gprs[index]
    }
    /// The underlying numeric slot is retained only as inaccessible storage;
    /// neither generated code nor evidence writers may treat it as a value.
    pub fn invalidate_gpr(&mut self, index: usize, provenance_pc: u32) {
        self.unknown_gprs[index] = Some(provenance_pc);
    }
    pub fn require_known_gprs(&self, mask: u32) -> Result<(), Fault> {
        for register in 0..32 {
            if mask & (1 << register) != 0
                && let Some(provenance_pc) = self.unknown_gprs[register]
            {
                return Err(Fault::UnknownGpr {
                    register,
                    provenance_pc,
                });
            }
        }
        Ok(())
    }
    /// Call only after the instruction/service successfully writes a known value.
    pub fn mark_gprs_known(&mut self, mask: u32) {
        for register in 0..32 {
            if mask & (1 << register) != 0 {
                self.unknown_gprs[register] = None;
            }
        }
    }
    /// Reconstruct only the emitter-verified seven-word atomic increment idiom.
    /// This does not implement MSR, interrupts, reservations, or conditional
    /// stores. Exclusive ownership makes the checked BE read/update indivisible
    /// in this explicit single-thread contract. The saved MSR remains unknown.
    pub fn reconstruct_atomic_increment(
        &mut self,
        pc: u32,
        address_register: usize,
        result_register: usize,
        saved_state_register: usize,
        disable_register: usize,
    ) -> Result<(), Fault> {
        self.reconstruct_atomic_unit(
            pc,
            [
                address_register,
                result_register,
                saved_state_register,
                disable_register,
            ],
            false,
        )
    }
    /// Separately selected ADDI -1 idiom. The zero-extended loaded word is
    /// decremented at full 64-bit width; only the low word is stored back.
    pub fn reconstruct_atomic_decrement(
        &mut self,
        pc: u32,
        address_register: usize,
        result_register: usize,
        saved_state_register: usize,
        disable_register: usize,
    ) -> Result<(), Fault> {
        self.reconstruct_atomic_unit(
            pc,
            [
                address_register,
                result_register,
                saved_state_register,
                disable_register,
            ],
            true,
        )
    }
    fn reconstruct_atomic_unit(
        &mut self,
        pc: u32,
        registers: [usize; 4],
        decrement: bool,
    ) -> Result<(), Fault> {
        self.last_pc = Some(pc);
        let [
            address_register,
            result_register,
            saved_state_register,
            disable_register,
        ] = registers;
        if !self.exclusive_single_thread
            || self.native_block_budget == 0
            || result_register == 0
            || registers.iter().any(|&r| r >= 32)
            || registers
                .iter()
                .enumerate()
                .any(|(i, r)| registers[..i].contains(r))
        {
            return Err(Fault::NativeReconstructionUnavailable { pc });
        }
        self.require_known_gprs((1 << address_register) | (1 << disable_register))?;
        let address = GuestAddr(self.ctx.gpr[address_register] as u32);
        let previous = self.memory.load_u32(address)?;
        let result = if decrement {
            u64::from(previous).wrapping_sub(1)
        } else {
            u64::from(previous) + 1
        };
        self.reconstructed_blocks
            .try_reserve(1)
            .map_err(|_| Fault::InvalidMapping)?;
        self.memory.store_u32(address, result as u32)?;
        self.ctx.gpr[result_register] = result;
        self.mark_gprs_known(1 << result_register);
        self.invalidate_gpr(saved_state_register, pc);
        self.set_cr_field(0, 2 | ((self.ctx.xer >> 31) & 1));
        self.native_block_budget -= 1;
        self.reconstructed_blocks.push(ReconstructedBlock {
            pc,
            kind: if decrement {
                "exclusive_word_decrement"
            } else {
                "exclusive_word_increment"
            },
            address,
            previous,
            result,
            stored: result as u32,
        });
        Ok(())
    }
    /// Reconstruct the separately verified six-word exchange idiom. The loaded
    /// old word is returned in result_register; source_register supplies the
    /// stored low word and remains unchanged. No increment is performed.
    pub fn reconstruct_atomic_exchange(
        &mut self,
        pc: u32,
        address_register: usize,
        result_register: usize,
        source_register: usize,
        saved_state_register: usize,
        disable_register: usize,
    ) -> Result<(), Fault> {
        self.last_pc = Some(pc);
        let registers = [
            address_register,
            result_register,
            source_register,
            saved_state_register,
            disable_register,
        ];
        if !self.exclusive_single_thread
            || self.native_block_budget == 0
            || registers.iter().any(|&r| r >= 32)
            || registers
                .iter()
                .enumerate()
                .any(|(i, r)| registers[..i].contains(r))
        {
            return Err(Fault::NativeReconstructionUnavailable { pc });
        }
        self.require_known_gprs(
            (1 << address_register) | (1 << source_register) | (1 << disable_register),
        )?;
        let address = GuestAddr(self.ctx.gpr[address_register] as u32);
        let previous = self.memory.load_u32(address)?;
        let stored = self.ctx.gpr[source_register] as u32;
        self.reconstructed_blocks
            .try_reserve(1)
            .map_err(|_| Fault::InvalidMapping)?;
        self.memory.store_u32(address, stored)?;
        self.ctx.gpr[result_register] = u64::from(previous);
        self.mark_gprs_known(1 << result_register);
        self.invalidate_gpr(saved_state_register, pc);
        self.set_cr_field(0, 2 | ((self.ctx.xer >> 31) & 1));
        self.native_block_budget -= 1;
        self.reconstructed_blocks.push(ReconstructedBlock {
            pc,
            kind: "exclusive_word_exchange",
            address,
            previous,
            result: u64::from(previous),
            stored,
        });
        Ok(())
    }
    /// Reconstruct only the separately verified seven-word register-add idiom.
    /// Register order is address, loaded old word, source, sum, saved MSR, disable.
    /// ADD retains the full wrapping 64-bit sum; STWCX stores its low word.
    /// Even adding zero performs the checked store and records the operation.
    pub fn reconstruct_atomic_add(&mut self, pc: u32, registers: [usize; 6]) -> Result<(), Fault> {
        self.last_pc = Some(pc);
        if !self.exclusive_single_thread
            || self.native_block_budget == 0
            || registers.iter().any(|&r| r >= 32)
            || registers
                .iter()
                .enumerate()
                .any(|(i, r)| registers[..i].contains(r))
        {
            return Err(Fault::NativeReconstructionUnavailable { pc });
        }
        let [
            address_register,
            old_register,
            source_register,
            result_register,
            saved_register,
            disable_register,
        ] = registers;
        self.require_known_gprs(
            (1 << address_register) | (1 << source_register) | (1 << disable_register),
        )?;
        let address = GuestAddr(self.ctx.gpr[address_register] as u32);
        let previous = self.memory.load_u32(address)?;
        let result = self.ctx.gpr[source_register].wrapping_add(u64::from(previous));
        self.reconstructed_blocks
            .try_reserve(1)
            .map_err(|_| Fault::InvalidMapping)?;
        self.memory.store_u32(address, result as u32)?;
        self.ctx.gpr[old_register] = u64::from(previous);
        self.ctx.gpr[result_register] = result;
        self.mark_gprs_known((1 << old_register) | (1 << result_register));
        self.invalidate_gpr(saved_register, pc);
        self.set_cr_field(0, 2 | ((self.ctx.xer >> 31) & 1));
        self.native_block_budget -= 1;
        self.reconstructed_blocks.push(ReconstructedBlock {
            pc,
            kind: "exclusive_word_add",
            address,
            previous,
            result,
            stored: result as u32,
        });
        Ok(())
    }
    /// Reconstruct the separately verified eleven-word compare/exchange block.
    /// Both paths perform a checked store: a mismatch writes the loaded word
    /// back. Exclusive ownership admits successful reservation stores only;
    /// this does not implement reservations, interrupts, MSR, or concurrency.
    /// Register order: address, old, expected, desired, saved MSR, disable.
    pub fn reconstruct_atomic_compare_exchange(
        &mut self,
        pc: u32,
        registers: [usize; 6],
    ) -> Result<(), Fault> {
        self.last_pc = Some(pc);
        if !self.exclusive_single_thread
            || self.native_block_budget == 0
            || registers.iter().any(|&r| r >= 32)
            || registers
                .iter()
                .enumerate()
                .any(|(i, r)| registers[..i].contains(r))
        {
            return Err(Fault::NativeReconstructionUnavailable { pc });
        }
        let [
            address_register,
            old_register,
            expected_register,
            desired_register,
            saved_register,
            disable_register,
        ] = registers;
        self.require_known_gprs(
            (1 << address_register) | (1 << expected_register) | (1 << disable_register),
        )?;
        let address = GuestAddr(self.ctx.gpr[address_register] as u32);
        let previous = self.memory.load_u32(address)?;
        let expected = self.ctx.gpr[expected_register] as u32;
        let stored = if previous == expected {
            self.require_known_gprs(1 << desired_register)?;
            self.ctx.gpr[desired_register] as u32
        } else {
            previous
        };
        self.reconstructed_blocks
            .try_reserve(1)
            .map_err(|_| Fault::InvalidMapping)?;
        self.memory.store_u32(address, stored)?;
        self.ctx.gpr[old_register] = u64::from(previous);
        self.mark_gprs_known(1 << old_register);
        self.invalidate_gpr(saved_register, pc);
        self.compare_word(6, previous, expected, true);
        self.set_cr_field(0, 2 | ((self.ctx.xer >> 31) & 1));
        self.native_block_budget -= 1;
        self.reconstructed_blocks.push(ReconstructedBlock {
            pc,
            kind: "exclusive_word_compare_exchange",
            address,
            previous,
            result: u64::from(previous),
            stored,
        });
        Ok(())
    }
    /// The emitted native statement sequence calls this for bounded execution
    /// and fault attribution. No guest word is fetched or decoded here.
    pub fn step(&mut self, pc: u32) -> Result<(), Fault> {
        self.last_pc = Some(pc);
        if self.instruction_budget == 0 {
            return Err(Fault::ExecutionBudgetExhausted);
        }
        self.instruction_budget -= 1;
        Ok(())
    }
    /// Replace one fully established CR field without changing other knowledge.
    pub fn set_cr_field(&mut self, field: usize, value: u32) {
        let shift = 28 - 4 * field;
        let mask = 15 << shift;
        self.ctx.cr = (self.ctx.cr & !mask) | ((value & 15) << shift);
        self.ctx.cr_unknown_mask &= !mask;
    }
    pub fn compare_word(&mut self, field: usize, a: u32, b: u32, signed: bool) {
        let order = if signed {
            (a as i32).cmp(&(b as i32))
        } else {
            a.cmp(&b)
        };
        let value = match order {
            std::cmp::Ordering::Less => 8,
            std::cmp::Ordering::Greater => 4,
            std::cmp::Ordering::Equal => 2,
        } | ((self.ctx.xer >> 31) & 1);
        self.set_cr_field(field, value);
    }
    /// Explicit L=1 comparison uses all 64 bits, unlike implicit record forms.
    pub fn compare_doubleword(&mut self, field: usize, a: u64, b: u64, signed: bool) {
        let order = if signed {
            (a as i64).cmp(&(b as i64))
        } else {
            a.cmp(&b)
        };
        let value = match order {
            std::cmp::Ordering::Less => 8,
            std::cmp::Ordering::Greater => 4,
            std::cmp::Ordering::Equal => 2,
        } | ((self.ctx.xer >> 31) & 1);
        self.set_cr_field(field, value);
    }
    /// Merge the two architectural CR0 classifications without selecting MSR.SF.
    /// Only differing bits become unknown. For example, a nonzero pointer can
    /// establish EQ=0 while its LT/GT bits remain unknown. Future consumers of
    /// those bits fault; unrelated bits and full-register results remain usable.
    pub fn record_result(&mut self, value: u64) -> Result<(), Fault> {
        let classify = |order| match order {
            std::cmp::Ordering::Less => 8_u32,
            std::cmp::Ordering::Greater => 4,
            std::cmp::Ordering::Equal => 2,
        };
        let word = classify((value as i32).cmp(&0));
        let doubleword = classify((value as i64).cmp(&0));
        let unknown = (word ^ doubleword) << 28;
        let known = ((word & doubleword) | ((self.ctx.xer >> 31) & 1)) << 28;
        self.ctx.cr = (self.ctx.cr & 0x0fff_ffff) | known;
        self.ctx.cr_unknown_mask = (self.ctx.cr_unknown_mask & 0x0fff_ffff) | unknown;
        Ok(())
    }
    /// MULLW retains the full signed 64-bit product of the low signed words.
    /// Record forms retain per-bit knowledge across both CR0 modes.
    pub fn multiply_word(&mut self, a: u64, b: u64, record: bool) -> Result<u64, Fault> {
        let product = i64::from(a as i32) * i64::from(b as i32);
        let value = product as u64;
        if record {
            self.record_result(value)?;
        }
        Ok(value)
    }
    /// Native DIVW reconstruction: signed low-word division with a canonical
    /// sign-extended result and, for Rc, signed word CR0 classification.
    /// The upper result word and 64-bit-mode CR0 are architecturally undefined;
    /// these choices are a native game policy, not proof of original MSR mode.
    /// Undefined divisions fault before any register or status effect.
    pub fn divide_word(&mut self, a: u64, b: u64, record: bool) -> Result<u64, Fault> {
        let quotient = (a as i32)
            .checked_div(b as i32)
            .ok_or(Fault::UnsupportedIntegerState)?;
        if record {
            self.compare_word(0, quotient as u32, 0, true);
        }
        Ok(quotient as i64 as u64)
    }
    /// Word trap comparisons are independent of the register's upper word.
    /// Exception delivery is not implemented: a triggered trap is a hard fault.
    pub fn trap_word_immediate(
        &self,
        value: u64,
        immediate: i16,
        options: u8,
        pc: u32,
        word: u32,
    ) -> Result<(), Fault> {
        let a = value as u32;
        let b = immediate as i32 as u32;
        let trap = (options & 16 != 0 && (a as i32) < (b as i32))
            || (options & 8 != 0 && (a as i32) > (b as i32))
            || (options & 4 != 0 && a == b)
            || (options & 2 != 0 && a < b)
            || (options & 1 != 0 && a > b);
        if trap {
            Err(Fault::GuestTrap { pc, word })
        } else {
            Ok(())
        }
    }
    /// Bounded SUBFIC: reject inputs whose carry depends on guest MSR width.
    pub fn subfic(&mut self, value: u64, immediate: i16) -> Result<u64, Fault> {
        let operand = immediate as i64 as u64;
        let carry = operand >= value;
        if carry != (operand as u32 >= value as u32) {
            return Err(Fault::UnsupportedIntegerState);
        }
        self.ctx.xer = (self.ctx.xer & !(1 << 29)) | ((carry as u32) << 29);
        Ok(operand.wrapping_sub(value))
    }
    pub fn addic(&mut self, value: u64, immediate: i16, record: bool) -> Result<u64, Fault> {
        let operand = immediate as i64 as u64;
        let (result, carry) = value.overflowing_add(operand);
        if carry != (value as u32).overflowing_add(operand as u32).1 {
            return Err(Fault::UnsupportedIntegerState);
        }
        if record {
            self.record_result(result)?;
        }
        self.ctx.xer = (self.ctx.xer & !(1 << 29)) | ((carry as u32) << 29);
        Ok(result)
    }
    /// Full-register add/subtract with carry. The result is mode-independent;
    /// CA must agree at both architectural widths before any state is changed.
    /// OE forms are deliberately not admitted by the translator.
    fn carrying_sum(&mut self, a: u64, b: u64, carry: u64, record: bool) -> Result<u64, Fault> {
        let sum = u128::from(a) + u128::from(b) + u128::from(carry);
        let word_sum = u64::from(a as u32) + u64::from(b as u32) + carry;
        let carry64 = sum >> 64 != 0;
        let carry32 = word_sum >> 32 != 0;
        if carry64 != carry32 {
            return Err(Fault::UnsupportedIntegerState);
        }
        let result = sum as u64;
        if record {
            self.record_result(result)?;
        }
        self.ctx.xer = (self.ctx.xer & !(1 << 29)) | ((carry64 as u32) << 29);
        Ok(result)
    }
    /// ADDC/ADDE. All register operands, including r0, are ordinary values.
    pub fn add_carry(
        &mut self,
        a: u64,
        b: u64,
        extended: bool,
        record: bool,
    ) -> Result<u64, Fault> {
        let carry = if extended {
            (self.ctx.xer >> 29) & 1
        } else {
            0
        };
        self.carrying_sum(a, b, u64::from(carry), record)
    }
    /// SUBFC/SUBFE compute !a + b + (1 or incoming CA), in that order.
    /// This retains the full result used by original multiword comparisons.
    pub fn subtract_carry(
        &mut self,
        a: u64,
        b: u64,
        extended: bool,
        record: bool,
    ) -> Result<u64, Fault> {
        let carry = if extended {
            (self.ctx.xer >> 29) & 1
        } else {
            1
        };
        self.carrying_sum(!a, b, u64::from(carry), record)
    }
    pub fn shift_right_word(&mut self, value: u64, shift: u32, record: bool) -> Result<u64, Fault> {
        if shift > 31 {
            return Err(Fault::UnsupportedIntegerState);
        }
        let word = value as i32;
        let result = (word >> shift) as i64 as u64;
        let carry = word < 0 && (value as u32 & ((1_u32 << shift) - 1)) != 0;
        if record {
            self.record_result(result)?;
        }
        self.ctx.xer = (self.ctx.xer & !(1 << 29)) | ((carry as u32) << 29);
        Ok(result)
    }
    pub fn add_zero_extended(&mut self, value: u64, record: bool) -> Result<u64, Fault> {
        self.addic(value, ((self.ctx.xer >> 29) & 1) as i16, record)
    }
    /// PPC branch options use architectural bit numbering. Callers have
    /// already checked the supported BO form at translation time.
    pub fn branch_condition(&mut self, bo: u8, bi: u8) -> Result<bool, Fault> {
        // Check the actually consumed bit before any CTR effect. An instruction
        // whose BO ignores CR is allowed even when the encoded BI is unknown.
        if bi >= 32 || (bo & 16 == 0 && self.ctx.cr_unknown_mask & (1 << (31 - bi)) != 0) {
            return Err(Fault::UnsupportedBranchState);
        }
        let ctr_ok = if bo & 4 != 0 {
            true
        } else {
            // This bounded subset agrees in either 32- or 64-bit CTR mode.
            // Underflow and nonzero upper bits need a verified guest MSR mode.
            if self.ctx.ctr == 0 || self.ctx.ctr > u64::from(u32::MAX) {
                return Err(Fault::UnsupportedBranchState);
            }
            self.ctx.ctr = self.ctx.ctr.wrapping_sub(1);
            (self.ctx.ctr != 0) ^ (bo & 2 != 0)
        };
        let cr_bit = (self.ctx.cr >> (31 - bi)) & 1 != 0;
        let condition_ok = bo & 16 != 0 || cr_bit == (bo & 8 != 0);
        Ok(ctr_ok && condition_ok)
    }
    /// Native calls model only returns to the function's entry LR. Other
    /// computed LR transfers require a control-flow implementation we lack.
    pub fn check_return_to(&self, expected: u32) -> Result<(), Fault> {
        let actual = (self.ctx.lr as u32) & !3;
        if actual == expected {
            Ok(())
        } else {
            Err(Fault::UnsupportedReturn { expected, actual })
        }
    }
    pub fn enter(&mut self, address: u32) -> Result<(), Fault> {
        if self.call_budget == 0 {
            return Err(Fault::CallBudgetExhausted);
        }
        self.call_budget -= 1;
        self.calls.push(address);
        Ok(())
    }
    pub fn ea(&self, ra: usize, displacement: i64) -> GuestAddr {
        GuestAddr(
            (if ra == 0 { 0 } else { self.ctx.gpr[ra] as u32 }).wrapping_add(displacement as u32),
        )
    }
    pub fn indexed_ea(&self, ra: usize, rb: usize) -> GuestAddr {
        self.ea(ra, self.ctx.gpr[rb] as i64)
    }
}

/// Platform services are supplied by a separate native host implementation.
/// Missing services must return a fault; the CPU has no success stubs.
pub trait Services {
    fn call(&mut self, machine: &mut Machine, target: u32) -> Result<(), Fault>;
    /// Cooperative native-thread boundary. The default single-thread provider
    /// has no scheduling work. Emitted functions call this at entries and local
    /// branch targets, never inside a reconstructed atomic operation.
    fn checkpoint(&mut self, _machine: &mut Machine, _pc: u32) -> Result<(), Fault> {
        Ok(())
    }
    /// Cumulative ordinary-RAM ordering needs an explicit process ownership
    /// model. A CPU fence alone cannot make shared Rust byte buffers race-free.
    fn lightweight_barrier(&mut self, _machine: &mut Machine, pc: u32) -> Result<(), Fault> {
        Err(Fault::NativeMemoryOrderingUnavailable { pc })
    }
    /// Native timebase observation at an original instruction boundary. A host
    /// must supply its clock explicitly; absent providers never invent ticks.
    /// The emitter commits the destination only after this method succeeds.
    fn read_timebase(&mut self, _machine: &mut Machine, pc: u32) -> Result<u64, Fault> {
        Err(Fault::TimebaseUnavailable { pc })
    }
}
pub struct RejectServices;
impl Services for RejectServices {
    fn call(&mut self, _machine: &mut Machine, target: u32) -> Result<(), Fault> {
        Err(Fault::ServiceUnavailable { target })
    }
}

// PowerPC FPSCR uses architectural bit numbers from the most significant bit.
const FPSCR_FX: u32 = 0x8000_0000;
const FPSCR_XX: u32 = 0x0200_0000;
const FPSCR_FR: u32 = 0x0004_0000;
const FPSCR_FI: u32 = 0x0002_0000;
const FPSCR_FPRF: u32 = 0x0001_f000;

fn supported_fpscr(fpscr: u32) -> bool {
    // Default RN, disabled exceptions and IEEE mode only; the reserved bit and
    // derived summaries must also be consistent. Existing exception flags may
    // be set, including XX=1 with FX explicitly cleared by earlier software.
    fpscr & 0x4000_08ff == 0 && (fpscr & 0x2000_0000 != 0) == (fpscr & 0x01f8_0700 != 0)
}

fn result_fpscr(fpscr: u32, bits: u32, rounded: bool, inexact: bool) -> u32 {
    let negative = bits >> 31 != 0;
    let zero = bits & 0x7fff_ffff == 0;
    let class = match (negative, zero) {
        (false, false) => 4,
        (true, false) => 8,
        (false, true) => 2,
        (true, true) => 18,
    };
    let mut result = (fpscr & !(FPSCR_FR | FPSCR_FI | FPSCR_FPRF)) | (class << 12);
    if rounded {
        result |= FPSCR_FR;
    }
    if inexact {
        result |= FPSCR_FI | FPSCR_XX;
        // FX is not simply the OR of exception flags: only a newly set
        // exception bit sets it implicitly (PowerPC 2.02 Book I, p.87).
        if fpscr & FPSCR_XX == 0 {
            result |= FPSCR_FX;
        }
    }
    result
}

/// Checked finite normal/zero lfs data, preserving all existing status flags.
pub fn exact_lfs(bits: u32, fpscr: u32) -> Result<f64, Fault> {
    let value = f32::from_bits(bits);
    if !supported_fpscr(fpscr) || !value.is_finite() || (value != 0.0 && !value.is_normal()) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok(f64::from(value))
}

/// Checked arithmetic-data subset for stfs; refuses lossy or exceptional casts.
pub fn exact_stfs(value: f64, fpscr: u32) -> Result<u32, Fault> {
    let single = value as f32;
    if !supported_fpscr(fpscr)
        || !value.is_finite()
        || f64::from(single) != value
        || (single != 0.0 && !single.is_normal())
    {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok(single.to_bits())
}

/// Exact f32 operands/results only, with architectural result/status updates.
/// Unsupported inputs leave the caller's destination and FPSCR untouched.
pub fn exact_fadds(a: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    let supported = |x: f64| {
        x.is_finite()
            && f64::from(x as f32) == x
            && (x == 0.0 || x.abs() >= f64::from(f32::MIN_POSITIVE))
    };
    if !supported_fpscr(fpscr) || !supported(a) || !supported(b) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let sum = a + b;
    // Error-free TwoSum detects small operands lost even in the f64 addition.
    let b_virtual = sum - a;
    let residue = (a - (sum - b_virtual)) + (b - b_virtual);
    let single = sum as f32;
    if residue != 0.0
        || !single.is_finite()
        || (single != 0.0 && !single.is_normal())
        || f64::from(single) != sum
    {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok((
        f64::from(single),
        result_fpscr(fpscr, single.to_bits(), false, false),
    ))
}

/// Correctly rounded finite single division using an exact integer ratio.
/// Only RN=nearest/even, normal nonzero operands (or a zero numerator), and
/// normal/zero results are implemented. Exceptional/denormal cases fault.
pub fn bounded_fdivs(a: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    let a_bits = exact_stfs(a, fpscr)?;
    let b_bits = exact_stfs(b, fpscr)?;
    let sign = (a_bits ^ b_bits) & 0x8000_0000;
    if b_bits & 0x7fff_ffff == 0 {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    if a_bits & 0x7fff_ffff == 0 {
        return Ok((
            f64::from(f32::from_bits(sign)),
            result_fpscr(fpscr, sign, false, false),
        ));
    }
    let a_significand = u64::from((a_bits & 0x007f_ffff) | 0x0080_0000);
    let b_significand = u64::from((b_bits & 0x007f_ffff) | 0x0080_0000);
    let normalize = u32::from(a_significand < b_significand);
    let mut exponent =
        ((a_bits >> 23) & 255) as i32 - ((b_bits >> 23) & 255) as i32 - normalize as i32;
    if !(-126..=127).contains(&exponent) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let numerator = a_significand << (23 + normalize);
    let mut quotient = numerator / b_significand;
    let remainder = numerator % b_significand;
    let increment =
        remainder * 2 > b_significand || (remainder * 2 == b_significand && quotient & 1 != 0);
    quotient += u64::from(increment);
    if quotient == 1 << 24 {
        quotient >>= 1;
        exponent += 1;
    }
    if exponent > 127 {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let bits = sign | (((exponent + 127) as u32) << 23) | (quotient as u32 & 0x007f_ffff);
    Ok((
        f64::from(f32::from_bits(bits)),
        result_fpscr(fpscr, bits, increment, remainder != 0),
    ))
}

// The following finite arithmetic uses exact binary integer significands.
// No host rounding mode, float cast, or fused operation determines its result.
struct RoundedBinary {
    significand: u64,
    exponent: i32,
    incremented: bool,
    inexact: bool,
}

fn round_binary(magnitude: u128, scale: i32, precision: u32) -> RoundedBinary {
    debug_assert!(magnitude != 0);
    let high_bit = 127 - magnitude.leading_zeros();
    let mut exponent = high_bit as i32 + scale;
    let (mut significand, incremented, inexact) = if high_bit >= precision {
        let shift = high_bit + 1 - precision;
        let retained = magnitude >> shift;
        let remainder = magnitude & ((1_u128 << shift) - 1);
        let half = 1_u128 << (shift - 1);
        let incremented = remainder > half || (remainder == half && retained & 1 != 0);
        (
            retained as u64 + u64::from(incremented),
            incremented,
            remainder != 0,
        )
    } else {
        (
            (magnitude << (precision - 1 - high_bit)) as u64,
            false,
            false,
        )
    };
    if significand == 1_u64 << precision {
        significand >>= 1;
        exponent += 1;
    }
    RoundedBinary {
        significand,
        exponent,
        incremented,
        inexact,
    }
}

fn finite_parts(value: f64) -> Result<(bool, u64, i32), Fault> {
    let bits = value.to_bits();
    let sign = bits >> 63 != 0;
    let exponent = (bits >> 52) & 0x7ff;
    let fraction = bits & 0x000f_ffff_ffff_ffff;
    if exponent == 0 && fraction == 0 {
        return Ok((sign, 0, 0));
    }
    if exponent == 0 || exponent == 0x7ff {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok((sign, fraction | (1_u64 << 52), exponent as i32 - 1023 - 52))
}

fn rounded_result(
    sign: bool,
    magnitude: u128,
    scale: i32,
    single: bool,
    fpscr: u32,
) -> Result<(f64, u32), Fault> {
    let sign32 = u32::from(sign) << 31;
    if magnitude == 0 {
        return Ok((
            f64::from_bits(u64::from(sign) << 63),
            result_fpscr(fpscr, sign32, false, false),
        ));
    }
    // PowerPC detects tininess before rounding. A tiny exact intermediate
    // can round to MIN_POSITIVE yet still require unsupported underflow flags.
    let exact_exponent = (127 - magnitude.leading_zeros()) as i32 + scale;
    if exact_exponent < if single { -126 } else { -1022 } {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let rounded = round_binary(magnitude, scale, if single { 24 } else { 53 });
    let value = if single {
        if !(-126..=127).contains(&rounded.exponent) {
            return Err(Fault::UnsupportedFloatingPoint);
        }
        let bits = sign32
            | ((rounded.exponent + 127) as u32) << 23
            | (rounded.significand as u32 & 0x007f_ffff);
        f64::from(f32::from_bits(bits))
    } else {
        if !(-1022..=1023).contains(&rounded.exponent) {
            return Err(Fault::UnsupportedFloatingPoint);
        }
        let bits = (u64::from(sign) << 63)
            | ((rounded.exponent + 1023) as u64) << 52
            | (rounded.significand & 0x000f_ffff_ffff_ffff);
        f64::from_bits(bits)
    };
    // Both formats have the same class for a finite normal result of this sign.
    Ok((
        value,
        result_fpscr(
            fpscr,
            sign32 | 0x0080_0000,
            rounded.incremented,
            rounded.inexact,
        ),
    ))
}

/// Raw signed 64-bit integer FPR bits to normal/zero double, nearest/even.
pub fn bounded_fcfid(raw: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let integer = raw.to_bits() as i64;
    rounded_result(
        integer < 0,
        u128::from(integer.unsigned_abs()),
        0,
        false,
        fpscr,
    )
}

/// Normal/zero double to normal/zero single, nearest/even; exceptional or
/// subnormal inputs/results remain outside the implemented subset.
pub fn bounded_frsp(value: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let (sign, magnitude, scale) = finite_parts(value)?;
    rounded_result(sign, u128::from(magnitude), scale, true, fpscr)
}

/// Exactly single-representable normal/zero operands, rounded single product.
pub fn bounded_fmuls(a: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    exact_stfs(a, fpscr)?;
    exact_stfs(b, fpscr)?;
    let (a_sign, a_magnitude, a_scale) = finite_parts(a)?;
    let (b_sign, b_magnitude, b_scale) = finite_parts(b)?;
    rounded_result(
        a_sign ^ b_sign,
        u128::from(a_magnitude) * u128::from(b_magnitude),
        a_scale + b_scale,
        true,
        fpscr,
    )
}

/// Single fused multiply-add with exactly single-representable normal/zero
/// operands. The exact product and aligned sum are rounded only once, with
/// FPSCR status derived from that final result (PowerPC Book I 2.02, p.113).
/// Oversized exact alignments, nondefault controls and exceptional inputs or
/// results remain explicit faults; no host fused operation supplies the result.
pub fn bounded_fmadds(a: f64, c: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    let a = exact_stfs(a, fpscr)?;
    let c = exact_stfs(c, fpscr)?;
    let b = exact_stfs(b, fpscr)?;
    let (sign, magnitude, scale) = vector_fp::single_fused_parts(a, c, b)?;
    rounded_result(sign, magnitude, scale, true, fpscr)
}

/// Finite normal/zero double addition with exponent gaps up to 74 bits.
/// This bound keeps the exact aligned sum in u128; larger gaps fault rather
/// than silently discard a contribution or guess floating status.
pub fn bounded_fadd(a: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    bounded_add_precision(a, b, fpscr, false)
}

fn bounded_add_precision(a: f64, b: f64, fpscr: u32, single: bool) -> Result<(f64, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    if single {
        exact_stfs(a, fpscr)?;
        exact_stfs(b, fpscr)?;
    }
    let (a_sign, a_magnitude, a_scale) = finite_parts(a)?;
    let (b_sign, b_magnitude, b_scale) = finite_parts(b)?;
    if a_magnitude == 0 && b_magnitude == 0 {
        return rounded_result(a_sign && b_sign, 0, 0, single, fpscr);
    }
    if a_magnitude == 0 {
        return rounded_result(b_sign, u128::from(b_magnitude), b_scale, single, fpscr);
    }
    if b_magnitude == 0 {
        return rounded_result(a_sign, u128::from(a_magnitude), a_scale, single, fpscr);
    }
    if (a_scale - b_scale).unsigned_abs() > 74 {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let scale = a_scale.min(b_scale);
    let a_aligned = u128::from(a_magnitude) << (a_scale - scale);
    let b_aligned = u128::from(b_magnitude) << (b_scale - scale);
    let (sign, magnitude) = if a_sign == b_sign {
        (a_sign, a_aligned + b_aligned)
    } else if a_aligned >= b_aligned {
        (a_sign && a_aligned != b_aligned, a_aligned - b_aligned)
    } else {
        (b_sign, b_aligned - a_aligned)
    };
    rounded_result(sign, magnitude, scale, single, fpscr)
}

pub fn bounded_fsub(a: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    bounded_fadd(a, f64::from_bits(b.to_bits() ^ (1_u64 << 63)), fpscr)
}

/// Single subtraction with exactly single-representable normal/zero operands,
/// exponent gaps at most 74, and direct rounding of the exact difference.
pub fn bounded_fsubs(a: f64, b: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    bounded_add_precision(a, f64::from_bits(b.to_bits() ^ (1_u64 << 63)), fpscr, true)
}

/// Finite normal/zero unordered-compare subset. Only FPCC changes; the separate
/// classification C bit, rounding flags and sticky exceptions are preserved.
/// The caller writes its selected CR field and clears only FPCC unknown bits.
pub fn bounded_fcmpu(a: f64, b: f64, fpscr: u32) -> Result<(u8, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    finite_parts(a)?;
    finite_parts(b)?;
    let comparison = if a < b {
        8
    } else if a > b {
        4
    } else {
        2
    };
    Ok((
        comparison,
        (fpscr & !0x0000_f000) | (u32::from(comparison) << 12),
    ))
}

/// Truncate a finite normal/zero double to in-range signed 64-bit integer bits.
/// FPRF is architecturally undefined: zero here is only canonical storage;
/// the caller must mark 0x0001_f000 unknown, not report zero as known status.
pub fn bounded_fctidz(value: f64, fpscr: u32) -> Result<(f64, u32), Fault> {
    if !supported_fpscr(fpscr) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let (sign, magnitude, scale) = finite_parts(value)?;
    let (integer, inexact) = if magnitude == 0 {
        (0, false)
    } else if scale >= 0 {
        if scale > 11 {
            return Err(Fault::UnsupportedFloatingPoint);
        }
        (magnitude << scale, false)
    } else {
        let shift = scale.unsigned_abs();
        if shift >= 64 {
            (0, true)
        } else {
            (magnitude >> shift, magnitude & ((1_u64 << shift) - 1) != 0)
        }
    };
    let limit = if sign { 1_u64 << 63 } else { i64::MAX as u64 };
    if integer > limit {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let bits = if sign {
        integer.wrapping_neg()
    } else {
        integer
    };
    let status = result_fpscr(fpscr, 0, false, inexact) & !FPSCR_FPRF;
    Ok((f64::from_bits(bits), status))
}

/// FSEL uses the nonnegative source for both signed zeros and the negative
/// source for every NaN. Payloads are never evaluated by host arithmetic.
pub fn fsel_nonnegative(value: f64) -> bool {
    let bits = value.to_bits();
    let magnitude = bits & 0x7fff_ffff_ffff_ffff;
    magnitude == 0 || (bits >> 63 == 0 && magnitude <= 0x7ff0_0000_0000_0000)
}

/// VUPKD3D128 NORMSHORT2/4 produces biased floating-point *bits*, not
/// numerically normalized floats. The minimum signed halfword denotes the
/// canonical quiet NaN. Source bytes and output lanes use guest memory order.
/// This pure vector operation leaves scalar floating status untouched.
pub fn unpack_normalized_shorts(source: [u8; 16], four: bool) -> [u8; 16] {
    let count = if four { 4 } else { 2 };
    let start = 16 - count * 2;
    let mut result = [0_u8; 16];
    if !four {
        result[12..16].copy_from_slice(&0x3f80_0000_u32.to_be_bytes());
    }
    for lane in 0..count {
        let offset = start + lane * 2;
        let value = i16::from_be_bytes([source[offset], source[offset + 1]]);
        let bits = if value == i16::MIN {
            0x7fc0_0000
        } else {
            (0x4040_0000_i32 + i32::from(value)) as u32
        };
        result[lane * 4..lane * 4 + 4].copy_from_slice(&bits.to_be_bytes());
    }
    result
}

/// VADDSWS only when every signed sum fits: VSCR[SAT] is then unchanged.
/// Saturating cases require unimplemented vector status and fault before any
/// destination write, rather than returning clamped data with invented status.
pub fn bounded_vector_add_signed_words(a: [u8; 16], b: [u8; 16]) -> Result<[u8; 16], Fault> {
    let mut result = [0; 16];
    for lane in 0..4 {
        let start = lane * 4;
        let left = i32::from_be_bytes(a[start..start + 4].try_into().unwrap());
        let right = i32::from_be_bytes(b[start..start + 4].try_into().unwrap());
        let sum = left
            .checked_add(right)
            .ok_or(Fault::UnsupportedIntegerState)?;
        result[start..start + 4].copy_from_slice(&sum.to_be_bytes());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atomic_add_direct_api_rejects_all_aliases_and_out_of_range_registers() {
        let valid = [11, 8, 3, 7, 6, 13];
        let mut invalid = Vec::new();
        for a in 0..6 {
            for b in a + 1..6 {
                let mut registers = valid;
                registers[a] = registers[b];
                invalid.push(registers);
            }
            let mut registers = valid;
            registers[a] = 32;
            invalid.push(registers);
        }
        for registers in invalid {
            let mut m = Machine {
                exclusive_single_thread: true,
                ..Machine::default()
            };
            m.ctx.gpr[11] = 0x2000;
            m.ctx.gpr[3] = 19;
            m.ctx.cr = 0x1234_5678;
            m.ctx.xer = 0xa000_0000;
            m.memory.map(GuestAddr(0x2000), vec![0x89; 4]).unwrap();
            let before = m.ctx.clone();
            assert_eq!(
                m.reconstruct_atomic_add(0x3000, registers),
                Err(Fault::NativeReconstructionUnavailable { pc: 0x3000 })
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            assert_eq!((m.ctx.cr, m.ctx.xer), (before.cr, before.xer));
            assert!((0..32).all(|r| m.gpr_known(r)));
            assert_eq!(m.memory.load_u32(GuestAddr(0x2000)).unwrap(), 0x8989_8989);
            assert_eq!(m.native_block_budget, 100_000);
            assert_eq!(m.instruction_budget, 1_000_000);
            assert!(m.reconstructed_blocks.is_empty());
        }
    }
    #[test]
    fn reconstruction_rejects_zero_result_register_even_when_called_directly() {
        let mut m = Machine {
            exclusive_single_thread: true,
            ..Machine::default()
        };
        m.ctx.gpr[5] = 0x2000;
        m.memory
            .map(GuestAddr(0x2000), 8_u32.to_be_bytes().to_vec())
            .unwrap();
        assert_eq!(
            m.reconstruct_atomic_increment(0x3000, 5, 0, 7, 13),
            Err(Fault::NativeReconstructionUnavailable { pc: 0x3000 })
        );
        assert_eq!(m.memory.load_u32(GuestAddr(0x2000)).unwrap(), 8);
        assert!(m.reconstructed_blocks.is_empty());
    }
    #[test]
    fn trap_options_compare_signed_and_unsigned_words_with_sign_extended_immediate() {
        let m = Machine::default();
        // -2 is signed-less than -1, but unsigned-greater than zero.
        for (value, immediate, options, expected) in [
            (0xffff_fffe, -1, 16, true),
            (0xffff_fffe, -1, 8, false),
            (0xffff_fffe, 0, 1, true),
            (0xffff_fffe, 0, 2, false),
            (0xffff_ffff, -1, 4, true),
            (0, -1, 2, true),
            (0, -1, 8, true),
            (0, 0, 0, false),
        ] {
            assert_eq!(
                m.trap_word_immediate(value, immediate, options, 4, 8)
                    .is_err(),
                expected
            );
        }
    }
    #[test]
    fn big_endian_and_high_guest_address() {
        let mut m = GuestMemory::default();
        m.map(GuestAddr(0xffff_fff0), vec![0; 16]).unwrap();
        m.store_u32(GuestAddr(0xffff_fff0), 0x12345678).unwrap();
        assert_eq!(
            m.read::<4>(GuestAddr(0xffff_fff0), 1).unwrap(),
            [0x12, 0x34, 0x56, 0x78]
        );
        m.store_u64(GuestAddr(0xffff_fff8), u64::MAX).unwrap();
        assert_eq!(m.load_u64(GuestAddr(0xffff_fff8)).unwrap(), u64::MAX);
    }
    #[test]
    fn rejects_faults_without_partial_write() {
        let mut m = GuestMemory::default();
        m.map(GuestAddr(0x1000), vec![0; 8]).unwrap();
        assert_eq!(
            m.map(GuestAddr(0x1004), vec![0; 8]),
            Err(Fault::InvalidMapping)
        );
        assert!(matches!(
            m.store_u32(GuestAddr(0x1001), 7),
            Err(Fault::Misaligned { .. })
        ));
        assert!(matches!(
            m.write(GuestAddr(0x1004), [7; 8], 4),
            Err(Fault::Unmapped { .. })
        ));
        assert_eq!(m.load_u64(GuestAddr(0x1000)).unwrap(), 0);
        assert!(m.map(GuestAddr(u32::MAX), vec![0; 2]).is_err());
        assert!(m.read::<8>(GuestAddr(0xffff_fffc), 4).is_err());
    }
    #[test]
    fn effective_address_wraps_only_in_guest_width() {
        let mut m = Machine::default();
        m.ctx.gpr[3] = 0xfeed_beef_ffff_fffc;
        assert_eq!(m.ea(3, 8), GuestAddr(4));
        assert_eq!(m.ea(0, -4), GuestAddr(0xffff_fffc));
    }
    #[test]
    fn numerical_scope_is_enforced() {
        assert_eq!(exact_fadds(1.5, -0.5, 0), Ok((1.0, 0x4000)));
        for (a, b, f) in [
            (f64::NAN, 1.0, 0),
            (f64::INFINITY, 1.0, 0),
            (1.0, 2_f64.powi(-30), 0),
            (1.0, 1.0, 1),
            (1.0, f64::from(f32::from_bits(1)), 0),
            (1.0, 2_f64.powi(-100), 0),
        ] {
            assert_eq!(exact_fadds(a, b, f), Err(Fault::UnsupportedFloatingPoint));
        }
        assert_eq!(
            exact_fadds(-0.0, -0.0, 0).unwrap().0.to_bits(),
            (-0_f64).to_bits()
        );
    }
    #[test]
    fn bounded_calls() {
        let mut m = Machine {
            call_budget: 1,
            ..Machine::default()
        };
        m.enter(0x1234).unwrap();
        assert_eq!(m.enter(0x1234), Err(Fault::CallBudgetExhausted));
        assert_eq!(m.calls, [0x1234]);
    }
    #[test]
    fn atomic_mapping_rejects_all_changes_for_overlap_overflow_and_conflict() {
        let mut memory = GuestMemory::default();
        memory.map(GuestAddr(0x2000), vec![0xab; 16]).unwrap();
        for batch in [
            vec![
                (GuestAddr(0x1000), vec![1; 16]),
                (GuestAddr(0x2000), vec![2; 16]),
            ],
            vec![
                (GuestAddr(0x1000), vec![1; 16]),
                (GuestAddr(0x1008), vec![2; 16]),
            ],
            vec![
                (GuestAddr(0x1000), vec![1; 16]),
                (GuestAddr(u32::MAX), vec![2; 2]),
            ],
            vec![
                (GuestAddr(0x1000), vec![1; 16]),
                (GuestAddr(0x3000), vec![]),
            ],
        ] {
            assert_eq!(memory.map_regions_atomic(batch), Err(Fault::InvalidMapping));
            assert!(memory.range_is_unmapped(GuestAddr(0x1000), 16));
            assert_eq!(memory.read::<16>(GuestAddr(0x2000), 1).unwrap(), [0xab; 16]);
        }
        memory
            .map_regions_atomic(vec![
                (GuestAddr(0x1000), vec![1; 16]),
                (GuestAddr(0x3000), vec![2; 16]),
            ])
            .unwrap();
        assert_eq!(memory.validate_range(GuestAddr(0x1000), 16, 8), Ok(()));
        assert!(memory.validate_range(GuestAddr(0x1000), 17, 8).is_err());
        assert!(memory.validate_range(GuestAddr(0x1000), 0, 8).is_err());
        assert!(memory.validate_range(GuestAddr(0x1000), 4, 0).is_err());
        assert!(!memory.range_is_unmapped(GuestAddr(u32::MAX), 2));
        assert!(!memory.range_is_unmapped(GuestAddr(0x1000), 4));
        assert_eq!(memory.load_u32(GuestAddr(0x3000)).unwrap(), 0x02020202);
        let regions: Vec<_> = memory.regions().collect();
        assert_eq!(
            regions.iter().map(|r| r.0.0).collect::<Vec<_>>(),
            [0x2000, 0x1000, 0x3000]
        );
        assert_eq!(regions[0].1, [0xab; 16]);
    }
    #[test]
    fn exact_unmap_rejects_partial_or_missing_regions_and_preserves_neighbors() {
        let mut memory = GuestMemory::default();
        for (address, value) in [(0x1000, 0xa1), (0x1010, 0xb2), (0xffff_fff0, 0xc3)] {
            memory.map(GuestAddr(address), vec![value; 16]).unwrap();
        }
        let snapshot = |m: &GuestMemory| {
            m.regions()
                .map(|(address, bytes)| (address, bytes.to_vec()))
                .collect::<Vec<_>>()
        };
        let before = snapshot(&memory);
        for (address, size) in [
            (0x1000, 0),
            (0x1000, 8),
            (0x1000, 32),
            (0x1008, 8),
            (0x2000, 16),
            (0xffff_fff0, 17),
        ] {
            assert_eq!(
                memory.unmap_exact(GuestAddr(address), size),
                Err(Fault::InvalidMapping)
            );
            assert_eq!(snapshot(&memory), before);
        }
        memory.unmap_exact(GuestAddr(0x1010), 16).unwrap();
        assert!(memory.read::<1>(GuestAddr(0x1010), 1).is_err());
        assert_eq!(memory.read::<16>(GuestAddr(0x1000), 1).unwrap(), [0xa1; 16]);
        assert_eq!(
            memory.read::<16>(GuestAddr(0xffff_fff0), 1).unwrap(),
            [0xc3; 16]
        );
        let after = snapshot(&memory);
        assert_eq!(
            memory.unmap_exact(GuestAddr(0x1010), 16),
            Err(Fault::InvalidMapping)
        );
        assert_eq!(snapshot(&memory), after);
        memory.map(GuestAddr(0x1010), vec![0; 16]).unwrap();
        assert_eq!(memory.read::<16>(GuestAddr(0x1010), 1).unwrap(), [0; 16]);
        memory.unmap_exact(GuestAddr(0xffff_fff0), 16).unwrap();
        assert!(memory.range_is_unmapped(GuestAddr(0xffff_fff0), 16));
    }
}
