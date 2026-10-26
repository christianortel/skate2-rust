use ppc_aot::{EmitOptions, Function, emit_with_options};
use ppc_runtime::process::ProcessCoordinator;
use ppc_runtime::{Context, Fault, GuestAddr, GuestMemory, Machine, RejectServices};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[allow(unused_imports, unused_variables)]
mod compiled {
    include!(concat!(env!("OUT_DIR"), "/native_exchange64.rs"));
}
const CASES: [(u32, [usize; 5]); 3] = [
    (0x82401724, [7, 9, 11, 8, 13]),
    (0x827d1270, [10, 11, 30, 9, 13]),
    (0x82b37040, [5, 7, 30, 6, 13]),
];
const ADDRESS: GuestAddr = GuestAddr(0x1000);

fn machine(roles: [usize; 5], source: u64, so: u32) -> Machine {
    let mut m = Machine::default();
    m.ctx.lr = 0x70000000;
    m.ctx.ctr = 73;
    m.ctx.cr = 0x12345678;
    m.ctx.cr_unknown_mask = 0xf0f0f0f0;
    m.ctx.xer = 0x60000000 | so << 31;
    m.ctx.fpscr = 0x8207f000;
    m.ctx.fpscr_unknown_mask = 0x1f000;
    m.ctx.fpr_integer_mask = 0x55;
    for i in 0..32 {
        m.ctx.gpr[i] = 0xaabbccdd00000000 | i as u64;
    }
    m.ctx.gpr[roles[0]] = u64::from(ADDRESS.0);
    m.ctx.gpr[roles[2]] = source;
    m.ctx.gpr[roles[4]] = 0x55;
    m.invalidate_gpr(roles[1], 0x1110);
    m.invalidate_gpr(roles[3], 0x1114);
    m
}
fn memory(previous: u64) -> GuestMemory {
    let mut memory = GuestMemory::default();
    memory.map(ADDRESS, vec![0xa5; 16]).unwrap();
    memory.store_u64(ADDRESS, previous).unwrap();
    memory
}
fn direct(m: &mut Machine, pc: u32, r: [usize; 5]) -> Result<(), Fault> {
    m.reconstruct_atomic_exchange64(pc, r[0], r[1], r[2], r[3], r[4])
}
fn same_context(a: &Context, b: &Context) {
    assert_eq!(a.gpr, b.gpr);
    assert_eq!(a.fpr.map(f64::to_bits), b.fpr.map(f64::to_bits));
    assert_eq!(a.vr, b.vr);
    assert_eq!(
        (a.lr, a.ctr, a.cr, a.cr_unknown_mask, a.xer),
        (b.lr, b.ctr, b.cr, b.cr_unknown_mask, b.xer)
    );
    assert_eq!(
        (a.fpscr, a.fpscr_unknown_mask, a.fpr_integer_mask),
        (b.fpscr, b.fpscr_unknown_mask, b.fpr_integer_mask)
    );
}
fn assert_rejected_unchanged(m: &mut Machine, pc: u32, roles: [usize; 5]) {
    let ctx = m.ctx.clone();
    let origins: [_; 32] = std::array::from_fn(|i| m.gpr_unknown_origin(i));
    let bytes: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
    let budgets = (m.instruction_budget, m.native_block_budget);
    let receipts = (
        m.reconstructed_blocks.clone(),
        m.reconstructed_blocks64.clone(),
    );
    assert!(direct(m, pc, roles).is_err());
    same_context(&ctx, &m.ctx);
    assert_eq!(origins, std::array::from_fn(|i| m.gpr_unknown_origin(i)));
    assert_eq!(
        bytes,
        m.memory
            .regions()
            .map(|(a, b)| (a, b.to_vec()))
            .collect::<Vec<_>>()
    );
    assert_eq!(budgets, (m.instruction_budget, m.native_block_budget));
    assert_eq!(
        receipts,
        (
            m.reconstructed_blocks.clone(),
            m.reconstructed_blocks64.clone()
        )
    );
    assert_eq!(m.last_pc, Some(pc));
}

#[test]
fn compiled_three_forms_keep_all_bits_bytes_flags_taint_and_distinct_receipts() {
    for (pc, roles) in CASES {
        for (previous, desired) in [
            (0x0123456789abcdef, 0xfedcba9876543210),
            (0x11111111deadbeef, 0xeeeeeeeedeadbeef),
            (u64::MAX, 0),
            (0x8000000000000000, 0x8000000000000000),
        ] {
            for so in [0, 1] {
                let p = ProcessCoordinator::new(memory(previous), RejectServices);
                let mut m = machine(roles, desired, so);
                p.lease(&mut m)
                    .unwrap()
                    .run(|m, services| {
                        let mut expected = m.ctx.clone();
                        expected.gpr[roles[1]] = previous;
                        expected.cr = (2 | so) << 28 | 0x02345678;
                        expected.cr_unknown_mask = 0x00f0f0f0;
                        let budgets = (m.instruction_budget, m.native_block_budget);
                        compiled::dispatch_with_services(m, pc, services)?;
                        same_context(&expected, &m.ctx);
                        assert!(m.gpr_known(roles[1]));
                        assert_eq!(m.gpr_unknown_origin(roles[3]), Some(pc));
                        assert_eq!(m.memory.read::<8>(ADDRESS, 8)?, desired.to_be_bytes());
                        assert_eq!(m.memory.read::<8>(GuestAddr(0x1008), 8)?, [0xa5; 8]);
                        assert_eq!(
                            (
                                budgets.0 - m.instruction_budget,
                                budgets.1 - m.native_block_budget
                            ),
                            (1, 1)
                        );
                        assert!(m.reconstructed_blocks.is_empty());
                        let receipts = &m.reconstructed_blocks64;
                        assert_eq!(receipts.len(), 1);
                        let r = &receipts[0];
                        assert_eq!(
                            (r.pc, r.kind, r.address, r.previous, r.result, r.stored),
                            (
                                pc,
                                "exclusive_doubleword_exchange",
                                ADDRESS,
                                previous,
                                previous,
                                desired
                            )
                        );
                        Ok(())
                    })
                    .unwrap();
            }
        }
    }
}

#[test]
fn actual_lease_faults_reject_before_any_architectural_or_receipt_mutation() {
    let (pc, roles) = CASES[0];
    for mode in 0..10 {
        let mut mem = memory(0x0123456789abcdef);
        if mode == 7 || mode == 8 {
            mem = GuestMemory::default();
            mem.map(ADDRESS, vec![0x55; if mode == 7 { 7 } else { 4 }])
                .unwrap();
            if mode == 8 {
                mem.map(GuestAddr(0x1004), vec![0x66; 4]).unwrap();
            }
        }
        let p = ProcessCoordinator::new(mem, RejectServices);
        let mut m = machine(roles, 0xfedcba9876543210, 1);
        p.lease(&mut m)
            .unwrap()
            .run(|m, _| {
                match mode {
                    0 => m.exclusive_single_thread = false,
                    1 => m.native_block_budget = 0,
                    2 => m.invalidate_gpr(roles[0], 0x2220),
                    3 => m.invalidate_gpr(roles[2], 0x2224),
                    4 => m.invalidate_gpr(roles[4], 0x2228),
                    5 => m.ctx.gpr[roles[0]] = 0x1001,
                    6 => m.ctx.gpr[roles[0]] = 0x2000,
                    9 => m.ctx.gpr[roles[0]] = 0xfffffffc,
                    _ => (),
                }
                assert_rejected_unchanged(m, pc, roles);
                Ok(())
            })
            .unwrap();
    }
    let p = ProcessCoordinator::new(memory(7), RejectServices);
    let mut m = machine(roles, 8, 0);
    p.lease(&mut m)
        .unwrap()
        .run(|m, _| {
            for a in 0..5 {
                for b in a + 1..5 {
                    let mut alias = roles;
                    alias[a] = alias[b];
                    assert_rejected_unchanged(m, pc, alias);
                }
                let mut outside = roles;
                outside[a] = usize::MAX;
                assert_rejected_unchanged(m, pc, outside);
            }
            let mut wrong_disable = roles;
            wrong_disable[4] = 12;
            assert_rejected_unchanged(m, pc, wrong_disable);
            Ok(())
        })
        .unwrap();
}

#[test]
fn boolean_clones_wrong_thread_and_released_proofs_cannot_authorize_exchange() {
    let (pc, roles) = CASES[0];
    let mut spoof = machine(roles, 9, 0);
    spoof.exclusive_single_thread = true;
    spoof.memory = memory(7);
    assert_rejected_unchanged(&mut spoof, pc, roles);
    let p = ProcessCoordinator::new(memory(7), RejectServices);
    let mut m = machine(roles, 9, 0);
    p.lease(&mut m)
        .unwrap()
        .run(|m, services| {
            let mut copied = machine(roles, 10, 0);
            copied.exclusive_single_thread = true;
            copied.memory = m.memory.clone();
            assert_rejected_unchanged(&mut copied, pc, roles);
            let original = std::mem::take(&mut m.memory);
            m.memory = thread::spawn(move || {
                let mut moved = machine(roles, 11, 0);
                moved.exclusive_single_thread = true;
                moved.memory = original;
                assert_rejected_unchanged(&mut moved, pc, roles);
                moved.memory
            })
            .join()
            .unwrap();
            // Same original allocation, actual owning thread: proof still works.
            direct(m, pc, roles)?;
            let original = std::mem::take(&mut m.memory);
            let stale = services.with_released(m, || {
                let mut escaped = machine(roles, 12, 0);
                escaped.exclusive_single_thread = true;
                escaped.memory = original;
                // Release revokes the guard even though its RAM escaped via a move.
                assert_rejected_unchanged(&mut escaped, pc, roles);
                Ok(escaped.memory)
            })?;
            m.memory = stale;
            assert_rejected_unchanged(m, pc, roles);
            // Publish that RAM through the coordinator and get a fresh live proof.
            services.yield_now(m)?;
            direct(m, pc, roles)?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn two_actual_threads_exchange_the_same_ram_across_release_and_reacquire() {
    let (pc, roles) = CASES[2];
    let initial = 0x0123456789abcdef;
    let first = 0xfedcba9876543210;
    let second = 0x1111111189abcdef;
    let final_value = 0xeeeeeeee76543210;
    let p = ProcessCoordinator::new(memory(initial), RejectServices);
    let (attempt, attempt_rx) = mpsc::channel();
    let (done, done_rx) = mpsc::channel();
    let child = p.clone();
    let mut m = machine(roles, first, 0);
    let worker;
    {
        let mut lease = p.lease(&mut m).unwrap();
        worker = thread::spawn(move || {
            let mut other = machine(roles, second, 1);
            attempt.send(()).unwrap();
            child
                .lease(&mut other)
                .unwrap()
                .run(|m, s| {
                    compiled::dispatch_with_services(m, pc, s)?;
                    assert_eq!(m.reconstructed_blocks64[0].previous, first);
                    Ok(())
                })
                .unwrap();
            done.send(other.reconstructed_blocks64[0].clone()).unwrap();
        });
        lease
            .run(|m, s| {
                compiled::dispatch_with_services(m, pc, s)?;
                attempt_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                let child_receipt = s.with_released(m, || {
                    Ok(done_rx.recv_timeout(Duration::from_secs(5)).unwrap())
                })?;
                assert_eq!(
                    (child_receipt.previous, child_receipt.stored),
                    (first, second)
                );
                assert_eq!(m.memory.load_u64(ADDRESS)?, second);
                m.ctx.gpr[roles[2]] = final_value;
                compiled::dispatch_with_services(m, pc, s)?;
                assert_eq!(
                    m.reconstructed_blocks64
                        .iter()
                        .map(|r| r.previous)
                        .collect::<Vec<_>>(),
                    [initial, second]
                );
                assert_eq!(m.memory.load_u64(ADDRESS)?, final_value);
                Ok(())
            })
            .unwrap();
    }
    worker.join().unwrap();
}

fn words(r: [usize; 5]) -> Vec<u32> {
    let [a, old, source, saved, disable] = r.map(|x| x as u32);
    vec![
        0x7c0000a6 | saved << 21,
        0x7c010164 | disable << 21,
        0x7c0000a8 | old << 21 | a << 11,
        0x7c0001ad | source << 21 | a << 11,
        0x7c010164 | saved << 21,
        0x4082ffec,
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
fn recognition_is_opt_in_exact_and_cannot_split_or_alias_the_six_words() {
    let options = EmitOptions {
        allow_untranslated_edges: true,
        native_exchange64_blocks: &[0x1000],
        ..Default::default()
    };
    for (_, roles) in CASES {
        let valid = words(roles);
        assert!(
            emit(&valid, &options)
                .unwrap()
                .contains("m.reconstruct_atomic_exchange64(0x00001000,")
        );
        assert!(emit(&valid, &EmitOptions::default()).is_err());
        assert!(
            emit(
                &valid,
                &EmitOptions {
                    native_exchange64_blocks: &[],
                    native_exchange_blocks: &[0x1000],
                    ..options
                }
            )
            .is_err()
        );
        assert!(emit(&valid[..5], &options).is_err());
        for i in 0..6 {
            for bit in 0..32 {
                // Old and source roles each occur once and can legitimately
                // vary while distinct. Canonical fields and other bits pin.
                if (i == 2 || i == 3) && (21..26).contains(&bit) {
                    continue;
                }
                let mut changed = valid.clone();
                changed[i] ^= 1 << bit;
                assert!(emit(&changed, &options).is_err(), "word{i} bit{bit}");
            }
        }
        for a in 0..5 {
            for b in a + 1..5 {
                let mut alias = roles;
                alias[a] = alias[b];
                assert!(emit(&words(alias), &options).is_err());
            }
        }
        for bad in [
            EmitOptions {
                native_exchange64_blocks: &[0x1000, 0x1000],
                ..options
            },
            EmitOptions {
                excluded_ranges: &[(0x1004, 0x1008)],
                ..options
            },
            EmitOptions {
                external_targets: &[0x1014],
                ..options
            },
        ] {
            assert!(emit(&valid, &bad).is_err());
        }
        let split = [vec![0x4800000c], valid.clone()].concat();
        assert!(
            emit(
                &split,
                &EmitOptions {
                    native_exchange64_blocks: &[0x1004],
                    ..options
                }
            )
            .unwrap_err()
            .contains("direct edge")
        );
        let split = [vec![0x4e800420], valid].concat();
        assert!(
            emit(
                &split,
                &EmitOptions {
                    native_exchange64_blocks: &[0x1004],
                    local_indirect_edges: &[(0x1000, 0x1008)],
                    ..options
                }
            )
            .is_err()
        );
    }
    // Outside explicit patterns, both 64-bit reservation instructions remain strict.
    for word in [0x7d2038a8, 0x7d6039ad] {
        assert!(emit(&[word, 0x4e800020], &EmitOptions::default()).is_err());
    }
}
