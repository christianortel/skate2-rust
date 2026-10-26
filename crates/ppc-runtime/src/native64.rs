//! Three source-pinned doubleword exchanges under actual shared RAM ownership.
//! No original MSR/reservation instruction is executed or generally implemented.
use crate::{Fault, GuestAddr, Machine};
use std::sync::atomic::{Ordering, fence};

/// Full-width native receipt. Keep the existing word32 receipt unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconstructedBlock64 {
    pub pc: u32,
    pub kind: &'static str,
    pub address: GuestAddr,
    pub previous: u64,
    pub result: u64,
    pub stored: u64,
}

impl Machine {
    /// Complete only a pinned six-word LDARX/STDCX exchange. The coordinator's
    /// real live RAM lease excludes guest writers and supplies host publication;
    /// a caller-set exclusive flag or cloned memory is not sufficient authority.
    /// Register order is address, old doubleword, source, saved MSR, r13 input.
    pub fn reconstruct_atomic_exchange64(
        &mut self,
        pc: u32,
        address_register: usize,
        old_register: usize,
        source_register: usize,
        saved_register: usize,
        disable_register: usize,
    ) -> Result<(), Fault> {
        self.last_pc = Some(pc);
        let registers = [
            address_register,
            old_register,
            source_register,
            saved_register,
            disable_register,
        ];
        if registers.iter().any(|&r| r >= 32)
            || registers
                .iter()
                .enumerate()
                .any(|(i, r)| registers[..i].contains(r))
            || disable_register != 13
            || !self.exclusive_single_thread
            || !self.memory.has_current_process_lease()
            || self.native_block_budget == 0
        {
            return Err(Fault::NativeReconstructionUnavailable { pc });
        }
        self.require_known_gprs(
            (1 << address_register) | (1 << source_register) | (1 << disable_register),
        )?;
        let address = GuestAddr(self.ctx.gpr[address_register] as u32);
        // The aligned API checks all eight bytes in one owned ordinary-RAM
        // mapping before any write. No device/MMIO mappings exist here.
        self.memory.validate_range(address, 8, 8)?;
        let previous = self.memory.load_u64(address)?;
        let stored = self.ctx.gpr[source_register];
        self.reconstructed_blocks64
            .try_reserve(1)
            .map_err(|_| Fault::InvalidMapping)?;
        // Nothing from validation through commit releases the real lease or
        // invokes a callback. Mutex publication plus these actual host fences
        // is stronger than the admitted loop's ordinary-RAM ordering contract.
        fence(Ordering::SeqCst);
        self.memory.store_u64(address, stored)?;
        self.ctx.gpr[old_register] = previous;
        self.mark_gprs_known(1 << old_register);
        self.invalidate_gpr(saved_register, pc);
        self.set_cr_field(0, 2 | ((self.ctx.xer >> 31) & 1));
        self.native_block_budget -= 1;
        self.reconstructed_blocks64.push(ReconstructedBlock64 {
            pc,
            kind: "exclusive_doubleword_exchange",
            address,
            previous,
            result: previous,
            stored,
        });
        fence(Ordering::SeqCst);
        Ok(())
    }
}
