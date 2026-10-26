//! One live native-PC millisecond field for the original DATA173 consumer.
//! Other fields of the console timestamp bundle are unknown and stay unmapped.
use crate::{BootState, NativeKernel};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
const CELL: u32 = 0x8200_0678;
const SYMBOL: u32 = 0x7160_0000;
const FIELD: u32 = SYMBOL + 16;
const LEAF: u32 = 0x82c7_2950;
const WORDS: [u32; 4] = [0x3d60_8200, 0x816b_0678, 0x806b_0010, 0x4e80_0020];
const POLICY: &str = "Explicit native-PC elapsed-ms field at DATA173+16, same stdInstant/native_kernel_creation epoch as MFTB; low32wrap; other20bundlebytesunmapped; no console boottime/layout claim";
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeTickCountRead {
    pub source_pc: Option<u32>,
    pub caller_thread: u32,
    pub elapsed_nanoseconds: u128,
    pub elapsed_milliseconds: u64,
    pub field_value: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeTickCountSnapshot {
    pub library: &'static str,
    pub ordinal: u16,
    pub import_cell: u32,
    pub symbol_identity: u32,
    pub field_address: u32,
    pub mapped_bytes: usize,
    pub initial_observation: NativeTickCountRead,
    pub reads: Vec<NativeTickCountRead>,
    pub policy: &'static str,
}
pub(super) struct NativeTickCount {
    initial: NativeTickCountRead,
    reads: Vec<NativeTickCountRead>,
    last_field: u32,
}
fn unavailable() -> Fault {
    Fault::ServiceUnavailable { target: CELL }
}
fn source(machine: &Machine) -> Result<(), Fault> {
    for (i, w) in WORDS.into_iter().enumerate() {
        if machine.memory.load_u32(GuestAddr(LEAF + 4 * i as u32))? != w {
            return Err(unavailable());
        }
    }
    Ok(())
}
fn observe(
    kernel: &mut NativeKernel,
    caller: u32,
    pc: Option<u32>,
) -> Result<NativeTickCountRead, Fault> {
    let (elapsed_nanoseconds, elapsed_milliseconds) = kernel
        .timebase
        .read_milliseconds()
        .map_err(|_| unavailable())?;
    Ok(NativeTickCountRead {
        source_pc: pc,
        caller_thread: caller,
        elapsed_nanoseconds,
        elapsed_milliseconds,
        field_value: elapsed_milliseconds as u32,
    })
}
impl BootState {
    /// Bind the supported original symbolic data import to one owned native
    /// clock field before title work. This does not allocate a console bundle.
    pub fn enable_native_tick_count(&mut self) -> Result<(), Fault> {
        let mut entries = self
            .loader
            .libraries
            .iter()
            .filter(|lib| lib.name == "xboxkrnl.exe")
            .flat_map(|lib| &lib.imports)
            .filter(|entry| entry.ordinal == 173);
        let entry = entries.next().ok_or_else(unavailable)?;
        if entries.next().is_some() || entry.value_address != CELL || entry.thunk_address.is_some()
        {
            return Err(unavailable());
        }
        self.kernel.bind_native_tick_count(&mut self.machine)
    }
}
impl NativeKernel {
    fn bind_native_tick_count(&mut self, machine: &mut Machine) -> Result<(), Fault> {
        if self.tick_count.is_some() || !self.calls.is_empty() || self.thread_runtime.has_children()
        {
            return Err(unavailable());
        }
        source(machine)?;
        let caller = self.thread_objects.validate_current(machine, CELL)?;
        if !self.thread_objects.is_initial_thread(caller)
            || machine.memory.load_u32(GuestAddr(CELL))? != 0x0001_00ad
            || !machine.memory.range_is_unmapped(GuestAddr(SYMBOL), 24)
        {
            return Err(unavailable());
        }
        let sample = observe(self, caller, None)?;
        machine
            .memory
            .map(GuestAddr(FIELD), sample.field_value.to_be_bytes().to_vec())?;
        // CELL was fully validated in existing image RAM before mapping; this
        // aligned4-byte write cannot allocate or lose ownership in this call.
        machine.memory.store_u32(GuestAddr(CELL), SYMBOL)?;
        self.tick_count = Some(NativeTickCount {
            last_field: sample.field_value,
            initial: sample,
            reads: Vec::new(),
        });
        Ok(())
    }
    pub fn native_tick_count_snapshot(&self) -> Option<NativeTickCountSnapshot> {
        self.tick_count
            .as_ref()
            .map(|clock| NativeTickCountSnapshot {
                library: "xboxkrnl.exe",
                ordinal: 173,
                import_cell: CELL,
                symbol_identity: SYMBOL,
                field_address: FIELD,
                mapped_bytes: 4,
                initial_observation: clock.initial.clone(),
                reads: clock.reads.clone(),
                policy: POLICY,
            })
    }
    pub(super) fn refresh_native_tick_count(
        &mut self,
        machine: &mut Machine,
        pc: u32,
    ) -> Result<(), Fault> {
        if pc != LEAF {
            return Ok(());
        }
        source(machine)?;
        let caller = self.thread_objects.validate_current(machine, CELL)?;
        let clock = self.tick_count.as_mut().ok_or_else(unavailable)?;
        if machine.memory.load_u32(GuestAddr(CELL))? != SYMBOL
            || machine.memory.load_u32(GuestAddr(FIELD))? != clock.last_field
            || !machine.memory.range_is_unmapped(GuestAddr(SYMBOL), 16)
            || !machine.memory.range_is_unmapped(GuestAddr(SYMBOL + 20), 4)
        {
            return Err(unavailable());
        }
        clock.reads.try_reserve(1).map_err(|_| unavailable())?;
        // The field mapping is prevalidated while the process lease is held.
        // Every fallible source/ownership/allocation check precedes sampling.
        let sample = observe(self, caller, Some(pc))?;
        machine
            .memory
            .store_u32(GuestAddr(FIELD), sample.field_value)?;
        let clock = self.tick_count.as_mut().expect("binding checked");
        clock.last_field = sample.field_value;
        clock.reads.push(sample);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ppc_runtime::Services;
    #[test]
    fn live_owned_data_field_shares_epoch_preserves_cpu_and_rejects_foreign_binding() {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x6000;
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(CELL), 0x0001_00adu32.to_be_bytes().to_vec()),
                (
                    GuestAddr(LEAF),
                    WORDS.into_iter().flat_map(u32::to_be_bytes).collect(),
                ),
            ])
            .unwrap();
        let regs = m.ctx.gpr;
        let unknown: Vec<_> = (0..32).map(|r| m.gpr_unknown_origin(r)).collect();
        k.bind_native_tick_count(&mut m).unwrap();
        assert_eq!(m.memory.load_u32(GuestAddr(CELL)).unwrap(), SYMBOL);
        assert!(m.memory.read::<16>(GuestAddr(SYMBOL), 4).is_err());
        assert!(m.memory.read::<4>(GuestAddr(SYMBOL + 20), 4).is_err());
        assert!(k.bind_native_tick_count(&mut m).is_err());
        let before_tick = k.read_timebase(&mut m, 0x8237_0408).unwrap();
        k.checkpoint(&mut m, LEAF).unwrap();
        let after_tick = k.read_timebase(&mut m, 0x8237_0408).unwrap();
        let snapshot = k.native_tick_count_snapshot().unwrap();
        let sample = &snapshot.reads[0];
        assert_eq!(
            sample.elapsed_milliseconds as u128,
            sample.elapsed_nanoseconds / 1_000_000
        );
        assert_eq!(sample.field_value, sample.elapsed_milliseconds as u32);
        assert!(
            (before_tick / (crate::SKATE2_TIMEBASE_HZ / 1000)
                ..=after_tick / (crate::SKATE2_TIMEBASE_HZ / 1000))
                .contains(&sample.elapsed_milliseconds)
        );
        // These are the original two pointer/value reads, with no fabricated
        // return or substituted original instruction execution.
        let symbol = m.memory.load_u32(GuestAddr(CELL)).unwrap();
        assert_eq!(
            m.memory.load_u32(GuestAddr(symbol + 16)).unwrap(),
            sample.field_value
        );
        k.checkpoint(&mut m, LEAF).unwrap();
        assert_eq!(m.ctx.gpr, regs);
        assert_eq!(
            (0..32).map(|r| m.gpr_unknown_origin(r)).collect::<Vec<_>>(),
            unknown
        );
        assert_eq!(k.native_tick_count_snapshot().unwrap().reads.len(), 2);
        let state = k.native_tick_count_snapshot();
        let field = m.memory.load_u32(GuestAddr(FIELD)).unwrap();
        m.memory.store_u32(GuestAddr(CELL), 0x0001_00ad).unwrap();
        assert!(k.checkpoint(&mut m, LEAF).is_err());
        assert_eq!(m.memory.load_u32(GuestAddr(FIELD)).unwrap(), field);
        assert_eq!(k.native_tick_count_snapshot(), state);
        assert!(k.calls.is_empty());
    }
}
