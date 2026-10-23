//! Process-owned dynamic TLS indices and registered per-thread value buffers.
//! Slot ownership is process state; values remain in checked guest memory.
use ppc_runtime::{Fault, GuestAddr, Machine};

#[derive(Debug)]
pub struct NativeTls {
    free: [u32; 8],
    slot_count: u32,
    threads: Vec<ThreadValues>,
}

#[derive(Debug)]
struct ThreadValues {
    thread: u32,
    dynamic_base: u32,
}

impl NativeTls {
    /// The current implementation accepts the rounded, declared slot count.
    /// Unrecognized thread contexts fault until their lifecycle is implemented.
    pub fn new(slot_count: u32, thread: u32, dynamic_base: u32) -> Result<Self, Fault> {
        if slot_count == 0
            || slot_count > 256
            || !slot_count.is_multiple_of(4)
            || thread == 0
            || !thread.is_multiple_of(4)
            || thread.checked_add(0x68).is_none()
            || dynamic_base == 0
            || !dynamic_base.is_multiple_of(4)
            || u64::from(dynamic_base) + u64::from(slot_count) * 4 > 1_u64 << 32
        {
            return Err(Fault::InvalidMapping);
        }
        let mut free = [0; 8];
        for index in 0..slot_count {
            free[(index / 32) as usize] |= 1 << (31 - index % 32);
        }
        Ok(Self {
            free,
            slot_count,
            threads: vec![ThreadValues {
                thread,
                dynamic_base,
            }],
        })
    }

    /// The coordinator registers only a newly created, zeroed value buffer.
    /// Static template bytes precede it and are never copied from another thread.
    pub fn register_thread(
        &mut self,
        machine: &Machine,
        thread: u32,
        dynamic_base: u32,
        target: u32,
    ) -> Result<(), Fault> {
        let unavailable = || Fault::ServiceUnavailable { target };
        Self::new(self.slot_count, thread, dynamic_base)?;
        let end = u64::from(dynamic_base) + u64::from(self.slot_count) * 4;
        if self.threads.len() >= 256
            || self.threads.iter().any(|entry| {
                entry.thread == thread
                    || (u64::from(dynamic_base)
                        < u64::from(entry.dynamic_base) + u64::from(self.slot_count) * 4
                        && end > u64::from(entry.dynamic_base))
            })
        {
            return Err(unavailable());
        }
        if machine.memory.load_u32(GuestAddr(thread + 0x68))? != dynamic_base {
            return Err(unavailable());
        }
        machine
            .memory
            .validate_range(GuestAddr(dynamic_base), self.slot_count as usize * 4, 4)?;
        for index in 0..self.slot_count {
            if machine
                .memory
                .load_u32(GuestAddr(dynamic_base + index * 4))?
                != 0
            {
                return Err(unavailable());
            }
        }
        self.threads.try_reserve(1).map_err(|_| unavailable())?;
        self.threads.push(ThreadValues {
            thread,
            dynamic_base,
        });
        Ok(())
    }

    pub fn unregister_thread(&mut self, thread: u32, target: u32) -> Result<(), Fault> {
        let index = self
            .threads
            .iter()
            .position(|entry| entry.thread == thread)
            .ok_or(Fault::ServiceUnavailable { target })?;
        self.threads.remove(index);
        Ok(())
    }

    fn context(&self, machine: &Machine, target: u32) -> Result<u32, Fault> {
        let unavailable = || Fault::ServiceUnavailable { target };
        machine.require_known_gprs(1 << 13)?;
        let pcr = u32::try_from(machine.ctx.gpr[13]).map_err(|_| unavailable())?;
        if pcr == 0 {
            return Err(unavailable());
        }
        let dpc = pcr.checked_add(0x150).ok_or_else(unavailable)?;
        let current = pcr.checked_add(0x100).ok_or_else(unavailable)?;
        let thread = machine.memory.load_u32(GuestAddr(current))?;
        let entry = self
            .threads
            .iter()
            .find(|entry| entry.thread == thread)
            .ok_or_else(unavailable)?;
        if machine.memory.load_u32(GuestAddr(dpc))? != 0
            || machine.memory.load_u32(GuestAddr(thread + 0x68))? != entry.dynamic_base
        {
            return Err(unavailable());
        }
        machine.memory.validate_range(
            GuestAddr(entry.dynamic_base),
            self.slot_count as usize * 4,
            4,
        )?;
        Ok(entry.dynamic_base)
    }

    fn slot(&self, base: u32, index: u32, target: u32) -> Result<(usize, u32, GuestAddr), Fault> {
        if index >= self.slot_count {
            return Err(Fault::ServiceUnavailable { target });
        }
        let word = (index / 32) as usize;
        let bit = 1 << (31 - index % 32);
        if self.free[word] & bit != 0 {
            return Err(Fault::ServiceUnavailable { target });
        }
        Ok((word, bit, GuestAddr(base + index * 4)))
    }

    fn clear_across_threads(
        &self,
        machine: &mut Machine,
        index: u32,
        target: u32,
    ) -> Result<(), Fault> {
        // Validate every live buffer before the first byte or allocation-bit change.
        for entry in &self.threads {
            if machine.memory.load_u32(GuestAddr(entry.thread + 0x68))? != entry.dynamic_base {
                return Err(Fault::ServiceUnavailable { target });
            }
            machine.memory.validate_range(
                GuestAddr(entry.dynamic_base),
                self.slot_count as usize * 4,
                4,
            )?;
        }
        for entry in &self.threads {
            machine
                .memory
                .store_u32(GuestAddr(entry.dynamic_base + index * 4), 0)?;
        }
        Ok(())
    }

    pub fn allocate(&mut self, machine: &mut Machine, target: u32) -> Result<u32, Fault> {
        self.context(machine, target)?;
        for word in 0..self.free.len() {
            let leading = self.free[word].leading_zeros();
            if leading == 32 {
                continue;
            }
            let index = word as u32 * 32 + leading;
            self.clear_across_threads(machine, index, target)?;
            self.free[word] &= !(1 << (31 - leading));
            return Ok(index);
        }
        Ok(u32::MAX)
    }

    pub fn get(&self, machine: &Machine, index: u32, target: u32) -> Result<u32, Fault> {
        let base = self.context(machine, target)?;
        let (_, _, address) = self.slot(base, index, target)?;
        machine.memory.load_u32(address)
    }

    pub fn set(
        &mut self,
        machine: &mut Machine,
        index: u32,
        value: u32,
        target: u32,
    ) -> Result<u32, Fault> {
        let base = self.context(machine, target)?;
        let (_, _, address) = self.slot(base, index, target)?;
        machine.memory.store_u32(address, value)?;
        Ok(1)
    }

    pub fn free(&mut self, machine: &mut Machine, index: u32, target: u32) -> Result<u32, Fault> {
        let base = self.context(machine, target)?;
        if index == u32::MAX {
            return Ok(0);
        }
        let (word, bit, _) = self.slot(base, index, target)?;
        self.clear_across_threads(machine, index, target)?;
        self.free[word] |= bit;
        Ok(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PCR: u32 = 0x1000;
    const THREAD: u32 = 0x2000;
    const STATIC: u32 = 0x3000;
    const DYNAMIC: u32 = STATIC + 8;
    const TARGET: u32 = 0x4000;

    #[test]
    fn process_slot_ownership_has_independent_thread_values_and_transactional_free() {
        let (mut machine, mut tls) = fixture();
        machine
            .memory
            .map(GuestAddr(0x8068), 0x9000_u32.to_be_bytes().to_vec())
            .unwrap();
        machine.memory.map(GuestAddr(0x9000), vec![0; 256]).unwrap();
        tls.register_thread(&machine, 0x8000, 0x9000, TARGET)
            .unwrap();
        assert!(
            tls.register_thread(&machine, 0x8000, 0x9000, TARGET)
                .is_err()
        );
        assert_eq!(tls.allocate(&mut machine, TARGET), Ok(0));
        tls.set(&mut machine, 0, 0x1111, TARGET).unwrap();
        machine
            .memory
            .store_u32(GuestAddr(PCR + 0x100), 0x8000)
            .unwrap();
        assert_eq!(tls.get(&machine, 0, TARGET), Ok(0));
        tls.set(&mut machine, 0, 0x2222, TARGET).unwrap();
        assert_eq!(machine.memory.load_u32(GuestAddr(DYNAMIC)), Ok(0x1111));
        assert_eq!(tls.allocate(&mut machine, TARGET), Ok(1));
        assert_eq!(tls.free(&mut machine, 0, TARGET), Ok(1));
        assert_eq!(machine.memory.load_u32(GuestAddr(DYNAMIC)), Ok(0));
        assert_eq!(machine.memory.load_u32(GuestAddr(0x9000)), Ok(0));
        machine
            .memory
            .store_u32(GuestAddr(PCR + 0x100), THREAD)
            .unwrap();
        tls.set(&mut machine, 1, 0x3333, TARGET).unwrap();
        let free = tls.free;
        machine.memory.unmap_exact(GuestAddr(0x9000), 256).unwrap();
        assert!(tls.free(&mut machine, 1, TARGET).is_err());
        assert!(tls.allocate(&mut machine, TARGET).is_err());
        assert_eq!(tls.free, free);
        assert_eq!(machine.memory.load_u32(GuestAddr(DYNAMIC + 4)), Ok(0x3333));
        tls.unregister_thread(0x8000, TARGET).unwrap();
        assert_eq!(tls.free(&mut machine, 1, TARGET), Ok(1));
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(STATIC), 4).unwrap(),
            [0xab; 8]
        );
    }

    fn fixture() -> (Machine, NativeTls) {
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
            .map(GuestAddr(THREAD + 0x68), DYNAMIC.to_be_bytes().to_vec())
            .unwrap();
        machine
            .memory
            .map(GuestAddr(STATIC), vec![0xab; 264])
            .unwrap();
        (machine, NativeTls::new(64, THREAD, DYNAMIC).unwrap())
    }

    #[test]
    fn allocation_order_exhaustion_and_static_template_preservation() {
        let (mut machine, mut tls) = fixture();
        for index in 0..64 {
            assert_eq!(tls.allocate(&mut machine, TARGET), Ok(index));
            assert_eq!(tls.get(&machine, index, TARGET), Ok(0));
        }
        assert_eq!(tls.allocate(&mut machine, TARGET), Ok(u32::MAX));
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(STATIC), 4).unwrap(),
            [0xab; 8]
        );
        assert_eq!(tls.free, [0; 8]);
    }

    #[test]
    fn set_get_free_and_reallocate_use_guest_bytes() {
        let (mut machine, mut tls) = fixture();
        tls.allocate(&mut machine, TARGET).unwrap();
        tls.allocate(&mut machine, TARGET).unwrap();
        assert_eq!(tls.set(&mut machine, 0, 0x12345678, TARGET), Ok(1));
        assert_eq!(
            machine.memory.read::<4>(GuestAddr(DYNAMIC), 4).unwrap(),
            [0x12, 0x34, 0x56, 0x78]
        );
        machine.memory.store_u32(GuestAddr(DYNAMIC), 9).unwrap();
        assert_eq!(tls.get(&machine, 0, TARGET), Ok(9));
        assert_eq!(tls.free(&mut machine, 0, TARGET), Ok(1));
        assert_eq!(machine.memory.load_u32(GuestAddr(DYNAMIC)), Ok(0));
        assert_eq!(tls.allocate(&mut machine, TARGET), Ok(0));
        assert_eq!(tls.get(&machine, 0, TARGET), Ok(0));
    }

    #[test]
    fn invalid_unallocated_and_repeated_free_do_not_change_slots() {
        let (mut machine, mut tls) = fixture();
        let initial = tls.free;
        for index in [0, 64, u32::MAX] {
            assert!(tls.get(&machine, index, TARGET).is_err());
            assert!(tls.set(&mut machine, index, 5, TARGET).is_err());
        }
        assert_eq!(tls.free(&mut machine, u32::MAX, TARGET), Ok(0));
        assert!(tls.free(&mut machine, 0, TARGET).is_err());
        assert_eq!(tls.free, initial);
        tls.allocate(&mut machine, TARGET).unwrap();
        tls.free(&mut machine, 0, TARGET).unwrap();
        assert!(tls.free(&mut machine, 0, TARGET).is_err());
        assert_eq!(tls.free, initial);
    }

    #[test]
    fn changed_thread_dpc_or_tls_pointer_faults_without_allocation() {
        let (mut machine, mut tls) = fixture();
        let initial = tls.free;
        for (address, changed, restored) in [
            (PCR + 0x100, THREAD + 4, THREAD),
            (PCR + 0x150, 1, 0),
            (THREAD + 0x68, DYNAMIC + 4, DYNAMIC),
        ] {
            machine
                .memory
                .store_u32(GuestAddr(address), changed)
                .unwrap();
            assert!(tls.allocate(&mut machine, TARGET).is_err());
            assert_eq!(tls.free, initial);
            machine
                .memory
                .store_u32(GuestAddr(address), restored)
                .unwrap();
        }
        machine.ctx.gpr[13] = 0;
        assert!(tls.allocate(&mut machine, TARGET).is_err());
        assert_eq!(tls.free, initial);
    }

    #[test]
    fn incomplete_value_mapping_does_not_consume_slot() {
        let (mut machine, _) = fixture();
        let mut tls = NativeTls::new(68, THREAD, DYNAMIC).unwrap();
        let initial = tls.free;
        assert!(tls.allocate(&mut machine, TARGET).is_err());
        assert_eq!(tls.free, initial);
        assert_eq!(machine.memory.load_u32(GuestAddr(DYNAMIC)), Ok(0xabababab));
    }

    #[test]
    fn invalid_layout_rejected_before_use() {
        for (slots, thread, dynamic) in [
            (0, THREAD, DYNAMIC),
            (257, THREAD, DYNAMIC),
            (63, THREAD, DYNAMIC),
            (64, 0, DYNAMIC),
            (64, THREAD + 1, DYNAMIC),
            (64, THREAD, DYNAMIC + 1),
            (64, THREAD, u32::MAX - 3),
        ] {
            assert!(NativeTls::new(slots, thread, dynamic).is_err());
        }
    }
}
