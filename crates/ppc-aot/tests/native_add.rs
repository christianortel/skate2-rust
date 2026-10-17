use ppc_aot::{EmitOptions, Function, emit_with_options};
use ppc_runtime::{GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/native_add.rs"));
}
const STANDARD: [usize; 6] = [5, 6, 4, 7, 8, 13];
fn layouts() -> Vec<[usize; 6]> {
    let mut layouts = vec![STANDARD];
    for role in 0..6 {
        let mut r = STANDARD;
        r[role] = 0;
        layouts.push(r);
    }
    layouts
}
fn machine(registers: [usize; 6], old: u32, source: u64, so: u32) -> Machine {
    let [
        address,
        old_register,
        source_register,
        result,
        saved,
        disable,
    ] = registers;
    let mut m = Machine::default();
    m.exclusive_single_thread = true;
    m.ctx.lr = 0xa0000;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = 0xf0f0_f0f0;
    m.ctx.xer = 0x6000_0000 | (so << 31);
    m.ctx.ctr = 73;
    m.ctx.fpscr = 0x8207_f000;
    for i in 0..32 {
        m.ctx.gpr[i] = 0xaabb_ccdd_0000_0000 | i as u64;
    }
    m.ctx.gpr[address] = 0x1000;
    m.ctx.gpr[source_register] = source;
    m.ctx.gpr[disable] = 0x55;
    m.memory.map(GuestAddr(0x1000), vec![0xa5; 12]).unwrap();
    m.memory.store_u32(GuestAddr(0x1000), old).unwrap();
    m.invalidate_gpr(old_register, 0x1010);
    m.invalidate_gpr(result, 0x1014);
    m.invalidate_gpr(saved, 0x1018);
    m
}
#[test]
fn compiled_add_keeps_full_sum_old_word_and_low_store_with_every_zero_register_role() {
    for (index, r) in layouts().into_iter().enumerate() {
        let pc = 0x90000 + index as u32 * 0x40;
        let [_, old_register, source_register, result, saved, _] = r;
        for old in [0, 1, 7, 0x8000_0000, u32::MAX] {
            for source in [
                0,
                1,
                u64::from(u32::MAX),
                1_u64 << 32,
                1_u64 << 63,
                u64::MAX,
                0xffff_ffff_8000_0000,
            ] {
                for so in [0, 1] {
                    let expected = (u128::from(source) + u128::from(old)) as u64;
                    let mut m = machine(r, old, source, so);
                    let before = m.ctx.gpr;
                    let budget = m.instruction_budget;
                    let native_budget = m.native_block_budget;
                    compiled::dispatch(&mut m, pc).unwrap();
                    assert_eq!(m.ctx.gpr[old_register], u64::from(old));
                    assert_eq!(m.ctx.gpr[result], expected);
                    assert_eq!(m.ctx.gpr[source_register], source);
                    for (i, v) in before.into_iter().enumerate() {
                        if i != old_register && i != result {
                            assert_eq!(m.ctx.gpr[i], v);
                        }
                    }
                    assert!(m.gpr_known(old_register) && m.gpr_known(result));
                    assert_eq!(m.gpr_unknown_origin(saved), Some(pc));
                    let mut bytes = [0xa5; 12];
                    bytes[..4].copy_from_slice(&(expected as u32).to_be_bytes());
                    assert_eq!(m.memory.read::<12>(GuestAddr(0x1000), 4).unwrap(), bytes);
                    assert_eq!(m.ctx.cr, 0x0234_5678 | ((2 | so) << 28));
                    assert_eq!(m.ctx.cr_unknown_mask, 0x00f0_f0f0);
                    assert_eq!(m.ctx.xer, 0x6000_0000 | (so << 31));
                    assert_eq!(
                        (m.ctx.lr, m.ctx.ctr, m.ctx.fpscr),
                        (0xa0000, 73, 0x8207_f000)
                    );
                    assert_eq!(budget - m.instruction_budget, 1);
                    assert_eq!(native_budget - m.native_block_budget, 1);
                    assert_eq!(m.reconstructed_blocks.len(), 1);
                    let b = &m.reconstructed_blocks[0];
                    assert_eq!(
                        (b.pc, b.kind, b.address, b.previous, b.result, b.stored),
                        (
                            pc,
                            "exclusive_word_add",
                            GuestAddr(0x1000),
                            old,
                            expected,
                            expected as u32
                        )
                    );
                }
            }
        }
    }
}
#[test]
fn compiled_add_failures_preserve_memory_outputs_flags_and_receipts() {
    for mode in 0..7 {
        let mut m = machine(STANDARD, u32::MAX, 0xffff_ffff_0000_0002, 1);
        match mode {
            0 => m.exclusive_single_thread = false,
            1 => m.native_block_budget = 0,
            2 => m.invalidate_gpr(STANDARD[0], 0x1110),
            3 => m.invalidate_gpr(STANDARD[2], 0x1114),
            4 => m.invalidate_gpr(STANDARD[5], 0x1118),
            5 => m.ctx.gpr[STANDARD[0]] = 0x1001,
            6 => m.ctx.gpr[STANDARD[0]] = 0x2000,
            _ => unreachable!(),
        }
        let before = m.ctx.gpr;
        let bytes = m.memory.read::<12>(GuestAddr(0x1000), 4).unwrap();
        let flags = (m.ctx.cr, m.ctx.xer, m.ctx.lr, m.ctx.ctr, m.ctx.fpscr);
        let budgets = (m.instruction_budget, m.native_block_budget);
        assert!(compiled::dispatch(&mut m, 0x90000).is_err());
        assert_eq!(m.ctx.cr_unknown_mask, 0xf0f0_f0f0);
        assert_eq!(m.ctx.gpr, before);
        assert_eq!(m.memory.read::<12>(GuestAddr(0x1000), 4).unwrap(), bytes);
        assert_eq!(
            (m.ctx.cr, m.ctx.xer, m.ctx.lr, m.ctx.ctr, m.ctx.fpscr),
            flags
        );
        assert_eq!((m.instruction_budget, m.native_block_budget), budgets);
        assert_eq!(m.gpr_unknown_origin(STANDARD[1]), Some(0x1010));
        assert_eq!(m.gpr_unknown_origin(STANDARD[3]), Some(0x1014));
        assert_eq!(m.gpr_unknown_origin(STANDARD[4]), Some(0x1018));
        assert!(m.reconstructed_blocks.is_empty());
        assert_eq!(m.last_pc, Some(0x90000));
    }
}
#[test]
fn original_loop_repeats_native_add_without_counting_its_seven_words() {
    let mut m = machine(STANDARD, 5, 3, 0);
    let budget = m.instruction_budget;
    compiled::dispatch(&mut m, 0x90200).unwrap();
    assert_eq!(m.ctx.gpr[STANDARD[1]], 8);
    assert_eq!(m.ctx.gpr[STANDARD[3]], 11);
    assert_eq!(m.memory.load_u32(GuestAddr(0x1000)).unwrap(), 11);
    assert_eq!(budget - m.instruction_budget, 5);
    assert_eq!(
        m.reconstructed_blocks
            .iter()
            .map(|b| (b.previous, b.result))
            .collect::<Vec<_>>(),
        vec![(5, 8), (8, 11)]
    );
}
fn words(registers: [usize; 6]) -> Vec<u32> {
    let [a, o, s, r, m, d] = registers.map(|x| x as u32);
    vec![
        0x7c0000a6 | m << 21,
        0x7c010164 | d << 21,
        0x7c000028 | o << 21 | a << 11,
        0x7c000214 | r << 21 | s << 16 | o << 11,
        0x7c00012d | r << 21 | a << 11,
        0x7c010164 | m << 21,
        0x4082ffe8,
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
fn add_requires_its_own_exact_pattern_and_distinct_register_roles() {
    let enabled = EmitOptions {
        allow_untranslated_edges: true,
        native_add_blocks: &[0x1000],
        ..EmitOptions::default()
    };
    let valid = words(STANDARD);
    assert!(emit(&valid, &enabled).is_ok());
    for options in [
        EmitOptions::default(),
        EmitOptions {
            allow_untranslated_edges: true,
            native_atomic_blocks: &[0x1000],
            ..EmitOptions::default()
        },
        EmitOptions {
            allow_untranslated_edges: true,
            native_exchange_blocks: &[0x1000],
            ..EmitOptions::default()
        },
    ] {
        assert!(emit(&valid, &options).is_err());
    }
    for i in 0..7 {
        let mut changed = valid.clone();
        changed[i] ^= 1;
        assert!(
            emit(
                &changed,
                &EmitOptions {
                    fault_unsupported_instructions: true,
                    ..enabled
                }
            )
            .unwrap_err()
            .contains("pattern mismatch")
        );
    }
    for mask in [1, 1 << 10, 1 << 11, 1 << 16] {
        let mut changed = valid.clone();
        changed[3] ^= mask;
        assert!(emit(&changed, &enabled).is_err());
    }
    for left in 0..6 {
        for right in left + 1..6 {
            let mut registers = STANDARD;
            registers[left] = registers[right];
            assert!(emit(&words(registers), &enabled).is_err());
        }
    }
    let mut increment = valid.clone();
    increment[3] = 0x38000001 | (STANDARD[1] as u32) << 21 | (STANDARD[1] as u32) << 16;
    assert!(emit(&increment, &enabled).is_err());
}
#[test]
fn add_inventory_retains_all_indivisible_native_block_guards() {
    let valid = words(STANDARD);
    let enabled = EmitOptions {
        allow_untranslated_edges: true,
        native_add_blocks: &[0x1000],
        ..EmitOptions::default()
    };
    for options in [
        EmitOptions {
            allow_untranslated_edges: false,
            ..enabled
        },
        EmitOptions {
            native_add_blocks: &[0x1000, 0x1000],
            ..enabled
        },
        EmitOptions {
            excluded_ranges: &[(0x1004, 0x1008)],
            ..enabled
        },
        EmitOptions {
            external_targets: &[0x1004],
            ..enabled
        },
    ] {
        assert!(emit(&valid, &options).is_err());
    }
    let with_branch: Vec<_> = [0x4800000c]
        .into_iter()
        .chain(valid.iter().copied())
        .collect();
    let opts = EmitOptions {
        native_add_blocks: &[0x1004],
        ..enabled
    };
    assert!(
        emit(&with_branch, &opts)
            .unwrap_err()
            .contains("direct edge")
    );
    let with_bctr: Vec<_> = [0x4e800420]
        .into_iter()
        .chain(valid.iter().copied())
        .collect();
    assert!(
        emit(
            &with_bctr,
            &EmitOptions {
                local_indirect_edges: &[(0x1000, 0x1008)],
                ..opts
            }
        )
        .unwrap_err()
        .contains("local indirect edge")
    );
    let image: Vec<_> = valid.iter().flat_map(|w| w.to_be_bytes()).collect();
    let functions = [
        Function {
            address: 0x1000,
            instructions: 8,
        },
        Function {
            address: 0x1004,
            instructions: 7,
        },
    ];
    assert!(
        emit_with_options(&image, 0x1000, &functions, &enabled)
            .unwrap_err()
            .contains("inside native reconstruction")
    );
}
