use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, GuestAddr, Machine};
#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/vector_collision.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xe1234567;
    m.ctx.fpscr = u32::MAX;
    m.ctx.fpscr_unknown_mask = u32::MAX;
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|i| (r * 19 + i * 37) as u8));
    m
}
fn unchanged(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.gpr, before.gpr);
    assert_eq!(m.ctx.fpr, before.fpr);
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
    assert_eq!(m.ctx.lr, before.lr);
    assert_eq!(m.ctx.ctr, before.ctr);
    assert_eq!(m.ctx.cr, before.cr);
    assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
    assert_eq!(m.ctx.xer, before.xer);
    assert_eq!(m.ctx.fpscr, before.fpscr);
    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
}
fn vector(v: [i32; 4]) -> [u8; 16] {
    std::array::from_fn(|i| v[i / 4].to_be_bytes()[i % 4])
}
fn values(v: [u8; 16]) -> [i32; 4] {
    std::array::from_fn(|i| i32::from_be_bytes(v[i * 4..i * 4 + 4].try_into().unwrap()))
}

#[test]
fn right_load_all_banks_offsets_and_zero_base_access_only_exact_prefix() {
    for &(entry, d, a, b) in compiled::LOADS {
        for offset in 0..16_u32 {
            let mut m = machine();
            let address = 0x4000 + if a == b && a != 0 { offset * 2 } else { offset };
            if a == 0 {
                m.ctx.gpr[b] = u64::from(address);
                if b != 0 {
                    m.invalidate_gpr(0, 0x1110);
                }
            } else if a == b {
                m.ctx.gpr[a] = u64::from(address / 2);
            } else {
                m.ctx.gpr[a] = 0x1234000000004000;
                m.ctx.gpr[b] = u64::from(address - 0x4000);
            }
            let length = (address & 15) as usize;
            let data: Vec<u8> = (0..length).map(|i| (i * 29 + 17) as u8).collect();
            // Neither the effective address nor the unused aligned suffix is mapped.
            if length != 0 {
                m.memory
                    .map(GuestAddr(address & !15), data.clone())
                    .unwrap();
            }
            let before = m.ctx.clone();
            let mut expected = before.vr;
            expected[d] = [0; 16];
            expected[d][16 - length..].copy_from_slice(&data);
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.vr, expected);
            unchanged(&m, &before);
            if length != 0 {
                assert_eq!(m.memory.regions().next().unwrap().1, &data);
            }
            if a == 0 && b != 0 {
                assert_eq!(m.gpr_unknown_origin(0), Some(0x1110));
            }
        }
    }
}

#[test]
fn right_load_wrapping_addresses_incomplete_ranges_and_unknown_inputs_fail_closed() {
    let &(entry, d, a, b) = compiled::LOADS
        .iter()
        .find(|&&(_, _, a, b)| a != 0 && b != 0 && a != b)
        .unwrap();
    for (left, right, address) in [
        (0xfffffff0, 31, 15),
        (0xfffffff0, 15, 0xffffffff),
        (0xfffffff0, 0, 0xfffffff0),
    ] {
        let mut m = machine();
        m.ctx.gpr[a] = left;
        m.ctx.gpr[b] = right;
        let n = (address & 15) as usize;
        let data = vec![0xa5; n];
        if n != 0 {
            m.memory
                .map(GuestAddr(address & !15), data.clone())
                .unwrap();
        }
        let before = m.ctx.clone();
        let mut expected = before.vr;
        expected[d] = [0; 16];
        expected[d][16 - n..].copy_from_slice(&data);
        compiled::dispatch(&mut m, entry).unwrap();
        assert_eq!(m.ctx.vr, expected);
        unchanged(&m, &before);
    }
    for n in 1..16_usize {
        let mut m = machine();
        m.ctx.gpr[a] = 0x4000;
        m.ctx.gpr[b] = n as u64;
        if n > 1 {
            m.memory.map(GuestAddr(0x4000), vec![0xa5; n - 1]).unwrap();
        }
        let before = m.ctx.clone();
        assert_eq!(
            compiled::dispatch(&mut m, entry),
            Err(Fault::Unmapped {
                address: GuestAddr(0x4000),
                length: n
            })
        );
        assert_eq!(m.ctx.vr, before.vr);
        unchanged(&m, &before);
    }
    for &(entry, _, a, b) in compiled::LOADS {
        for unknown in [a, b] {
            if unknown == 0 && a == 0 && b != 0 {
                continue;
            }
            let mut m = machine();
            m.invalidate_gpr(unknown, 0x1110);
            let before = m.ctx.clone();
            assert_eq!(
                compiled::dispatch(&mut m, entry),
                Err(Fault::UnknownGpr {
                    register: unknown,
                    provenance_pc: 0x1110
                })
            );
            assert_eq!(m.ctx.vr, before.vr);
            unchanged(&m, &before);
        }
    }
}

#[test]
fn high_halfword_merge_preserves_guest_byte_order_and_all_aliases() {
    for &(entry, add, d, a, b) in compiled::BINARY {
        if add {
            continue;
        }
        for seed in 0..16_u8 {
            let mut m = machine();
            m.ctx.vr = std::array::from_fn(|r| {
                std::array::from_fn(|i| seed.wrapping_mul(17).wrapping_add((r * 31 + i * 19) as u8))
            });
            for r in 0..32 {
                m.invalidate_gpr(r, 0x1110);
            }
            let before = m.ctx.clone();
            let mut expected = before.vr;
            let mut output = [0; 16];
            for half in 0..4 {
                output[half * 4..half * 4 + 2]
                    .copy_from_slice(&before.vr[a][half * 2..half * 2 + 2]);
                output[half * 4 + 2..half * 4 + 4]
                    .copy_from_slice(&before.vr[b][half * 2..half * 2 + 2]);
            }
            expected[d] = output;
            compiled::dispatch(&mut m, entry).unwrap();
            assert_eq!(m.ctx.vr, expected);
            unchanged(&m, &before);
            for r in 0..32 {
                assert_eq!(m.gpr_unknown_origin(r), Some(0x1110));
            }
        }
    }
}

#[test]
fn signed_word_add_uses_wide_oracle_and_rejects_saturation_in_every_lane() {
    for &(entry, add, d, a, b) in compiled::BINARY {
        if !add {
            continue;
        }
        for (left, right) in [
            (i32::MAX, 0),
            (i32::MIN, 0),
            (i32::MAX, -1),
            (i32::MIN, 1),
            (17, -19),
            (i32::MAX, 1),
            (i32::MIN, -1),
            (1_073_741_823, 1_073_741_824),
        ] {
            let mut m = machine();
            m.ctx.vr[a] = vector([left, 0, 123, -456]);
            m.ctx.vr[b] = vector([right, 0, -56, 123]);
            for r in 0..32 {
                m.invalidate_gpr(r, 0x1110);
            }
            let before = m.ctx.clone();
            let av = values(before.vr[a]);
            let bv = values(before.vr[b]);
            let sums: [i64; 4] = std::array::from_fn(|i| i64::from(av[i]) + i64::from(bv[i]));
            if sums.iter().all(|&x| i32::try_from(x).is_ok()) {
                let mut expected = before.vr;
                expected[d] = vector(sums.map(|x| x as i32));
                compiled::dispatch(&mut m, entry).unwrap();
                assert_eq!(m.ctx.vr, expected);
            } else {
                assert_eq!(
                    compiled::dispatch(&mut m, entry),
                    Err(Fault::UnsupportedIntegerState)
                );
                assert_eq!(m.ctx.vr, before.vr);
            }
            unchanged(&m, &before);
            for r in 0..32 {
                assert_eq!(m.gpr_unknown_origin(r), Some(0x1110));
            }
        }
        for lane in 0..4 {
            for overflow in [i32::MAX, i32::MIN] {
                let mut m = machine();
                let mut input = [0; 4];
                input[lane] = overflow;
                m.ctx.vr[a] = vector(input);
                m.ctx.vr[b] = vector(input);
                let before = m.ctx.clone();
                assert_eq!(
                    compiled::dispatch(&mut m, entry),
                    Err(Fault::UnsupportedIntegerState)
                );
                assert_eq!(m.ctx.vr, before.vr);
                unchanged(&m, &before);
            }
        }
    }
}

#[test]
fn adjacent_unverified_encodings_remain_unsupported() {
    for word in [0x1000004d_u32, 0x10000381, 0x10000643] {
        let bytes = [word.to_be_bytes(), 0x4e800020_u32.to_be_bytes()].concat();
        assert!(
            emit(
                &bytes,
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
