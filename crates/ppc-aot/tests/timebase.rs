use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, Machine, Services};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/timebase.rs"));
}

struct Observations {
    result: Option<u64>,
    pcs: Vec<u32>,
}
impl Services for Observations {
    fn call(&mut self, _machine: &mut Machine, target: u32) -> Result<(), Fault> {
        Err(Fault::ServiceUnavailable { target })
    }
    fn read_timebase(&mut self, _machine: &mut Machine, pc: u32) -> Result<u64, Fault> {
        self.pcs.push(pc);
        self.result.ok_or(Fault::TimebaseUnavailable { pc })
    }
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.ctr = 0xdeadbeef;
    m.ctx.cr = 0x87654321;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xe0001234;
    m.ctx.fpscr = u32::MAX;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.gpr = std::array::from_fn(|i| 0x1234000000000000 | i as u64);
    for i in 0..32 {
        m.invalidate_gpr(i, 0x1000 + i as u32 * 4);
    }
    m
}
fn unchanged_other_state(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.lr, before.lr);
    assert_eq!(m.ctx.ctr, before.ctr);
    assert_eq!(m.ctx.cr, before.cr);
    assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
    assert_eq!(m.ctx.xer, before.xer);
    assert_eq!(m.ctx.fpr, before.fpr);
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
    assert_eq!(m.ctx.fpscr, before.fpscr);
    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
    assert_eq!(m.ctx.vr, before.vr);
    assert!(m.reconstructed_blocks.is_empty());
    assert_eq!(m.memory.regions().count(), 0);
}

#[test]
fn full_width_host_observations_include_zero_equal_samples_and_all_destinations() {
    for d in 0..32 {
        let pc = 0x160000 + d as u32 * 8;
        for value in [0, 1, u64::from(u32::MAX), 1 << 32, 1 << 63, u64::MAX] {
            let mut m = machine();
            let before = m.ctx.clone();
            let mut host = Observations {
                result: Some(value),
                pcs: vec![],
            };
            for _ in 0..2 {
                compiled::dispatch_with_services(&mut m, pc, &mut host).unwrap();
                let mut gpr = before.gpr;
                gpr[d] = value;
                assert_eq!(m.ctx.gpr, gpr);
                unchanged_other_state(&m, &before);
                for i in 0..32 {
                    assert_eq!(
                        m.gpr_unknown_origin(i),
                        if i == d {
                            None
                        } else {
                            Some(0x1000 + i as u32 * 4)
                        }
                    );
                }
            }
            assert_eq!(host.pcs, [pc, pc]);
        }
    }
}

#[test]
fn missing_or_failed_clock_preserves_destination_knowledge_and_all_architectural_state() {
    for d in 0..32 {
        let pc = 0x160000 + d as u32 * 8;
        for custom in [false, true] {
            let mut m = machine();
            let before = m.ctx.clone();
            let result = if custom {
                let mut host = Observations {
                    result: None,
                    pcs: vec![],
                };
                let result = compiled::dispatch_with_services(&mut m, pc, &mut host);
                assert_eq!(host.pcs, [pc]);
                result
            } else {
                compiled::dispatch(&mut m, pc)
            };
            assert_eq!(result, Err(Fault::TimebaseUnavailable { pc }));
            assert_eq!(m.ctx.gpr, before.gpr);
            unchanged_other_state(&m, &before);
            for i in 0..32 {
                assert_eq!(m.gpr_unknown_origin(i), Some(0x1000 + i as u32 * 4));
            }
            assert_eq!(m.last_pc, Some(pc));
        }
    }
}

#[test]
fn unverified_timebase_forms_and_reserved_bits_still_reject() {
    for word in [0x7c0c42e7_u32, 0x7c0d42e6, 0x7c0c40e6, 0x7c0c42a6] {
        let image = [word.to_be_bytes(), 0x4e800020_u32.to_be_bytes()].concat();
        assert!(
            emit(
                &image,
                0x1000,
                &[Function {
                    address: 0x1000,
                    instructions: 2
                }]
            )
            .is_err()
        );
    }
}
