//! Frequency of the already implemented Instant-backed title counter.
use crate::{NativeKernel, SKATE2_TIMEBASE_HZ};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PerformanceFrequencyReceipt {
    pub frequency_hz: u64,
    pub source: &'static str,
    pub policy: &'static str,
}

impl NativeKernel {
    pub(super) fn performance_frequency(
        &self,
        machine: &Machine,
        target: u32,
    ) -> Result<PerformanceFrequencyReceipt, Fault> {
        let unavailable = || Fault::ServiceUnavailable { target };
        self.thread_objects.validate_current(machine, target)?;
        if target != 0x82d0_801c
            || machine.last_pc != Some(0x82c7_368c)
            || machine.memory.load_u32(GuestAddr(0x82c7_368c))? != 0x4809_4991
        {
            return Err(unavailable());
        }
        Ok(PerformanceFrequencyReceipt {
            frequency_hz: SKATE2_TIMEBASE_HZ,
            source: "std::time::Instant scaled title counter",
            policy: "Rust native software counter frequency; matches existing MFTB scale; not a measured Windows QueryPerformanceFrequency value",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServiceOutput;
    use ppc_runtime::Services;
    const TARGET: u32 = 0x82d0_801c;
    fn fixture() -> (Machine, NativeKernel) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x6000;
        m.last_pc = Some(0x82c7_368c);
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (
                    GuestAddr(0x82c7_368c),
                    0x4809_4991_u32.to_be_bytes().to_vec(),
                ),
            ])
            .unwrap();
        k.imports.insert(TARGET, ("xboxkrnl.exe".into(), 131));
        (m, k)
    }
    #[test]
    fn zero_argument_query_matches_actual_counter_scale_without_guest_writes() {
        let (mut m, mut k) = fixture();
        for register in 3..13 {
            m.invalidate_gpr(register, 0x1234);
        }
        let before: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
        let _ = k.read_timebase(&mut m, 0x8237_0408).unwrap();
        k.call(&mut m, TARGET).unwrap();
        assert_eq!(m.ctx.gpr[3], k.timebase_snapshot().frequency_hz);
        assert_eq!(m.ctx.gpr[3], 49_875_000);
        assert!(m.gpr_known(3));
        for register in 4..13 {
            assert_eq!(m.gpr_unknown_origin(register), Some(0x1234));
        }
        assert_eq!(
            m.memory
                .regions()
                .map(|(a, b)| (a, b.to_vec()))
                .collect::<Vec<_>>(),
            before
        );
        let call = &k.calls[0];
        assert!(call.arguments.is_empty());
        assert!(call.completed);
        assert_eq!(call.result, Some(SKATE2_TIMEBASE_HZ));
        assert!(
            matches!(&call.outputs[0],ServiceOutput::PerformanceFrequency{receipt}
            if receipt.frequency_hz==SKATE2_TIMEBASE_HZ && receipt.policy.contains("software counter"))
        );
    }
    #[test]
    fn wrong_original_caller_pcr_and_instruction_never_publish_a_result() {
        for case in 0..5 {
            let (mut m, mut k) = fixture();
            match case {
                0 => m.last_pc = Some(0x82c7_3690),
                1 => m.memory.store_u32(GuestAddr(0x82c7_368c), 0).unwrap(),
                2 => m.invalidate_gpr(13, 0x1234),
                3 => m.ctx.gpr[13] = 0x6200,
                _ => m.exclusive_single_thread = false,
            }
            let regs = m.ctx.gpr;
            assert!(k.call(&mut m, TARGET).is_err());
            assert_eq!(m.ctx.gpr, regs);
            assert!(!k.calls[0].completed);
            assert_eq!(k.calls[0].result, None);
            assert!(k.calls[0].outputs.is_empty());
        }
    }
}
