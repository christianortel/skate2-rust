use ppc_aot::{EmitOptions, Function, emit_with_options};
use ppc_runtime::{Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/local_indirect.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x8000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.xer = 0xa000_0000;
    m.ctx.fpscr = 0x8202_4000;
    m.ctx.gpr[3] = 0x2000;
    m.ctx.gpr[4] = 0xfeed;
    m.ctx.ctr = 0x1234_5678;
    m
}

#[test]
fn dynamic_table_load_selects_native_forward_blocks_without_returning() {
    for (target, result) in [(0x40018_u32, 17), (0x40020_u32, 34)] {
        for low in 0..4 {
            let mut m = machine();
            m.memory
                .map(GuestAddr(0x2000), (target | low).to_be_bytes().to_vec())
                .unwrap();
            compiled::dispatch(&mut m, 0x40000).unwrap();
            assert_eq!(m.ctx.gpr[4], result);
            assert_eq!(m.ctx.ctr, u64::from(target | low));
            assert_eq!(m.ctx.lr, 0x8000);
            assert_eq!(m.ctx.cr, 0x1234_5678);
            assert_eq!(m.ctx.xer, 0xa000_0000);
            assert_eq!(m.ctx.fpscr, 0x8202_4000);
            assert_eq!(m.calls, [0x40000, 0x40100]);
            assert_eq!(m.last_pc, Some(0x4002c));
            assert_eq!(m.memory.load_u32(GuestAddr(0x2000)).unwrap(), target | low);
        }
    }
}

#[test]
fn local_ctr_branch_masks_low_bits_and_ignores_upper_address_word() {
    for low in 0..4 {
        let mut m = machine();
        m.ctx.ctr = 0x1234_5678_0004_0204 | low;
        let ctr = m.ctx.ctr;
        compiled::dispatch(&mut m, 0x40200).unwrap();
        assert_eq!(m.ctx.gpr[4], 1);
        assert_eq!(m.ctx.ctr, ctr);
        assert_eq!(m.ctx.lr, 0x8000);
        assert_eq!(m.ctx.cr, 0x1234_5678);
        assert_eq!(m.calls, [0x40200]);
    }
}

#[test]
fn local_backward_edge_executes_loop_and_preserves_nonbranch_state() {
    for count in [1, 2, 3, 17, 255] {
        let mut m = machine();
        m.ctx.gpr[3] = count;
        m.ctx.gpr[5] = 0x40308;
        let budget = m.instruction_budget;
        compiled::dispatch(&mut m, 0x40300).unwrap();
        assert_eq!(m.ctx.gpr[4], count);
        assert_eq!(m.ctx.ctr, 0x40308);
        assert_eq!(m.ctx.lr, 0x8000);
        // CMPLW sets only CR6, including the pre-existing summary overflow.
        assert_eq!(m.ctx.cr, 0x1234_5638);
        assert_eq!(m.ctx.xer, 0xa000_0000);
        assert_eq!(m.ctx.fpscr, 0x8202_4000);
        assert_eq!(m.calls, [0x40300]);
        assert_eq!(budget - m.instruction_budget, 4 * count as usize + 2);
    }
    // This count cannot be reached within the budget. Repeated native back
    // edges must consume that same budget, without recursive host dispatch.
    let mut m = machine();
    m.ctx.gpr[3] = 0;
    m.ctx.gpr[5] = 0x40308;
    m.instruction_budget = 32;
    let call_budget = m.call_budget;
    assert_eq!(
        compiled::dispatch(&mut m, 0x40300),
        Err(Fault::ExecutionBudgetExhausted)
    );
    assert_eq!(m.instruction_budget, 0);
    assert_eq!(m.call_budget, call_budget - 1);
    assert_eq!(m.calls, [0x40300]);
    assert_eq!(m.ctx.lr, 0x8000);
}

#[test]
fn unlisted_targets_fault_instead_of_dispatching_code_or_data() {
    for target in [0, 0x40014, 0x4001c, 0x40028, 0x40100, 0x50000, 0xffff_ffff] {
        let mut m = machine();
        m.memory
            .map(GuestAddr(0x2000), u32::to_be_bytes(target).to_vec())
            .unwrap();
        assert_eq!(
            compiled::dispatch(&mut m, 0x40000),
            Err(Fault::UntranslatedCode(target & !3))
        );
        assert_eq!(m.ctx.gpr[4], 0xfeed);
        assert_eq!(m.ctx.ctr, u64::from(target));
        assert_eq!(m.ctx.lr, 0x40008); // the earlier original BL still happened
        assert_eq!(m.ctx.cr, 0x1234_5678);
        assert_eq!(m.calls, [0x40000, 0x40100]);
        assert_eq!(m.last_pc, Some(0x40010));
        assert_eq!(m.memory.load_u32(GuestAddr(0x2000)).unwrap(), target);
    }
}

#[test]
fn table_load_faults_preserve_ctr_and_destination_before_branch() {
    for case in 0..4 {
        let mut m = machine();
        m.ctx.gpr[0] = 0xabcd;
        let expected = match case {
            0 => {
                m.invalidate_gpr(3, 0x1110);
                Fault::UnknownGpr {
                    register: 3,
                    provenance_pc: 0x1110,
                }
            }
            1 => Fault::Unmapped {
                address: GuestAddr(0x2000),
                length: 4,
            },
            2 => {
                m.memory.map(GuestAddr(0x2000), vec![0; 3]).unwrap();
                Fault::Unmapped {
                    address: GuestAddr(0x2000),
                    length: 4,
                }
            }
            _ => {
                m.ctx.gpr[3] = 0x2001;
                // Ordinary LWZ admits unaligned RAM, but cannot borrow the
                // last byte from a separate adjacent mapping.
                m.memory.map(GuestAddr(0x2000), vec![0; 4]).unwrap();
                m.memory.map(GuestAddr(0x2004), vec![0; 4]).unwrap();
                Fault::Unmapped {
                    address: GuestAddr(0x2001),
                    length: 4,
                }
            }
        };
        assert_eq!(compiled::dispatch(&mut m, 0x40000), Err(expected));
        assert_eq!(m.ctx.gpr[0], 0xabcd);
        assert_eq!(m.ctx.gpr[4], 0xfeed);
        assert_eq!(m.ctx.ctr, 0x1234_5678);
        assert_eq!(m.last_pc, Some(0x40008));
    }
}

fn emit(words: &[u32], edges: &[(u32, u32)], holes: &[(u32, u32)]) -> Result<String, String> {
    let image: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    emit_with_options(
        &image,
        0,
        &[Function {
            address: 0,
            instructions: words.len(),
        }],
        &EmitOptions {
            allow_untranslated_edges: true,
            local_indirect_edges: edges,
            excluded_ranges: holes,
            ..EmitOptions::default()
        },
    )
}

#[test]
fn local_edge_metadata_rejects_invalid_sites_targets_duplicates_and_code_holes() {
    let words = [0x4e800420, 0x60000000, 0x4e800020];
    assert!(emit(&words, &[(0, 8)], &[]).is_ok());
    for edges in [
        vec![(1, 8)],
        vec![(0, 9)],
        vec![(0, 12)],
        vec![(4, 8)],
        vec![(0, 8), (0, 8)],
    ] {
        assert!(emit(&words, &edges, &[]).is_err(), "{edges:?}");
    }
    assert!(emit(&words, &[(0, 8)], &[(8, 12)]).is_err());
    assert!(emit(&words, &[(0, 8)], &[(0, 4)]).is_err());
    for changed in [0x4e800421, 0x4e800020, 0x4c800420, 0x4e802420] {
        assert!(emit(&[changed, 0x60000000, 0x4e800020], &[(0, 8)], &[]).is_err());
    }
    let image: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    assert!(
        emit_with_options(
            &image,
            0,
            &[Function {
                address: 0,
                instructions: 3
            }],
            &EmitOptions {
                local_indirect_edges: &[(0, 8)],
                ..EmitOptions::default()
            }
        )
        .is_err()
    );
    assert!(
        emit_with_options(
            &image,
            0,
            &[
                Function {
                    address: 0,
                    instructions: 2
                },
                Function {
                    address: 8,
                    instructions: 1
                }
            ],
            &EmitOptions {
                allow_untranslated_edges: true,
                local_indirect_edges: &[(0, 8)],
                ..EmitOptions::default()
            }
        )
        .is_err()
    );
}

#[test]
fn local_edge_cannot_enter_indivisible_native_reconstruction() {
    let words: [u32; 8] = [
        0x4e800420, 0x7d2000a6, 0x7da10164, 0x7d403828, 0x7d00392d, 0x7d210164, 0x4082ffec,
        0x4e800020,
    ];
    let image: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    for target in [8, 12, 16, 20, 24] {
        let result = emit_with_options(
            &image,
            0,
            &[Function {
                address: 0,
                instructions: words.len(),
            }],
            &EmitOptions {
                allow_untranslated_edges: true,
                native_exchange_blocks: &[4],
                local_indirect_edges: &[(0, target)],
                ..EmitOptions::default()
            },
        );
        assert!(result.unwrap_err().contains("local indirect edge"));
    }
}
