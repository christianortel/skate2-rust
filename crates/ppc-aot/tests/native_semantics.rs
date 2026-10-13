use ppc_runtime::{Fault, GuestAddr, Machine};
#[allow(unused_imports)]
mod fixture {
    include!(concat!(env!("OUT_DIR"), "/synthetic_aot.rs"));
}
fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x8003;
    m.ctx.gpr[3] = 0x2000;
    m.ctx.ctr = 0x1020;
    m.memory.map(GuestAddr(0x2000), vec![0; 16]).unwrap();
    m
}
#[test]
fn compiled_lr_transfers_reject_unsupported_returns_and_tail_calls() {
    for address in [0x1000, 0x1030, 0x1040] {
        let mut m = machine();
        assert_eq!(
            fixture::dispatch(&mut m, address),
            Err(Fault::UnsupportedReturn {
                expected: 0x8000,
                actual: 0x2000
            })
        );
        assert_eq!(m.calls, [address]); // no tail target executed before rejection
    }
    let mut m = machine();
    assert_eq!(
        fixture::dispatch(&mut m, 0x1010),
        Err(Fault::UnsupportedReturn {
            expected: 0x8000,
            actual: 0x1014
        })
    );
    assert_eq!(m.calls, [0x1010, 0x1020]);
}
#[test]
fn compiled_valid_restored_lr_and_low_bit_masking_return_normally() {
    let mut m = machine();
    fixture::dispatch(&mut m, 0x1070).unwrap();
    assert_eq!(m.ctx.lr, 0x8003);
    assert_eq!(m.calls, [0x1070, 0x1020]);
    for address in [0x1000, 0x1030, 0x1040] {
        let mut m = machine();
        m.ctx.gpr[3] = 0x8001;
        fixture::dispatch(&mut m, address).unwrap();
        assert_eq!(m.ctx.lr, 0x8001);
    }
}
#[test]
fn compiled_standalone_float_loads_reject_unsupported_data_without_register_write() {
    for (bits, fpscr) in [
        (0x7fc00000, 0),
        (1, 0),
        (0x7f800000, 0),
        (1.5_f32.to_bits(), 1),
    ] {
        let mut m = machine();
        m.ctx.fpr[0] = 123.0;
        m.ctx.fpscr = fpscr;
        m.memory.store_u32(GuestAddr(0x2000), bits).unwrap();
        assert_eq!(
            fixture::dispatch(&mut m, 0x1050),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(m.ctx.fpr[0], 123.0);
    }
    for value in [1.5_f32, -0.0_f32] {
        let mut m = machine();
        m.memory
            .store_u32(GuestAddr(0x2000), value.to_bits())
            .unwrap();
        fixture::dispatch(&mut m, 0x1050).unwrap();
        assert_eq!(m.ctx.fpr[0].to_bits(), f64::from(value).to_bits());
    }
}
#[test]
fn compiled_standalone_float_stores_reject_loss_and_modes_without_memory_write() {
    for (value, fpscr) in [
        (f64::NAN, 0),
        (f64::INFINITY, 0),
        (f64::from(f32::from_bits(1)), 0),
        (1.0 + 2_f64.powi(-30), 0),
        (1.5, 1),
    ] {
        let mut m = machine();
        m.ctx.fpr[0] = value;
        m.ctx.fpscr = fpscr;
        m.memory.store_u32(GuestAddr(0x2000), 0x12345678).unwrap();
        assert_eq!(
            fixture::dispatch(&mut m, 0x1060),
            Err(Fault::UnsupportedFloatingPoint)
        );
        assert_eq!(m.memory.load_u32(GuestAddr(0x2000)).unwrap(), 0x12345678);
    }
    for value in [1.5_f32, -0.0_f32] {
        let mut m = machine();
        m.ctx.fpr[0] = f64::from(value);
        fixture::dispatch(&mut m, 0x1060).unwrap();
        assert_eq!(
            m.memory.load_u32(GuestAddr(0x2000)).unwrap(),
            value.to_bits()
        );
    }
}
