//! Canonical LHA, EXTSH/EXTSH., and non-recording SRD from PowerPC 2.02 Book I.
//! Independent bit/weight oracles exercise native AOT output and strict faults.
use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/formatter_integer.rs"));
}

fn machine(inputs: &[usize]) -> Machine {
    let mut m = Machine::default();
    m.ctx.gpr = std::array::from_fn(|r| 0xa5a5000000000000 | r as u64);
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0000000000001 + r as u64));
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r + i * 7) as u8));
    m.ctx.lr = 0x500000;
    m.ctx.ctr = u64::MAX;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0x87654321;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = 0xa1234567;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.fpr_integer_mask = 0x98765432;
    m.memory.map(GuestAddr(0x900000), vec![0xa5; 8]).unwrap();
    for r in 0..32 {
        if !inputs.contains(&r) {
            m.invalidate_gpr(r, 0x1000 + r as u32 * 4);
        }
    }
    m
}

fn origins(m: &Machine) -> [Option<u32>; 32] {
    std::array::from_fn(|r| m.gpr_unknown_origin(r))
}

fn memory(m: &Machine) -> Vec<(GuestAddr, Vec<u8>)> {
    m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect()
}

fn context_eq(actual: &Context, expected: &Context) {
    assert_eq!(actual.gpr, expected.gpr);
    assert_eq!(actual.fpr.map(f64::to_bits), expected.fpr.map(f64::to_bits));
    assert_eq!(actual.vr, expected.vr);
    assert_eq!(
        (
            actual.lr,
            actual.ctr,
            actual.cr,
            actual.cr_unknown_mask,
            actual.xer
        ),
        (
            expected.lr,
            expected.ctr,
            expected.cr,
            expected.cr_unknown_mask,
            expected.xer
        )
    );
    assert_eq!(
        (
            actual.fpscr,
            actual.fpscr_unknown_mask,
            actual.fpr_integer_mask
        ),
        (
            expected.fpscr,
            expected.fpscr_unknown_mask,
            expected.fpr_integer_mask
        )
    );
}

fn signed_halfword(bits: u16) -> u64 {
    if bits & 0x8000 == 0 {
        u64::from(bits)
    } else {
        u64::MAX - u64::from(0xffff - bits)
    }
}

fn shifted_bits(value: u64, raw_count: u64) -> u64 {
    let count = (raw_count & 127) as usize;
    let mut result = 0;
    for destination in 0..64 {
        let source = destination + count;
        if source < 64 && value & (1_u64 << source) != 0 {
            result |= 1_u64 << destination;
        }
    }
    result
}

fn result_origins(m: &Machine, before: [Option<u32>; 32], destination: usize) {
    for (r, origin) in before.into_iter().enumerate() {
        assert_eq!(
            m.gpr_unknown_origin(r),
            if r == destination { None } else { origin }
        );
    }
}

fn load_machine(a: usize, displacement: i16, address: u32) -> (Machine, GuestAddr) {
    let mut m = machine(if a == 0 {
        &[]
    } else {
        std::slice::from_ref(&a)
    });
    let ea = if a == 0 {
        displacement as i32 as u32
    } else {
        m.ctx.gpr[a] = 0x1357246800000000 | u64::from(address.wrapping_sub(displacement as u32));
        address
    };
    (m, GuestAddr(ea))
}

#[test]
fn lha_sign_extension_signed_displacements_and_all_register_role_categories() {
    assert_eq!(compiled::LHA.len(), 768);
    for &(entry, d, a, displacement) in compiled::LHA {
        if a == 0 && displacement & 1 != 0 {
            continue;
        }
        for address in [0, 0x407e, 0xfffffffe] {
            for bits in [0_u16, 1, 0x1234, 0x7fff, 0x8000, 0x8001, 0xffff] {
                let (mut m, ea) = load_machine(a, displacement, address);
                m.memory.map(ea, bits.to_be_bytes().to_vec()).unwrap();
                let mut expected = m.ctx.clone();
                expected.gpr[d] = signed_halfword(bits);
                let known = origins(&m);
                let old_memory = memory(&m);
                compiled::dispatch(&mut m, entry).unwrap();
                context_eq(&m.ctx, &expected);
                result_origins(&m, known, d);
                assert_eq!(memory(&m), old_memory);
            }
        }
    }
}

#[test]
fn lha_alignment_mapping_and_unknown_base_faults_are_transactional() {
    for &(entry, _, a, displacement) in compiled::LHA {
        for address in [0x407e, 0x407f, 0xfffffffe, u32::MAX] {
            for mode in 0..4 {
                let (mut m, ea) = load_machine(a, displacement, address);
                if mode == 1 {
                    m.memory.map(ea, vec![0x80]).unwrap();
                } else if mode == 2 {
                    m.memory.map(ea, vec![0x80]).unwrap();
                    m.memory
                        .map(GuestAddr(ea.0.wrapping_add(1)), vec![1])
                        .unwrap();
                } else if mode == 3 {
                    if a == 0 {
                        continue;
                    }
                    m.invalidate_gpr(a, 0x2340);
                }
                let before = m.ctx.clone();
                let known = origins(&m);
                let old_memory = memory(&m);
                let expected = if mode == 3 {
                    Fault::UnknownGpr {
                        register: a,
                        provenance_pc: 0x2340,
                    }
                } else if ea.0 & 1 != 0 {
                    Fault::Misaligned {
                        address: ea,
                        alignment: 2,
                    }
                } else {
                    Fault::Unmapped {
                        address: ea,
                        length: 2,
                    }
                };
                assert_eq!(compiled::dispatch(&mut m, entry), Err(expected));
                context_eq(&m.ctx, &before);
                assert_eq!(origins(&m), known);
                assert_eq!(memory(&m), old_memory);
            }
        }
    }
}

fn extsh_expected(before: &Context, source: usize, destination: usize, record: bool) -> Context {
    let mut expected = before.clone();
    let low = (before.gpr[source] & 0xffff) as u16;
    expected.gpr[destination] = signed_halfword(low);
    if record {
        let class = if low == 0 {
            2
        } else if low & 0x8000 != 0 {
            8
        } else {
            4
        };
        expected.cr = (before.cr & 0x0fffffff) | ((class | ((before.xer >> 31) & 1)) << 28);
        expected.cr_unknown_mask = before.cr_unknown_mask & 0x0fffffff;
    }
    expected
}

#[test]
fn extsh_every_source_destination_pair_has_full_sign_extension_exact_cr0_and_so() {
    assert_eq!(compiled::EXTSH.len(), 2048);
    for &(entry, source, destination, record) in compiled::EXTSH {
        for value in [
            0,
            1,
            0x7fff,
            0x8000,
            0xffff,
            0x1234567800008000,
            0xffffffffffff7fff,
            0xdeadbeefcafe0000,
        ] {
            for so in [0, 1] {
                let mut m = machine(&[source]);
                m.ctx.gpr[source] = value;
                m.ctx.xer = (m.ctx.xer & !(1 << 31)) | (so << 31);
                let expected = extsh_expected(&m.ctx, source, destination, record);
                let known = origins(&m);
                let old_memory = memory(&m);
                compiled::dispatch(&mut m, entry).unwrap();
                context_eq(&m.ctx, &expected);
                result_origins(&m, known, destination);
                assert_eq!(memory(&m), old_memory);
            }
        }
    }
}

#[test]
fn extsh_exhaustive_low_halfword_patterns_ignore_dirty_upper_bits_on_real_r0_alias() {
    for &(entry, source, destination, record) in compiled::EXTSH {
        if source != 0 || destination != 0 {
            continue;
        }
        for low in 0..=u16::MAX {
            let mut m = machine(&[0]);
            m.ctx.gpr[0] = 0x12345678cafe0000 | u64::from(low);
            let expected = extsh_expected(&m.ctx, 0, 0, record);
            compiled::dispatch(&mut m, entry).unwrap();
            context_eq(&m.ctx, &expected);
        }
    }
}

#[test]
fn extsh_and_srd_unknown_inputs_do_not_publish_results_or_status() {
    for &(entry, source, _, _) in compiled::EXTSH {
        let mut m = machine(&[source]);
        m.invalidate_gpr(source, 0x2340);
        let before = m.ctx.clone();
        let known = origins(&m);
        let old_memory = memory(&m);
        assert_eq!(
            compiled::dispatch(&mut m, entry),
            Err(Fault::UnknownGpr {
                register: source,
                provenance_pc: 0x2340
            })
        );
        context_eq(&m.ctx, &before);
        assert_eq!(origins(&m), known);
        assert_eq!(memory(&m), old_memory);
    }
    for &(entry, source, _, shift) in compiled::SRD {
        for input in [source, shift] {
            let mut m = machine(&[source, shift]);
            m.invalidate_gpr(input, 0x3450);
            let before = m.ctx.clone();
            let known = origins(&m);
            let old_memory = memory(&m);
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: input,
                    provenance_pc: 0x3450
                })
            );
            context_eq(&m.ctx, &before);
            assert_eq!(origins(&m), known);
            assert_eq!(memory(&m), old_memory);
        }
    }
}

#[test]
fn srd_all_source_bits_all_seven_bit_counts_and_ignored_high_count_bits() {
    let &(entry, source, destination, shift) = compiled::SRD
        .iter()
        .find(|&&(_, s, a, b)| s != a && s != b && a != b)
        .unwrap();
    for bit in 0..64 {
        for count in 0..128 {
            for high in [0, 128, 1_u64 << 32, 1_u64 << 63, !127_u64] {
                let mut m = machine(&[source, shift]);
                m.ctx.gpr[source] = 1_u64 << bit;
                m.ctx.gpr[shift] = high | count;
                let mut expected = m.ctx.clone();
                expected.gpr[destination] = shifted_bits(m.ctx.gpr[source], m.ctx.gpr[shift]);
                compiled::dispatch(&mut m, entry).unwrap();
                context_eq(&m.ctx, &expected);
            }
        }
    }
}

#[test]
fn srd_aliases_and_register_zero_consume_original_operands_and_preserve_status() {
    assert_eq!(compiled::SRD.len(), 224);
    for &(entry, source, destination, shift) in compiled::SRD {
        for value in [0, 1, 0x8000000000000001, u64::MAX, 0x0123456789abcdef] {
            for count in [0, 1, 31, 32, 63, 64, 65, 127, 128, 129, 0x1000000000000081] {
                let mut m = machine(&[source, shift]);
                m.ctx.gpr[source] = value;
                m.ctx.gpr[shift] = count;
                let mut expected = m.ctx.clone();
                expected.gpr[destination] = shifted_bits(m.ctx.gpr[source], m.ctx.gpr[shift]);
                let known = origins(&m);
                let old_memory = memory(&m);
                compiled::dispatch(&mut m, entry).unwrap();
                context_eq(&m.ctx, &expected);
                result_origins(&m, known, destination);
                assert_eq!(memory(&m), old_memory);
            }
        }
    }
}

fn rejected(word: u32) {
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

#[test]
fn noncanonical_reserved_extsh_and_unimplemented_neighbor_forms_stay_strict() {
    for reserved in 1..32 {
        for record in [0, 1] {
            for (source, destination) in [(0, 0), (3, 4), (31, 31)] {
                rejected(
                    (31 << 26)
                        | (source << 21)
                        | (destination << 16)
                        | (reserved << 11)
                        | (922 << 1)
                        | record,
                );
            }
        }
    }
    for &(_, source, destination, shift) in compiled::SRD {
        rejected(
            (31 << 26)
                | (source as u32) << 21
                | (destination as u32) << 16
                | (shift as u32) << 11
                | (539 << 1)
                | 1,
        );
    }
    for word in [
        (43 << 26) | (3 << 21) | (4 << 16),
        (31 << 26) | (3 << 21) | (4 << 16) | (343 << 1),
        (31 << 26) | (3 << 21) | (4 << 16) | (375 << 1),
    ] {
        rejected(word);
    }
}
