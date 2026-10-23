use ppc_aot::{Function, emit};
use ppc_runtime::process::ProcessCoordinator;
use ppc_runtime::{Fault, GuestAddr, GuestMemory, Machine, RejectServices};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/process_threads.rs"));
}

fn machine() -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x200000;
    m.ctx.gpr[4] = 0x1000;
    m.ctx.gpr[5] = 41;
    m
}
fn process() -> ProcessCoordinator<RejectServices> {
    let mut memory = GuestMemory::default();
    memory.map(GuestAddr(0x1000), vec![0; 16]).unwrap();
    ProcessCoordinator::new(memory, RejectServices)
}

#[test]
fn original_native_loop_yields_without_unwinding_its_compiled_caller() {
    let p = process();
    let (send, recv) = mpsc::channel();
    let child = p.clone();
    let worker = thread::spawn(move || {
        let mut m = machine();
        {
            let mut lease = child.lease(&mut m).unwrap();
            lease
                .run(|m, s| {
                    s.set_quantum(1)?;
                    send.send(()).unwrap();
                    compiled::dispatch_with_services(m, 0x1d0020, s)
                })
                .unwrap();
        }
        assert_eq!(m.ctx.gpr[3], 123);
        assert_eq!(m.ctx.gpr[5], 42); // The original caller resumed after the loop.
        assert_eq!(m.ctx.lr, 0x200000);
        assert_eq!(m.calls, [0x1d0020, 0x1d0000]);
        assert!(m.memory.regions().next().is_none());
    });
    recv.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut m = machine();
    m.ctx.gpr[3] = 123;
    p.lease(&mut m)
        .unwrap()
        .run(|m, s| compiled::dispatch_with_services(m, 0x1d0040, s))
        .unwrap();
    worker.join().unwrap();
}

#[test]
fn cumulative_barrier_publishes_predecessor_writes_through_three_actual_threads() {
    let p = process();
    let (first, first_rx) = mpsc::channel();
    let (second, second_rx) = mpsc::channel();
    let a = p.clone();
    let writer = thread::spawn(move || {
        let mut m = machine();
        m.ctx.gpr[3] = 0x12345678;
        a.lease(&mut m)
            .unwrap()
            .run(|m, s| compiled::dispatch_with_services(m, 0x1d0040, s))
            .unwrap();
        first.send(()).unwrap();
    });
    let b = p.clone();
    let relay = thread::spawn(move || {
        first_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut m = machine();
        b.lease(&mut m)
            .unwrap()
            .run(|m, s| {
                assert_eq!(m.memory.load_u32(GuestAddr(0x1000))?, 0x12345678);
                m.ctx.gpr[3] = 0x87654321;
                m.ctx.gpr[4] = 0x1004;
                compiled::dispatch_with_services(m, 0x1d0040, s)
            })
            .unwrap();
        second.send(()).unwrap();
    });
    second_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut m = machine();
    p.lease(&mut m)
        .unwrap()
        .run(|m, s| {
            compiled::dispatch_with_services(m, 0x1d0050, s)?;
            assert_eq!(m.memory.load_u32(GuestAddr(0x1000))?, 0x12345678);
            assert_eq!(m.memory.load_u32(GuestAddr(0x1004))?, 0x87654321);
            Ok(())
        })
        .unwrap();
    writer.join().unwrap();
    relay.join().unwrap();
}

#[test]
fn barrier_requires_explicit_native_memory_ownership_and_exact_encoding() {
    let mut m = machine();
    m.exclusive_single_thread = true; // A flag alone does not supply ordering.
    let before = m.ctx.clone();
    assert_eq!(
        compiled::dispatch(&mut m, 0x1d0050),
        Err(Fault::NativeMemoryOrderingUnavailable { pc: 0x1d0050 })
    );
    assert_eq!(m.ctx.gpr, before.gpr);
    assert_eq!(m.ctx.cr, before.cr);
    assert_eq!(m.ctx.lr, before.lr);
    for word in [
        0x7c0004ac_u32,
        0x7c4004ac,
        0x7c2104ac,
        0x7c200cad,
        0x7c2004ad,
    ] {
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
