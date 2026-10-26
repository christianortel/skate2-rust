//! Native compiled scalar classes, with independent bit and transaction oracles.
use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/scalar_frontier.rs"));
}

fn machine(inputs: &[usize]) -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a5000000000000 | r as u64);
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0000000000001 + r as u64));
    m.ctx.vr[127] = [0xa5; 16];
    m.ctx.lr = 0x500000;
    m.ctx.ctr = 0x13572468;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0xa1234567;
    m.ctx.fpscr_unknown_mask = 0x76543210;
    m.ctx.fpr_integer_mask = 0xa5a5a5a5;
    for r in 0..32 {
        if !inputs.contains(&r) {
            m.invalidate_gpr(r, 0x1000 + r as u32 * 4);
        }
    }
    m
}
fn context_eq(a: &Context, b: &Context) {
    assert_eq!(a.gpr, b.gpr);
    assert_eq!(a.fpr.map(f64::to_bits), b.fpr.map(f64::to_bits));
    assert_eq!(a.vr, b.vr);
    assert_eq!(
        (
            a.lr,
            a.ctr,
            a.cr,
            a.cr_unknown_mask,
            a.xer,
            a.fpscr,
            a.fpscr_unknown_mask,
            a.fpr_integer_mask
        ),
        (
            b.lr,
            b.ctr,
            b.cr,
            b.cr_unknown_mask,
            b.xer,
            b.fpscr,
            b.fpscr_unknown_mask,
            b.fpr_integer_mask
        )
    );
}
fn origins(m: &Machine) -> [Option<u32>; 32] {
    std::array::from_fn(|r| m.gpr_unknown_origin(r))
}
fn memory(m: &Machine) -> Vec<(GuestAddr, Vec<u8>)> {
    m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect()
}
fn result_origins(m: &Machine, old: [Option<u32>; 32], destination: usize) {
    assert_eq!(
        origins(m),
        std::array::from_fn(|r| if r == destination { None } else { old[r] })
    );
}
fn bit(value: u64, n: usize) -> bool {
    value & (1_u64 << n) != 0
}
fn bit_oracle(class: u32, s: u64, b: u64, shift: u32) -> (u64, bool) {
    let mut result = 0_u64;
    let n = match class {
        3 => (b % 128) as usize,
        4 => (b % 64) as usize,
        _ => shift as usize,
    };
    for i in 0..64 {
        let one = match class {
            0 => bit(s, i) || !bit(b, i),
            1 => bit(s, i) && bit(b, i),
            2 => bit(s, i.min(31)),
            3 => n < 64 && i >= n && bit(s, i - n),
            4 => i < 32 && i + n < 32 && bit(s, i + n),
            5 => bit(s, (i + n).min(63)),
            _ => unreachable!(),
        };
        if one {
            result |= 1_u64 << i;
        }
    }
    (
        result,
        class == 5 && bit(s, 63) && (0..n).any(|i| bit(s, i)),
    )
}
fn record_oracle(c: &mut Context, value: u64) {
    let class = |width: usize| {
        if (0..width).all(|i| !bit(value, i)) {
            2_u32
        } else if bit(value, width - 1) {
            8
        } else {
            4
        }
    };
    let w = class(32);
    let d = class(64);
    c.cr = (c.cr & 0x0fffffff) | (((w & d) | ((c.xer >> 31) & 1)) << 28);
    c.cr_unknown_mask = (c.cr_unknown_mask & 0x0fffffff) | ((w ^ d) << 28);
}

#[test]
fn logical_record_and_shift_bits_aliases_high_counts_and_status() {
    let values = [
        0,
        1,
        0x7fffffff,
        0x80000000,
        0xffff_ffff,
        0x8000000000000001,
        u64::MAX,
        0x1234567800008000,
    ];
    let counts = [
        0,
        1,
        2,
        31,
        32,
        63,
        64,
        127,
        128,
        129,
        0x1000000000000081,
        u64::MAX,
    ];
    for &(entry, class, s, a, b, shift) in compiled::CASES {
        if class >= 6 {
            continue;
        }
        for source in values {
            for count in counts {
                let inputs = if matches!(class, 2 | 5) {
                    vec![s]
                } else {
                    vec![s, b]
                };
                let mut m = machine(&inputs);
                m.ctx.gpr[s] = source;
                if !matches!(class, 2 | 5) {
                    m.ctx.gpr[b] = count;
                }
                // Aliases intentionally use the same old register value.
                m.ctx.xer = (m.ctx.xer & !0x80000000) | ((((source ^ count) & 1) as u32) << 31);
                let mut expected = m.ctx.clone();
                let (value, carry) = bit_oracle(class, m.ctx.gpr[s], m.ctx.gpr[b], shift);
                if class == 5 {
                    expected.xer = (expected.xer & !0x20000000) | ((carry as u32) << 29);
                }
                if matches!(class, 1 | 2) {
                    record_oracle(&mut expected, value);
                }
                expected.gpr[a] = value;
                let old = origins(&m);
                compiled::dispatch(&mut m, entry).unwrap();
                context_eq(&m.ctx, &expected);
                result_origins(&m, old, a);
                assert!(memory(&m).is_empty());
            }
        }
    }
}

fn address_inputs(m: &mut Machine, a: usize, b: usize, address: u32) -> bool {
    if a == 0 {
        m.ctx.gpr[b] = u64::from(address);
    } else if a == b {
        if address & 1 != 0 {
            return false;
        }
        m.ctx.gpr[a] = 0x1357000000000000 | u64::from(address / 2);
    } else {
        m.ctx.gpr[a] = 0xabcd000000000000 | u64::from(address.wrapping_sub(16));
        m.ctx.gpr[b] = 0xfeed000000000010;
    }
    true
}
fn input_roles(class: u32, d: usize, a: usize, b: usize) -> Vec<usize> {
    if class == 8 {
        vec![d, a, b]
    } else if a == 0 {
        vec![b]
    } else {
        vec![a, b]
    }
}
#[test]
fn indexed_loads_and_update_store_all_register_roles_old_aliases_and_guard_bytes() {
    for &(entry, class, d, a, b, _) in compiled::CASES {
        if class < 6 {
            continue;
        }
        for address in [0x8040_u32, 0x8041, 0xffff_fffc] {
            if class == 8 && address & 3 != 0 {
                continue;
            }
            let mut m = machine(&input_roles(class, d, a, b));
            if !address_inputs(&mut m, a, b, address) {
                continue;
            }
            let base = address - 4;
            let mut bytes = vec![0xa5; if address == 0xfffffffc { 8 } else { 12 }];
            bytes[4..8].copy_from_slice(&[0x80, 0x23, 0x45, 0x67]);
            m.memory.map(GuestAddr(base), bytes.clone()).unwrap();
            let mut expected = m.ctx.clone();
            let destination = if class == 8 { a } else { d };
            if class == 8 {
                let s = m.ctx.gpr[d];
                bytes[4..8].copy_from_slice(&[
                    (s >> 24) as u8,
                    (s >> 16) as u8,
                    (s >> 8) as u8,
                    s as u8,
                ]);
                expected.gpr[a] = u64::from(address);
            } else if class == 6 {
                expected.gpr[d] = 0x67452380;
            } else {
                expected.gpr[d] = 0xffffffff80234567;
            }
            let old = origins(&m);
            compiled::dispatch(&mut m, entry).unwrap();
            context_eq(&m.ctx, &expected);
            result_origins(&m, old, destination);
            assert_eq!(memory(&m), vec![(GuestAddr(base), bytes)]);
        }
    }
}

#[test]
fn unknown_inputs_and_memory_faults_publish_no_partial_result_or_update() {
    for &(entry, class, d, a, b, _) in compiled::CASES {
        let roles = if class >= 6 {
            input_roles(class, d, a, b)
        } else if matches!(class, 2 | 5) {
            vec![d]
        } else {
            vec![d, b]
        };
        for role in roles {
            let mut m = machine(&(0..32).collect::<Vec<_>>());
            m.invalidate_gpr(role, 0x12345678);
            let old = m.ctx.clone();
            let known = origins(&m);
            let result = compiled::dispatch(&mut m, entry);
            assert!(
                matches!(result, Err(Fault::UnknownGpr { .. })),
                "class{class} role{role}: {result:?}"
            );
            context_eq(&m.ctx, &old);
            assert_eq!(origins(&m), known);
            assert!(memory(&m).is_empty());
        }
    }
    for class in [6, 7, 8] {
        let &(entry, _, d, a, b, _) = compiled::CASES
            .iter()
            .find(|c| c.1 == class && c.2 == 3 && c.3 == 4 && c.4 == 5)
            .unwrap();
        for (address, regions) in [
            (0x8000, vec![]),
            (0x8000, vec![(0x8000, 3)]),
            (0x8000, vec![(0x8000, 2), (0x8002, 2)]),
            (0xfffffffe, vec![(0xfffffffc, 4)]),
            (0x0ffffffe, vec![(0x0ffffffc, 8)]),
            (0x8001, vec![]),
        ] {
            let mut m = machine(&input_roles(class, d, a, b));
            address_inputs(&mut m, a, b, address);
            for (base, length) in regions {
                m.memory.map(GuestAddr(base), vec![0xa5; length]).unwrap();
            }
            let old = m.ctx.clone();
            let known = origins(&m);
            let bytes = memory(&m);
            assert!(compiled::dispatch(&mut m, entry).is_err());
            context_eq(&m.ctx, &old);
            assert_eq!(origins(&m), known);
            assert_eq!(memory(&m), bytes);
        }
    }
}

#[test]
fn actual_stack_update_word_uses_old_backchain_and_all_source_word_classes_compile() {
    assert_eq!(compiled::ACTUAL.len(), 9);
    let &(entry, _) = compiled::ACTUAL.iter().find(|x| x.1 == 0x7d01616e).unwrap();
    for (old_sp, size) in [(0x7003e000_u32, 128_u32), (0x7003e000, 4096), (0x40, 64)] {
        let mut m = machine(&[1, 8, 12]);
        m.ctx.gpr[1] = 0xdead000000000000 | u64::from(old_sp);
        m.ctx.gpr[8] = 0xfeed000000000000 | u64::from(old_sp);
        m.ctx.gpr[12] = u64::from(size).wrapping_neg();
        let next = old_sp.wrapping_sub(size);
        m.memory.map(GuestAddr(next), vec![0xa5; 8]).unwrap();
        let mut expected = m.ctx.clone();
        expected.gpr[1] = u64::from(next);
        compiled::dispatch(&mut m, entry).unwrap();
        context_eq(&m.ctx, &expected);
        assert_eq!(
            m.memory.read::<4>(GuestAddr(next), 4).unwrap(),
            old_sp.to_be_bytes()
        );
        assert_eq!(
            m.memory.read::<4>(GuestAddr(next + 4), 4).unwrap(),
            [0xa5; 4]
        );
    }
}

#[test]
fn canonical_constraints_and_unimplemented_record_update_fp_forms_stay_strict() {
    let rejected = |word: u32| {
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
            .is_err(),
            "{word:08x}"
        );
    };
    for xo in [27, 412, 536, 341, 534, 183] {
        rejected((31 << 26) | (3 << 21) | (4 << 16) | (5 << 11) | (xo << 1) | 1);
    }
    rejected((31 << 26) | (3 << 21) | (5 << 11) | (183 << 1));
    rejected((31 << 26) | (3 << 21) | (4 << 16) | (413 << 2) | 1);
    for reserved in 1..32 {
        rejected((31 << 26) | (3 << 21) | (4 << 16) | (reserved << 11) | (986 << 1) | 1);
    }
    for word in [
        0xfc00081e_u32,
        (31 << 26) | (3 << 21) | (4 << 16) | (5 << 11) | (373 << 1),
    ] {
        rejected(word);
    }
}
