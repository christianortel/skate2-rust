use ppc_aot::{Function, emit};
use ppc_runtime::{Context, Fault, Machine};

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/vector_byte_splat.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x400000;
    m.ctx.ctr = 23;
    m.ctx.cr = 0x1234_5678;
    m.ctx.cr_unknown_mask = u32::MAX;
    m.ctx.xer = 0xe123_4567;
    m.ctx.fpscr = 0x8202_4000;
    m.ctx.fpscr_unknown_mask = 0x1234;
    m.ctx.fpr_integer_mask = 0x1249;
    m.ctx.fpr = std::array::from_fn(|r| f64::from_bits(0x7ff0_0000_0000_0001 + r as u64));
    m.ctx.vr = std::array::from_fn(|r| std::array::from_fn(|b| (r * 19 + b * 37) as u8));
    for register in 0..32 {
        m.ctx.gpr[register] = 0xabc0 + register as u64;
        m.invalidate_gpr(register, 0x1110);
    }
    m
}

fn assert_scalar_state(m: &Machine, before: &Context) {
    assert_eq!(m.ctx.gpr, before.gpr);
    assert_eq!(m.ctx.fpr.map(f64::to_bits), before.fpr.map(f64::to_bits));
    assert_eq!(m.ctx.fpr_integer_mask, before.fpr_integer_mask);
    assert_eq!(m.ctx.lr, before.lr);
    assert_eq!(m.ctx.ctr, before.ctr);
    assert_eq!(m.ctx.cr, before.cr);
    assert_eq!(m.ctx.cr_unknown_mask, before.cr_unknown_mask);
    assert_eq!(m.ctx.xer, before.xer);
    assert_eq!(m.ctx.fpscr, before.fpscr);
    assert_eq!(m.ctx.fpscr_unknown_mask, before.fpscr_unknown_mask);
    for register in 0..32 {
        assert_eq!(m.gpr_unknown_origin(register), Some(0x1110));
    }
    assert_eq!(m.memory.regions().count(), 0);
}

#[test]
fn all_registers_and_byte_indices_preserve_source_aliases_and_unrelated_state() {
    assert_eq!(compiled::CASES.len(), 1024);
    for &(address, destination, source, index) in compiled::CASES {
        let mut m = machine();
        let before = m.ctx.clone();
        let mut expected = before.vr;
        expected[destination].fill(before.vr[source][index]);
        compiled::dispatch(&mut m, address).unwrap();
        assert_eq!(m.ctx.vr, expected, "v{destination}, v{source}, byte{index}");
        assert_scalar_state(&m, &before);
    }
}

#[test]
fn every_selected_byte_value_is_copied_without_signed_conversion_or_word_reordering() {
    for (address, destination, source, index) in compiled::CASES
        .iter()
        .copied()
        .filter(|(_, destination, source, _)| destination == source)
        .take(16)
    {
        assert_eq!(destination, source); // Exercise the source/destination alias.
        for byte in 0..=255_u8 {
            let mut m = machine();
            m.ctx.vr[source].fill(byte.wrapping_add(1));
            m.ctx.vr[source][index] = byte;
            let before = m.ctx.clone();
            let mut expected = before.vr;
            expected[destination].fill(byte);
            compiled::dispatch(&mut m, address).unwrap();
            assert_eq!(m.ctx.vr, expected);
            assert_scalar_state(&m, &before);
        }
    }
}

#[test]
fn reserved_immediate_bit_and_neighbor_opcodes_fault_without_effects() {
    assert_eq!(compiled::REJECTED.len(), 19);
    assert_eq!(compiled::UNTRANSLATED_INSTRUCTIONS, compiled::REJECTED);
    for &(address, _) in compiled::REJECTED {
        let mut m = machine();
        let before = m.ctx.clone();
        assert_eq!(
            compiled::dispatch(&mut m, address),
            Err(Fault::UntranslatedCode(address))
        );
        assert_eq!(m.ctx.vr, before.vr);
        assert_scalar_state(&m, &before);
    }
}

#[test]
fn strict_decoder_rejects_reserved_and_unimplemented_neighbor_forms() {
    for &(_, word) in compiled::REJECTED {
        let image: Vec<_> = [word, 0x4e800020]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        let error = emit(
            &image,
            0,
            &[Function {
                address: 0,
                instructions: 2,
            }],
        )
        .unwrap_err();
        assert!(error.contains("unsupported instruction"), "{error}");
    }
}
