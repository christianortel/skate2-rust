use ppc_aot::{EmitOptions, Function, emit_with_options};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/native_compare_exchange.rs"));
}

fn machine(r: [usize; 6], previous: u32, expected: u64, desired: u64, so: u32) -> Machine {
    let [a, old, compare, source, saved, disable] = r;
    let mut m = Machine::default();
    m.exclusive_single_thread = true;
    m.ctx.lr = 0x200000;
    m.ctx.ctr = 123;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0x60001234 | (so << 31);
    m.ctx.fpscr = 0x12345678;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.gpr = std::array::from_fn(|i| 0x7654321000000000 | i as u64);
    m.ctx.gpr[a] = 0xaabbccdd00004000;
    m.ctx.gpr[compare] = expected;
    m.ctx.gpr[source] = desired;
    m.ctx.gpr[disable] = 0x55;
    m.invalidate_gpr(old, 0x1000);
    m.invalidate_gpr(saved, 0x1004);
    m.memory.map(GuestAddr(0x4000), vec![0xa5; 12]).unwrap();
    m.memory.store_u32(GuestAddr(0x4000), previous).unwrap();
    m
}
fn other_state(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.lr, before.lr);
    assert_eq!(m.ctx.ctr, before.ctr);
    assert_eq!(m.ctx.xer, before.xer);
    assert_eq!(m.ctx.fpr, before.fpr);
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
    assert_eq!(m.ctx.fpscr, before.fpscr);
    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
    assert_eq!(m.ctx.vr, before.vr);
}

#[test]
fn compiled_match_and_mismatch_have_exact_signed_compare_store_and_provenance() {
    for &(pc, r) in compiled::CASES {
        for previous in [0, 1, 0x7fffffff, 0x80000000, u32::MAX] {
            for expected in [0_u32, 1, 0x7fffffff, 0x80000000, u32::MAX] {
                for high in [0, 0xffffffff00000000] {
                    for desired in [0, 0x1234567887654321, u64::MAX] {
                        for so in [0, 1] {
                            let mut m =
                                machine(r, previous, high | u64::from(expected), desired, so);
                            let before = m.ctx.clone();
                            let instruction_budget = m.instruction_budget;
                            let native_budget = m.native_block_budget;
                            compiled::dispatch(&mut m, pc).unwrap();
                            let stored = if previous == expected {
                                desired as u32
                            } else {
                                previous
                            };
                            let cmp = match (previous as i32).cmp(&(expected as i32)) {
                                std::cmp::Ordering::Less => 8,
                                std::cmp::Ordering::Equal => 2,
                                std::cmp::Ordering::Greater => 4,
                            };
                            let mut gpr = before.gpr;
                            gpr[r[1]] = u64::from(previous);
                            assert_eq!(m.ctx.gpr, gpr);
                            assert_eq!(
                                m.ctx.cr,
                                (before.cr & !0xf00000f0) | ((2 | so) << 28) | ((cmp | so) << 4)
                            );
                            assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask & !0xf00000f0);
                            other_state(&m, &before);
                            let mut memory = [0xa5; 12];
                            memory[..4].copy_from_slice(&stored.to_be_bytes());
                            assert_eq!(m.memory.read::<12>(GuestAddr(0x4000), 4).unwrap(), memory);
                            assert_eq!(m.gpr_unknown_origin(r[1]), None);
                            assert_eq!(m.gpr_unknown_origin(r[4]), Some(pc));
                            assert_eq!(m.instruction_budget, instruction_budget - 1);
                            assert_eq!(m.native_block_budget, native_budget - 1);
                            assert_eq!(m.reconstructed_blocks.len(), 1);
                            let receipt = &m.reconstructed_blocks[0];
                            assert_eq!(
                                (
                                    receipt.pc,
                                    receipt.kind,
                                    receipt.address,
                                    receipt.previous,
                                    receipt.result,
                                    receipt.stored
                                ),
                                (
                                    pc,
                                    "exclusive_word_compare_exchange",
                                    GuestAddr(0x4000),
                                    previous,
                                    u64::from(previous),
                                    stored
                                )
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn mismatch_does_not_read_desired_register_but_still_records_checked_old_value_store() {
    for &(pc, r) in compiled::CASES {
        let mut m = machine(r, 0x80000000, 0x7fffffff, 0xabcdef, 1);
        m.invalidate_gpr(r[3], 0x1800);
        compiled::dispatch(&mut m, pc).unwrap();
        assert_eq!(m.gpr_unknown_origin(r[3]), Some(0x1800));
        assert_eq!(m.memory.load_u32(GuestAddr(0x4000)).unwrap(), 0x80000000);
        assert_eq!(m.reconstructed_blocks[0].stored, 0x80000000);
        assert_eq!((m.ctx.cr >> 4) & 15, 9);
        assert_eq!(m.ctx.cr >> 28, 3);
    }
}

#[test]
fn every_failure_leaves_memory_registers_flags_provenance_and_native_receipts_unchanged() {
    for &(pc, r) in compiled::CASES {
        for mode in 0..9 {
            let mut m = machine(r, 7, 7, 9, 1);
            match mode {
                0 => m.exclusive_single_thread = false,
                1 => m.native_block_budget = 0,
                2 => m.invalidate_gpr(r[0], 0x3000),
                3 => m.invalidate_gpr(r[2], 0x3004),
                4 => m.invalidate_gpr(r[3], 0x3008),
                5 => m.invalidate_gpr(r[5], 0x300c),
                6 => m.ctx.gpr[r[0]] = 0x4001,
                7 => m.ctx.gpr[r[0]] = 0x5000,
                8 => {
                    m.ctx.gpr[r[0]] = 0x5000;
                    m.memory.map(GuestAddr(0x5000), vec![0x12; 3]).unwrap();
                }
                _ => unreachable!(),
            }
            let before = m.ctx.clone();
            let origins: [Option<u32>; 32] = std::array::from_fn(|i| m.gpr_unknown_origin(i));
            let bytes = m.memory.read::<12>(GuestAddr(0x4000), 4).unwrap();
            let budgets = (m.instruction_budget, m.native_block_budget);
            assert!(compiled::dispatch(&mut m, pc).is_err());
            assert_eq!(m.ctx.gpr, before.gpr);
            assert_eq!(m.ctx.cr, before.cr);
            assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
            other_state(&m, &before);
            for (i, origin) in origins.into_iter().enumerate() {
                assert_eq!(m.gpr_unknown_origin(i), origin);
            }
            assert_eq!(m.memory.read::<12>(GuestAddr(0x4000), 4).unwrap(), bytes);
            assert_eq!((m.instruction_budget, m.native_block_budget), budgets);
            assert!(m.reconstructed_blocks.is_empty());
            assert_eq!(m.last_pc, Some(pc));
        }
    }
}

fn words(r: [u32; 6]) -> Vec<u32> {
    let [a, old, expected, desired, saved, disable] = r;
    vec![
        0x7c0000a6 | saved << 21,
        0x7c010164 | disable << 21,
        0x7c000028 | old << 21 | a << 11,
        0x7f000000 | old << 16 | expected << 11,
        0x409a0014,
        0x7c00012d | desired << 21 | a << 11,
        0x7c010164 | saved << 21,
        0x4082ffe4,
        0x4800000c,
        0x7c00012d | old << 21 | a << 11,
        0x7c010164 | saved << 21,
        0x4e800020,
    ]
}
fn emit(words: &[u32], options: &EmitOptions<'_>) -> Result<String, String> {
    emit_with_options(
        &words
            .iter()
            .flat_map(|w| w.to_be_bytes())
            .collect::<Vec<_>>(),
        0x1000,
        &[Function {
            address: 0x1000,
            instructions: words.len(),
        }],
        options,
    )
}

#[test]
fn recognition_requires_own_opt_in_exact_control_flow_and_distinct_roles() {
    let options = EmitOptions {
        allow_untranslated_edges: true,
        native_compare_exchange_blocks: &[0x1000],
        ..EmitOptions::default()
    };
    let registers = [3, 5, 7, 9, 11, 13];
    let valid = words(registers);
    assert!(emit(&valid, &options).is_ok());
    assert!(emit(&valid, &EmitOptions::default()).is_err());
    for i in 0..11 {
        for bit in 0..32 {
            // These roles appear only once; changing them can describe another
            // valid layout. All layouts (including r0) are tested above.
            if (matches!(i, 1 | 5) && (21..26).contains(&bit))
                || (i == 3 && (11..16).contains(&bit))
            {
                continue;
            }
            let mut changed = valid.clone();
            changed[i] ^= 1 << bit;
            assert!(emit(&changed, &options).is_err(), "word {i} bit {bit}");
        }
    }
    for i in 0..6 {
        for j in i + 1..6 {
            let mut alias = registers;
            alias[i] = alias[j];
            assert!(emit(&words(alias), &options).is_err());
            let mut m = machine(registers.map(|r| r as usize), 1, 1, 2, 0);
            let before = m.ctx.clone();
            assert_eq!(
                m.reconstruct_atomic_compare_exchange(0x1000, alias.map(|r| r as usize)),
                Err(Fault::NativeReconstructionUnavailable { pc: 0x1000 })
            );
            assert_eq!(m.ctx.gpr, before.gpr);
            assert_eq!(m.memory.load_u32(GuestAddr(0x4000)).unwrap(), 1);
            assert!(m.reconstructed_blocks.is_empty());
        }
    }
    let outside = EmitOptions {
        native_compare_exchange_blocks: &[0x1000, 0x1000],
        ..options
    };
    assert!(emit(&valid, &outside).is_err());
    let excluded = EmitOptions {
        excluded_ranges: &[(0x1028, 0x102c)],
        ..options
    };
    assert!(emit(&valid, &excluded).is_err());
    let external = EmitOptions {
        external_targets: &[0x1028],
        ..options
    };
    assert!(emit(&valid, &external).is_err());
    let mut split = vec![0x4800000c];
    split.extend(valid);
    let interior = EmitOptions {
        native_compare_exchange_blocks: &[0x1004],
        ..options
    };
    assert!(emit(&split, &interior).unwrap_err().contains("direct edge"));
}
