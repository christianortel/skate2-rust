use ppc_aot::{EmitOptions, Function, emit_with_options};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/native_decrement.rs"));
}

fn machine(r: [usize; 4], previous: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xa2345678;
    m.ctx.fpscr = 0x96966969;
    m.ctx.fpscr_unknown_mask = 0x12345678;
    m.ctx.gpr = std::array::from_fn(|i| 0xa5a5000012345600 | i as u64);
    m.ctx.gpr[r[0]] = 0x1234567800004000;
    m.exclusive_single_thread = true;
    m.memory.map(GuestAddr(0x3ffc), vec![0x63; 12]).unwrap();
    m.memory.store_u32(GuestAddr(0x4000), previous).unwrap();
    m
}

fn preserved(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.vr, before.vr);
    assert_eq!(m.ctx.fpr, before.fpr);
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
    assert_eq!(m.ctx.fpscr, before.fpscr);
    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
    assert_eq!(m.ctx.xer, before.xer);
    assert_eq!(m.ctx.lr, before.lr);
    assert_eq!(m.ctx.ctr, before.ctr);
}

#[test]
fn full_width_decrement_and_low_word_store_preserve_status_guards_and_provenance() {
    for &(entry, r) in compiled::CASES {
        for previous in [0, 1, 2, 0x7fffffff, 0x80000000, u32::MAX] {
            for so in [0, 1] {
                let mut m = machine(r, previous);
                m.ctx.xer = (m.ctx.xer & 0x7fffffff) | so << 31;
                for i in 0..32 {
                    if i != r[0] && i != r[3] {
                        m.invalidate_gpr(i, 0x3000 + i as u32 * 4);
                    }
                }
                let before = m.ctx.clone();
                let origins: [Option<u32>; 32] = std::array::from_fn(|i| m.gpr_unknown_origin(i));
                let budget = m.native_block_budget;
                let result = if previous == 0 {
                    u64::MAX
                } else {
                    u64::from(previous - 1)
                };
                compiled::dispatch(&mut m, entry).unwrap();
                let mut expected = before.gpr;
                expected[r[1]] = result;
                assert_eq!(m.ctx.gpr, expected);
                assert_eq!(m.ctx.cr, (before.cr & 0x0fffffff) | (2 | so) << 28);
                assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask & 0x0fffffff);
                preserved(&m, &before);
                assert_eq!(m.memory.load_u32(GuestAddr(0x4000)).unwrap(), result as u32);
                assert_eq!(m.memory.read::<4>(GuestAddr(0x3ffc), 4).unwrap(), [0x63; 4]);
                assert_eq!(m.memory.read::<4>(GuestAddr(0x4004), 4).unwrap(), [0x63; 4]);
                assert_eq!(m.native_block_budget, budget - 1);
                let receipt = &m.reconstructed_blocks[0];
                assert_eq!(
                    (receipt.pc, receipt.previous, receipt.result, receipt.stored),
                    (entry, previous, result, result as u32)
                );
                assert_eq!(receipt.kind, "exclusive_word_decrement");
                for (i, origin) in origins.into_iter().enumerate() {
                    assert_eq!(
                        m.gpr_unknown_origin(i),
                        if i == r[1] {
                            None
                        } else if i == r[2] {
                            Some(entry)
                        } else {
                            origin
                        }
                    );
                }
            }
        }
    }
}

#[test]
fn all_failed_preconditions_preserve_architectural_effects_and_receipts() {
    for &(entry, r) in compiled::CASES {
        for case in 0..6 {
            let mut m = machine(r, 3);
            match case {
                0 => m.exclusive_single_thread = false,
                1 => m.native_block_budget = 0,
                2 => m.invalidate_gpr(r[0], 0x1234),
                3 => m.invalidate_gpr(r[3], 0x1234),
                4 => m.ctx.gpr[r[0]] = 0x4001,
                _ => m.ctx.gpr[r[0]] = 0x6000,
            }
            let before = m.ctx.clone();
            let origins: [Option<u32>; 32] = std::array::from_fn(|i| m.gpr_unknown_origin(i));
            let budget = m.native_block_budget;
            assert!(compiled::dispatch(&mut m, entry).is_err());
            assert_eq!(m.ctx.gpr, before.gpr);
            assert_eq!(m.ctx.cr, before.cr);
            assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
            preserved(&m, &before);
            assert_eq!(m.memory.load_u32(GuestAddr(0x4000)).unwrap(), 3);
            assert_eq!(m.native_block_budget, budget);
            assert!(m.reconstructed_blocks.is_empty());
            for (i, origin) in origins.into_iter().enumerate() {
                assert_eq!(m.gpr_unknown_origin(i), origin);
            }
        }
    }
}

#[test]
fn selection_is_separate_and_requires_exact_immediate_control_and_register_roles() {
    let [address, result, saved, disable] = [3_u32, 4, 5, 6];
    let words = [
        0x7c0000a6 | saved << 21,
        0x7c010164 | disable << 21,
        0x7c000028 | result << 21 | address << 11,
        0x3800ffff | result << 21 | result << 16,
        0x7c00012d | result << 21 | address << 11,
        0x7c010164 | saved << 21,
        0x4082ffe8,
        0x4e800020,
    ];
    let function = [Function {
        address: 0x1000,
        instructions: words.len(),
    }];
    let options = EmitOptions {
        native_decrement_blocks: &[0x1000],
        allow_untranslated_edges: true,
        ..EmitOptions::default()
    };
    let image: Vec<u8> = words.into_iter().flat_map(u32::to_be_bytes).collect();
    assert!(emit_with_options(&image, 0x1000, &function, &options).is_ok());
    assert!(
        emit_with_options(
            &image,
            0x1000,
            &function,
            &EmitOptions {
                native_atomic_blocks: &[0x1000],
                allow_untranslated_edges: true,
                ..EmitOptions::default()
            }
        )
        .is_err()
    );
    for (index, mask) in [
        (0, 1),
        (1, 1),
        (2, 1),
        (3, 1),
        (3, 0xfffe),
        (4, 1),
        (5, 1),
        (6, 4),
    ] {
        let mut changed = words;
        changed[index] ^= mask;
        let image: Vec<u8> = changed.into_iter().flat_map(u32::to_be_bytes).collect();
        assert!(emit_with_options(&image, 0x1000, &function, &options).is_err());
    }
    for r in [[0, 0, 2, 3], [1, 2, 2, 3], [1, 2, 3, 32], [32, 2, 3, 4]] {
        let mut m = Machine::default();
        m.exclusive_single_thread = true;
        assert_eq!(
            m.reconstruct_atomic_decrement(0x1000, r[0], r[1], r[2], r[3]),
            Err(Fault::NativeReconstructionUnavailable { pc: 0x1000 })
        );
        assert!(m.reconstructed_blocks.is_empty());
    }
}
