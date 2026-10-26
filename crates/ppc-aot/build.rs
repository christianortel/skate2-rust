// Generate synthetic regression fixtures on the build host. Test execution on
// Linux/Android never invokes a compiler, emulator, or subprocess.
#[path = "src/lib.rs"]
#[allow(dead_code)]
mod emitter;
fn x_form(d: u32, a: u32, b: u32, xo: u32, record: bool) -> u32 {
    (31 << 26) | (d << 21) | (a << 16) | (b << 11) | (xo << 1) | u32::from(record)
}
fn write_native_exchange64_fixtures() {
    // Exactly the three observed forms, isolated from surrounding game work.
    let cases = [
        (0x82401724, [7, 9, 11, 8, 13]),
        (0x827d1270, [10, 11, 30, 9, 13]),
        (0x82b37040, [5, 7, 30, 6, 13]),
    ];
    let base = cases[0].0;
    let mut image = vec![0; (cases[2].0 - base + 28) as usize];
    let mut functions = Vec::new();
    for (pc, [a, old, source, saved, disable]) in cases {
        let words: [u32; 7] = [
            0x7c0000a6 | saved << 21,
            0x7c010164 | disable << 21,
            0x7c0000a8 | old << 21 | a << 11,
            0x7c0001ad | source << 21 | a << 11,
            0x7c010164 | saved << 21,
            0x4082ffec,
            0x4e800020,
        ];
        for (index, word) in words.into_iter().enumerate() {
            let offset = (pc - base) as usize + index * 4;
            image[offset..offset + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address: pc,
            instructions: 7,
        });
    }
    let source = emitter::emit_with_options(
        &image,
        base,
        &functions,
        &emitter::EmitOptions {
            allow_untranslated_edges: true,
            native_exchange64_blocks: &cases.map(|(pc, _)| pc),
            ..Default::default()
        },
    )
    .expect("three exact doubleword exchange fixtures translate");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("native_exchange64.rs"), source)
        .expect("write doubleword exchange fixtures");
}
fn rotate(op: u32, source: u32, target: u32, shift: u32, begin: u32, end: u32) -> u32 {
    (op << 26) | (source << 21) | (target << 16) | (shift << 11) | (begin << 6) | (end << 1)
}
fn rotate_doubleword(source: u32, target: u32, shift: u32, end: u32) -> u32 {
    (30 << 26)
        | (source << 21)
        | (target << 16)
        | ((shift & 31) << 11)
        | ((end & 31) << 6)
        | (end & 32)
        | 4
        | ((shift & 32) >> 4)
}
fn vector_memory(register: u32, a: u32, b: u32, store: bool) -> u32 {
    (4 << 26)
        | ((register & 31) << 21)
        | (a << 16)
        | (b << 11)
        | ((register >> 5) << 2)
        | if store { 0x1c3 } else { 0xc3 }
}
fn vector_left(register: u32, a: u32, b: u32) -> u32 {
    (4 << 26) | ((register & 31) << 21) | (a << 16) | (b << 11) | ((register >> 5) << 2) | 0x403
}
fn vector_splat(destination: u32, source: u32, lane: u32) -> u32 {
    (6 << 26)
        | ((destination & 31) << 21)
        | (lane << 16)
        | ((source & 31) << 11)
        | ((destination >> 5) << 2)
        | (source >> 5)
        | 0x730
}
fn rotate_insert(source: u32, target: u32, shift: u32, begin: u32) -> u32 {
    (30 << 26)
        | (source << 21)
        | (target << 16)
        | ((shift & 31) << 11)
        | ((begin & 31) << 6)
        | (begin & 32)
        | 12
        | ((shift & 32) >> 4)
}
fn main() {
    write_native_exchange64_fixtures();
    write_xoris_fixtures();
    write_count_leading_doubleword_fixtures();
    write_scalar_frontier_fixtures();
    write_gamma_scalar_fixtures();
    write_indexed_single_memory_fixtures();
    write_indexed_halfword_load_fixtures();
    write_indexed_word_load_fixtures();
    write_signed_high_doubleword_fixtures();
    write_ds_word_algebraic_fixtures();
    write_formatter_integer_fixtures();
    write_packed_word_store_fixture();
    write_vector_byte_splat_fixtures();
    write_add_record_fixtures();
    write_word_record_fixtures();
    write_floating_fused_fixtures();
    write_floating_move_fixtures();
    println!("cargo:rerun-if-changed=src/lib.rs");
    println!("cargo:rerun-if-changed=src/control.rs");
    println!("cargo:rerun-if-changed=src/effects.rs");
    println!("cargo:rerun-if-changed=src/native_block.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let programs: &[(u32, &[u32])] = &[
        (0x1000, &[0x7c6803a6, 0x4e800020]), // mtlr r3; blr
        (0x1010, &[0x48000011, 0x4e800020]), // bl 1020; blr without LR restore
        (0x1020, &[0x4e800020]),
        (0x1030, &[0x7c6803a6, 0x4bffffec]), // changed LR then direct tail call
        (0x1040, &[0x7c6803a6, 0x4e800420]), // changed LR then indirect tail call
        (0x1050, &[0xc0030000, 0x4e800020]), // lfs f0,0(r3); blr
        (0x1060, &[0xd0030000, 0x4e800020]), // stfs f0,0(r3); blr
        (0x1070, &[0x7d8802a6, 0x4bffffad, 0x7d8803a6, 0x4e800020]), // preserved LR
        (0x1080, &[0xec011024, 0x4e800020]), // fdivs f0,f1,f2; blr
        (0x1090, &[0xec01102a, 0x4e800020]), // fadds f0,f1,f2; blr
        (
            0x10a0,
            &[0xc0230000, 0xc0430004, 0xec011024, 0xd0030008, 0x4e800020],
        ), // loads, divide, store: an inexact result must survive status-preserving memory operations
        (
            0x1100,
            &[
                0x2f03ffff, 0x419a000c, 0x38800001, 0x48000008, 0x38800002, 0x4e800020,
            ],
        ),
        (0x1120, &[0x2b83ffff, 0x4e800020]), // cmplwi cr7,r3,65535
        (
            0x1140,
            &[0x38800000, 0x7c6903a6, 0x38840001, 0x4200fffc, 0x4e800020],
        ),
        (
            0x1160,
            &[
                0xf8830000, 0xe8a30000, 0x88c30000, 0x98c30007, 0x7ca72b78, 0x60e71234, 0x68e8ffff,
                0x7d090034, 0x552adffe, 0x4e800020,
            ],
        ),
        (0x11a0, &[0x7d8802a6, 0x4800005d, 0x7d8803a6, 0x4e800020]), // host call1200,restoredLR
        (
            0x11c0,
            &[
                0x38800000, 0x38a00006, 0x7ca903a6, 0x38840001, 0x2c040003, 0x4182000c, 0x4200fff4,
                0x38c00063, 0x4e800020,
            ],
        ),
    ];
    let mut image = vec![0; 0x200];
    let mut functions = Vec::new();
    for &(address, words) in programs {
        let start = (address - 0x1000) as usize;
        for (index, word) in words.iter().enumerate() {
            image[start + index * 4..start + index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address,
            instructions: words.len(),
        });
    }
    let source = emitter::emit_with_options(
        &image,
        0x1000,
        &functions,
        &emitter::EmitOptions {
            external_targets: &[0x1200],
            excluded_ranges: &[],
            allow_untranslated_edges: false,
            fault_unsupported_instructions: false,
            native_atomic_blocks: &[],
            native_exchange_blocks: &[],
            native_exchange64_blocks: &[],
            native_add_blocks: &[],
            native_compare_exchange_blocks: &[],
            native_decrement_blocks: &[],
            local_indirect_edges: &[],
            word_record_adds: &[],
        },
    )
    .expect("synthetic test instructions must translate");
    let out =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    std::fs::write(out.join("synthetic_aot.rs"), source).expect("write synthetic AOT fixture");
    let bounded: &[(u32, &[u32])] = &[
        (0x17d0, &[rotate_doubleword(3, 3, 32, 63), 0x4e800020]),
        (0x17e0, &[rotate_doubleword(3, 4, 0, 0), 0x4e800020]),
        (0x17f0, &[rotate_doubleword(3, 4, 63, 31), 0x4e800020]),
        (0x17c0, &[rotate(20, 4, 4, 8, 16, 23), 0x4e800020]),
        (0x16a0, &[x_form(5, 3, 4, 459, false), 0x4e800020]),
        (0x16b0, &[x_form(5, 3, 4, 235, true), 0x4e800020]),
        (0x1640, &[x_form(5, 3, 4, 235, false), 0x4e800020]),
        (0x1650, &[x_form(3, 3, 4, 235, false), 0x4e800020]),
        (
            0x16c0,
            &[(3 << 26) | (6 << 21) | (3 << 16), 0x38800007, 0x4e800020],
        ),
        (0x16d0, &[x_form(3, 5, 4, 444, true), 0x4e800020]),
        (0x16e0, &[x_form(5, 3, 4, 40, true), 0x4e800020]),
        (
            0x16f0,
            &[
                x_form(3, 5, 4, 316, false),
                x_form(3, 6, 4, 60, false),
                0x4e800020,
            ],
        ),
        (0x1700, &[rotate(20, 3, 4, 0, 28, 26), 0x4e800020]),
        (0x1710, &[rotate(20, 3, 4, 8, 16, 23), 0x4e800020]),
        (0x1720, &[rotate(21, 3, 4, 0, 28, 26), 0x4e800020]),
        (
            0x1730,
            &[(28 << 26) | (3 << 21) | (4 << 16) | 255, 0x4e800020],
        ),
        (
            0x1740,
            &[0x7c6903a6, 0x38800000, 0x38840001, 0x4320fffc, 0x4e800020],
        ),
        (
            0x1760,
            &[0x7c6903a6, 0x38800001, 0x43400008, 0x38800002, 0x4e800020],
        ),
        (0x1780, &[0x7c6903a6, 0x4f400020, 0x38800007, 0x4e800020]),
        (
            0x17a0,
            &[
                0x7c6903a6, 0x38800000, 0x38840001, 0x2c040002, 0x4002fff8, 0x4e800020,
            ],
        ),
        (0x1680, &[0x7c640775, 0x4e800020]),
        (0x1660, &[0x7c652030, 0x7cc7402e, 0x4e800020]),
        (0x1600, &[0x7d8802a6, 0x9181fff8, 0x48000029, 0x48000014]),
        (0x1620, &[0x8181fff8, 0x7d8803a6, 0x4e800020]),
        (0x1630, &[0x4e800020]),
        (
            0x15d0,
            &[0x7c642670, 0x7ca40195, 0xa0c70000, 0x7cc7412e, 0x4e800020],
        ),
        (0x15c0, &[0x3483ffff, 0x7c851838, 0xb0a60000, 0x4e800020]),
        (
            0x1400,
            &[
                0x38600000, 0x38800002, 0x48000008, 0x38630001, 0x3884ffff, 0x2c040000, 0x4082fff4,
                0x4e800020,
            ],
        ),
        (
            0x1500,
            &[
                0x38600007, 0x4800000c, 0xffffffff, 0xffffffff, 0x38630001, 0x4e800020,
            ],
        ),
        (
            0x1520,
            &[0x48000008, 0x60000000, 0xffffffff, 0xffffffff, 0x4e800020],
        ),
        (0x1540, &[0x38600009, 0xffffffff, 0x4e800020]),
        (0x1580, &[0x20830008, 0x5485003f, 0x4e800020]), // subfic4,3,8;rlwinm.5,4,0,0,31
        (0x15a0, &[0xe8a30009, 0xf8a40009, 0x4e800020]), // ldu5,8(3);stdu5,8(4)
        (0x15b0, &[0x2c032000, 0x4dc20020, 0x3880002a, 0x4e800020]), // cmpwi/beqlr- bothpaths
    ];
    let mut image = vec![0; 0x400];
    let functions: Vec<_> = bounded
        .iter()
        .map(|&(address, words)| {
            let start = (address - 0x1400) as usize;
            for (i, w) in words.iter().enumerate() {
                image[start + i * 4..start + i * 4 + 4].copy_from_slice(&w.to_be_bytes());
            }
            emitter::Function {
                address,
                instructions: words.len(),
            }
        })
        .collect();
    let source = emitter::emit_with_options(
        &image,
        0x1400,
        &functions,
        &emitter::EmitOptions {
            external_targets: &[],
            excluded_ranges: &[(0x1508, 0x1510), (0x1528, 0x1530), (0x1544, 0x1548)],
            allow_untranslated_edges: true,
            fault_unsupported_instructions: false,
            native_atomic_blocks: &[],
            native_exchange_blocks: &[],
            native_exchange64_blocks: &[],
            native_add_blocks: &[],
            native_compare_exchange_blocks: &[],
            native_decrement_blocks: &[],
            local_indirect_edges: &[],
            word_record_adds: &[],
        },
    )
    .expect("bounded synthetic control flow must translate");
    std::fs::write(out.join("bounded_aot.rs"), source).expect("write bounded AOT fixture");
    let atomic = [
        x_form(7, 0, 0, 83, false),   // mfmsr r7
        x_form(13, 1, 0, 178, false), // mtmsrd r13,1
        x_form(6, 0, 5, 20, false),   // lwarx r6,0,r5
        (14 << 26) | (6 << 21) | (6 << 16) | 1,
        x_form(6, 0, 5, 150, true), // stwcx. r6,0,r5
        x_form(7, 1, 0, 178, false),
        0x4082ffe8,
    ];
    let mut image = vec![0; 0x2c0];
    let mut functions = Vec::new();
    for (address, tail) in [
        (0x2000, vec![x_form(6, 8, 6, 444, false), 0x4e800020]),
        (
            0x2040,
            vec![(14 << 26) | (8 << 21) | (7 << 16) | 1, 0x4e800020],
        ),
        (
            0x2080,
            vec![
                (14 << 26) | (7 << 21) | 42,
                (14 << 26) | (8 << 21) | (7 << 16) | 1,
                0x4e800020,
            ],
        ),
    ] {
        let words: Vec<_> = atomic.iter().copied().chain(tail).collect();
        for (i, word) in words.iter().enumerate() {
            let offset = (address - 0x2000) as usize + i * 4;
            image[offset..offset + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address,
            instructions: words.len(),
        });
    }
    image[0xc0..0xc4].copy_from_slice(&0xe8830009_u32.to_be_bytes()); // ldu r4,8(r3)
    image[0xc4..0xc8].copy_from_slice(&0x4e800020_u32.to_be_bytes());
    functions.push(emitter::Function {
        address: 0x20c0,
        instructions: 2,
    });
    for (offset, word) in [
        (0xd0, x_form(4, 3, 0, 104, false)),
        (0xd4, 0x4e800020),
        (0xe0, x_form(4, 3, 0, 104, true)),
        (0xe4, 0x4e800020),
    ] {
        image[offset..offset + 4].copy_from_slice(&word.to_be_bytes());
    }
    for address in [0x20d0, 0x20e0] {
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
    }
    let loop_words: Vec<_> = [0x38800002, 0x7c8903a6]
        .into_iter()
        .chain(atomic)
        .chain([0x4200ffe4, 0x4e800020])
        .collect();
    for (i, word) in loop_words.iter().enumerate() {
        image[0x200 + i * 4..0x204 + i * 4].copy_from_slice(&word.to_be_bytes());
    }
    functions.push(emitter::Function {
        address: 0x2200,
        instructions: loop_words.len(),
    });
    for (address, result) in [(0x2240, 6), (0x2280, 0)] {
        let words = [
            x_form(7, 0, 0, 83, false),
            x_form(13, 1, 0, 178, false),
            x_form(result, 0, 5, 20, false),
            x_form(4, 0, 5, 150, true),
            x_form(7, 1, 0, 178, false),
            0x4082ffec,
            0x4e800020,
        ];
        for (i, word) in words.iter().enumerate() {
            let start = (address - 0x2000) as usize + i * 4;
            image[start..start + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address,
            instructions: words.len(),
        });
    }
    let source = emitter::emit_with_options(
        &image,
        0x2000,
        &functions,
        &emitter::EmitOptions {
            allow_untranslated_edges: true,
            native_atomic_blocks: &[0x2000, 0x2040, 0x2080, 0x2208],
            native_exchange_blocks: &[0x2240, 0x2280],
            ..emitter::EmitOptions::default()
        },
    )
    .expect("verified synthetic native blocks must translate");
    std::fs::write(out.join("native_blocks.rs"), source).expect("write native block fixture");

    // Independent operand expectations for every accepted GPR-producing or
    // GPR-consuming opcode family, including zero-base effective addresses.
    let rd = 1 << 9;
    let ra = 1 << 5;
    let rb = 1 << 7;
    let d_form = |op: u32, d: u32, a: u32| (op << 26) | (d << 21) | (a << 16);
    let mut guards = Vec::<(u32, u32)>::new();
    for op in [3, 10, 11] {
        guards.push((d_form(op, 0, 5), ra));
    }
    for op in [8, 12, 13, 14, 15] {
        guards.push((d_form(op, 9, 5), ra));
    }
    guards.push((rotate(20, 9, 5, 1, 8, 20), rd | ra));
    guards.push((rotate(21, 9, 5, 1, 8, 20), rd));
    for op in [24, 25, 26, 28] {
        guards.push((d_form(op, 9, 5) | 1, rd));
    }
    guards.push((rotate_doubleword(9, 5, 32, 63), rd));
    guards.push((rotate_insert(9, 5, 32, 0), rd | ra));
    for op in [32, 34, 35, 40, 48, 52] {
        guards.push((d_form(op, 9, 5), ra));
    }
    for op in [36, 37, 38, 39, 44] {
        guards.push((d_form(op, 9, 5), ra | rd));
    }
    for low in [0, 1] {
        guards.push((d_form(58, 9, 5) | low, ra));
        guards.push((d_form(62, 9, 5) | low, ra | rd));
    }
    for xo in [233, 235, 459, 266, 40] {
        guards.push((x_form(9, 5, 7, xo, false), ra | rb));
    }
    for xo in [954, 986, 26] {
        guards.push((x_form(9, 5, 0, xo, false), rd));
    }
    guards.push((x_form(9, 5, 7, 824, false), rd));
    guards.push((x_form(9, 5, 7, 23, false), ra | rb));
    for xo in [24, 28, 60, 316, 444] {
        guards.push((x_form(9, 5, 7, xo, false), rd | rb));
    }
    guards.push((x_form(9, 5, 0, 202, false), ra));
    guards.push((x_form(9, 5, 0, 104, false), ra));
    guards.push((x_form(9, 5, 7, 151, false), rd | ra | rb));
    for xo in [278, 246, 6] {
        guards.push((x_form(0, 5, 7, xo, false), ra | rb));
    }
    for xo in [0, 32] {
        guards.push((x_form(0, 5, 7, xo, false), ra | rb));
    }
    for spr in [8, 9] {
        guards.push((x_form(9, spr, 0, 467, false), rd));
    }
    for store in [false, true] {
        guards.push((vector_memory(9, 5, 7, store), ra | rb));
        guards.push((vector_memory(63, 0, 7, store), rb));
        guards.push((vector_memory(127, 5, 0, store), ra | 1));
    }
    guards.push((vector_left(127, 5, 7), ra | rb));
    guards.push((vector_left(63, 0, 7), rb));
    guards.push((vector_left(95, 5, 0), ra | 1));
    // RA=0 ignores r0; RB=0 is an actual register input.
    guards.push((x_form(9, 0, 7, 23, false), rb));
    guards.push((x_form(9, 5, 0, 23, false), ra | 1));
    guards.push((d_form(32, 9, 0), 0));
    let mut image = vec![0; guards.len() * 16];
    let mut functions = Vec::new();
    let mut expectations = String::from("pub const GUARDS:&[(u32,u32)] = &[\n");
    for (i, (word, reads)) in guards.iter().enumerate() {
        let address = 0x3000 + i as u32 * 16;
        image[i * 16..i * 16 + 4].copy_from_slice(&word.to_be_bytes());
        image[i * 16 + 4..i * 16 + 8].copy_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        expectations.push_str(&format!("(0x{address:x},0x{reads:x}),\n"));
    }
    expectations.push_str("];\n");
    let mut source =
        emitter::emit(&image, 0x3000, &functions).expect("operand guard fixtures must translate");
    source.push_str(&expectations);
    std::fs::write(out.join("guard_aot.rs"), source).expect("write operand guard fixture");

    // All seven vector register bits, separately inspectable loads and stores.
    let mut programs: Vec<(u32, u32)> = (0..128)
        .flat_map(|v| {
            [
                (0x4000 + v * 16, vector_memory(v, 5, 7, false)),
                (0x5000 + v * 16, vector_memory(v, 5, 7, true)),
            ]
        })
        .collect();
    programs.extend([
        (0x4800, vector_memory(127, 0, 7, false)),
        (0x4810, vector_memory(63, 5, 0, false)),
        (0x4820, vector_memory(95, 0, 0, false)),
    ]);
    let mut image = vec![0; 0x1800];
    let mut functions = Vec::new();
    for (address, word) in programs {
        let offset = (address - 0x4000) as usize;
        image[offset..offset + 4].copy_from_slice(&word.to_be_bytes());
        image[offset + 4..offset + 8].copy_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
    }
    let source = emitter::emit(&image, 0x4000, &functions)
        .expect("strict vector memory fixtures must translate");
    std::fs::write(out.join("vector_memory.rs"), source).expect("write vector memory fixture");

    let mut programs = Vec::new();
    for register in 0..128 {
        programs.push((0x6000 + register * 16, vector_left(register, 5, 7)));
        for lane in 0..4 {
            programs.push((
                0x7000 + (register * 4 + lane) * 16,
                vector_splat(register, (register * 37 + 11) & 127, lane),
            ));
            programs.push((
                0x9000 + (register * 4 + lane) * 16,
                vector_splat(register, register, lane),
            ));
        }
    }
    programs.extend([
        (0x6800, vector_left(127, 0, 7)),
        (0x6810, vector_left(63, 5, 0)),
        (0x6820, vector_left(95, 0, 0)),
    ]);
    let mut image = vec![0; 0x5000];
    let functions: Vec<_> = programs
        .into_iter()
        .map(|(address, word)| {
            let start = (address - 0x6000) as usize;
            image[start..start + 4].copy_from_slice(&word.to_be_bytes());
            image[start + 4..start + 8].copy_from_slice(&0x4e800020_u32.to_be_bytes());
            emitter::Function {
                address,
                instructions: 2,
            }
        })
        .collect();
    let source = emitter::emit(&image, 0x6000, &functions)
        .expect("vector left/splat fixtures must translate");
    std::fs::write(out.join("vector_left_splat.rs"), source)
        .expect("write vector left/splat fixture");

    let mut programs = Vec::new();
    let mut cases = String::from("pub const ROTATE_INSERT_CASES:&[(u32,u32,u32,bool)] = &[\n");
    for shift in [0, 1, 7, 31, 32, 33, 63] {
        for begin in [0, 1, 7, 31, 32, 33, 63] {
            for alias in [false, true] {
                let address = 0xc000 + programs.len() as u32 * 16;
                programs.push((
                    address,
                    rotate_insert(3, if alias { 3 } else { 4 }, shift, begin),
                ));
                cases.push_str(&format!("(0x{address:x},{shift},{begin},{alias}),\n"));
            }
        }
    }
    cases.push_str("];\n");
    programs.extend([
        (0xd000, x_form(5, 3, 4, 233, false)),
        (0xd010, x_form(3, 3, 4, 233, false)),
        (0xd020, x_form(3, 4, 0, 986, false)),
        (0xd030, x_form(3, 3, 0, 986, false)),
    ]);
    let mut image = vec![0; 0x1040];
    let functions: Vec<_> = programs
        .into_iter()
        .map(|(address, word)| {
            let start = (address - 0xc000) as usize;
            image[start..start + 4].copy_from_slice(&word.to_be_bytes());
            image[start + 4..start + 8].copy_from_slice(&0x4e800020_u32.to_be_bytes());
            emitter::Function {
                address,
                instructions: 2,
            }
        })
        .collect();
    let mut source =
        emitter::emit(&image, 0xc000, &functions).expect("wide integer fixtures must translate");
    source.push_str(&cases);
    std::fs::write(out.join("wide_integer.rs"), source).expect("write wide integer fixture");

    // Every immediate/register combination executes compiled native statements.
    let mut programs = Vec::new();
    for destination in 0..128 {
        for immediate in 0..32 {
            let word = (6 << 26)
                | ((destination & 31) << 21)
                | (immediate << 16)
                | ((destination >> 5) << 2)
                | 0x770;
            programs.push((0x10000 + (destination * 32 + immediate) * 16, word));
        }
    }
    programs.extend([
        (0x20000, x_form(3, 5, 7, 87, false)),
        (0x20010, x_form(5, 5, 7, 87, false)),
        (0x20020, x_form(7, 5, 7, 87, false)),
        (0x20030, x_form(3, 0, 7, 87, false)),
        (0x20040, x_form(3, 5, 0, 87, false)),
        (0x20050, x_form(0, 0, 0, 87, false)),
        (0x20060, x_form(3, 4, 0, 954, false)),
        (0x20070, x_form(3, 3, 0, 954, false)),
        (0x20080, x_form(3, 5, 7, 215, false)),
        (0x20090, x_form(5, 5, 7, 215, false)),
        (0x200a0, x_form(7, 5, 7, 215, false)),
        (0x200b0, x_form(3, 0, 7, 215, false)),
        (0x200c0, x_form(3, 5, 0, 215, false)),
        (0x200d0, x_form(0, 0, 0, 215, false)),
    ]);
    let mut image = vec![0; 0x100e0];
    let functions: Vec<_> = programs
        .into_iter()
        .map(|(address, word)| {
            let start = (address - 0x10000) as usize;
            image[start..start + 4].copy_from_slice(&word.to_be_bytes());
            image[start + 4..start + 8].copy_from_slice(&0x4e800020_u32.to_be_bytes());
            emitter::Function {
                address,
                instructions: 2,
            }
        })
        .collect();
    let source = emitter::emit(&image, 0x10000, &functions)
        .expect("immediate vector/indexed byte fixtures must translate");
    std::fs::write(out.join("vector_immediate_byte.rs"), source)
        .expect("write immediate vector/indexed byte fixture");

    let mut programs: Vec<(u32, u32)> = Vec::new();
    for register in 0..32 {
        programs.push((
            0x30000 + register * 16,
            (50 << 26) | (register << 21) | (3 << 16),
        ));
        programs.push((
            0x30200 + register * 16,
            (54 << 26) | (register << 21) | (3 << 16),
        ));
    }
    programs.extend([
        (0x30400, (50 << 26) | (31 << 21) | 0xfff8),
        (0x30410, (54 << 26) | (31 << 21) | 0xfff8),
        (0x30420, (50 << 26) | (30 << 21) | (3 << 16) | 0xfff8),
        (0x30430, (54 << 26) | (30 << 21) | (3 << 16) | 0xfff8),
    ]);
    let mut image = vec![0; 0x440];
    let functions: Vec<_> = programs
        .into_iter()
        .map(|(address, word)| {
            let start = (address - 0x30000) as usize;
            image[start..start + 4].copy_from_slice(&word.to_be_bytes());
            image[start + 4..start + 8].copy_from_slice(&0x4e800020_u32.to_be_bytes());
            emitter::Function {
                address,
                instructions: 2,
            }
        })
        .collect();
    let source = emitter::emit(&image, 0x30000, &functions)
        .expect("raw floating double memory fixtures must translate");
    std::fs::write(out.join("floating_double_memory.rs"), source)
        .expect("write raw floating double memory fixture");

    // Local indirect edges preserve the actual table load and CTR state. The
    // intervening helper changes LR, so treating this BCTR as a return is wrong.
    let programs: &[(u32, &[u32])] = &[
        (
            0x40000,
            &[
                0x7d8802a6, 0x480000fd, 0x80030000, 0x7c0903a6, 0x4e800420,
                0xdeadbeef, // explicitly excluded data; never decoded
                0x38800011, 0x4800000c, 0x38800022, 0x48000004, 0x7d8803a6, 0x4e800020,
            ],
        ),
        (0x40100, &[0x4e800020]),
        (0x40200, &[0x4e800420, 0x38800001, 0x4e800020]),
        (
            0x40300,
            &[
                0x38800000, 0x7ca903a6, 0x38840001, 0x7f041840, 0x419a0008, 0x4e800420, 0x4e800020,
            ],
        ),
    ];
    let mut image = vec![0; 0x320];
    let functions: Vec<_> = programs
        .iter()
        .map(|&(address, words)| {
            let offset = (address - 0x40000) as usize;
            for (i, word) in words.iter().enumerate() {
                image[offset + 4 * i..offset + 4 * i + 4].copy_from_slice(&word.to_be_bytes());
            }
            emitter::Function {
                address,
                instructions: words.len(),
            }
        })
        .collect();
    let source = emitter::emit_with_options(
        &image,
        0x40000,
        &functions,
        &emitter::EmitOptions {
            allow_untranslated_edges: true,
            excluded_ranges: &[(0x40014, 0x40018)],
            local_indirect_edges: &[
                (0x40010, 0x40018),
                (0x40010, 0x40020),
                (0x40200, 0x40204),
                (0x40314, 0x40308),
            ],
            ..emitter::EmitOptions::default()
        },
    )
    .expect("explicit local BCTR fixtures must translate");
    std::fs::write(out.join("local_indirect.rs"), source).expect("write local indirect fixture");

    let unary = |d: u32, b: u32, xo: u32| (63 << 26) | (d << 21) | (b << 11) | (xo << 1);
    let binary = |op: u32, d: u32, a: u32, b: u32, c: u32, xo: u32| {
        (op << 26) | (d << 21) | (a << 16) | (b << 11) | (c << 6) | (xo << 1)
    };
    let mut programs: Vec<(u32, Vec<u32>)> = Vec::new();
    for (base, d) in [(0x50000, 0), (0x50200, 1)] {
        for (offset, word) in [
            (0, unary(d, 1, 846)),
            (0x20, unary(d, 1, 12)),
            (0x40, binary(59, d, 1, 0, 2, 25)),
            (0x60, unary(d, 1, 815)),
            (0xa0, unary(d, 1, 264)),
            (0xc0, unary(d, 1, 40)),
            (0xe0, binary(63, d, 1, 2, 0, 20)),
            (0x100, binary(63, d, 1, 2, 0, 21)),
            (0x120, binary(63, d, 1, 3, 2, 23)),
        ] {
            programs.push((base + offset, vec![word, 0x4e800020]));
        }
    }
    for (pc, d, a, b) in [
        (0x50080, 0, 3, 4),
        (0x50400, 0, 0, 4),
        (0x50420, 0, 3, 0),
        (0x50440, 0, 0, 0),
        (0x50460, 31, 3, 4),
    ] {
        programs.push((pc, vec![x_form(d, a, b, 983, false), 0x4e800020]));
    }
    programs.extend([
        (0x50340, vec![binary(63, 2, 1, 3, 2, 23), 0x4e800020]),
        (0x50360, vec![binary(63, 3, 1, 3, 2, 23), 0x4e800020]),
        (0x50500, vec![0xc0030000, 0x4e800020]),
        (0x50520, vec![0xc8030000, 0x4e800020]),
        (0x50540, vec![0xec01102a, 0x4e800020]),
        (0x50560, vec![0xec011024, 0x4e800020]),
        (
            0x50600,
            vec![
                0xc8230000,
                unary(2, 1, 846),
                unary(3, 2, 12),
                binary(59, 4, 3, 0, 0, 25),
                unary(5, 4, 815),
                x_form(5, 0, 4, 983, false),
                0x4e800020,
            ],
        ),
    ]);
    let mut image = vec![0; 0x620];
    let functions: Vec<_> = programs
        .iter()
        .map(|(address, words)| {
            let offset = (address - 0x50000) as usize;
            for (i, word) in words.iter().enumerate() {
                image[offset + 4 * i..offset + 4 * i + 4].copy_from_slice(&word.to_be_bytes());
            }
            emitter::Function {
                address: *address,
                instructions: words.len(),
            }
        })
        .collect();
    let source = emitter::emit(&image, 0x50000, &functions)
        .expect("bounded numeric and raw sign/select fixtures must translate");
    std::fs::write(out.join("floating_numeric.rs"), source).expect("write numeric fixture");

    let mut programs = Vec::new();
    for field in 0..8 {
        for (base, a, b) in [(0x60000, 1, 2), (0x60200, 31, 0), (0x60400, 1, 1)] {
            let word = (63 << 26) | (field << 23) | (a << 16) | (b << 11);
            programs.push((base + field * 0x20, vec![word, 0x4e800020]));
        }
    }
    for d in 0..3 {
        programs.push((
            0x60600 + d * 0x20,
            vec![binary(59, d, 1, 2, 0, 20), 0x4e800020],
        ));
    }
    programs.push((0x60700, vec![0xff006800, 0x4e800020]));
    let mut image = vec![0; 0x720];
    let functions: Vec<_> = programs
        .iter()
        .map(|(address, words)| {
            let offset = (address - 0x60000) as usize;
            for (i, word) in words.iter().enumerate() {
                image[offset + 4 * i..offset + 4 * i + 4].copy_from_slice(&word.to_be_bytes());
            }
            emitter::Function {
                address: *address,
                instructions: words.len(),
            }
        })
        .collect();
    let source = emitter::emit(&image, 0x60000, &functions)
        .expect("bounded floating compare/subtract fixtures must translate");
    std::fs::write(out.join("floating_compare.rs"), source)
        .expect("write floating compare fixture");

    let mut programs = Vec::new();
    for (index, (d, a, b)) in [
        (5, 3, 4),
        (3, 3, 4),
        (4, 3, 4),
        (31, 0, 30),
        (0, 31, 0),
        (7, 7, 7),
    ]
    .into_iter()
    .enumerate()
    {
        for record in [false, true] {
            programs.push((
                0x70000 + index as u32 * 0x40 + u32::from(record) * 0x10,
                vec![x_form(d, a, b, 491, record), 0x4e800020],
            ));
        }
    }
    let mut image = vec![0; 0x180];
    let functions: Vec<_> = programs
        .iter()
        .map(|(address, words)| {
            let offset = (address - 0x70000) as usize;
            for (i, word) in words.iter().enumerate() {
                image[offset + 4 * i..offset + 4 * i + 4].copy_from_slice(&word.to_be_bytes());
            }
            emitter::Function {
                address: *address,
                instructions: words.len(),
            }
        })
        .collect();
    let source = emitter::emit(&image, 0x70000, &functions)
        .expect("native signed word division fixtures must translate");
    std::fs::write(out.join("signed_word_division.rs"), source)
        .expect("write signed word division fixture");

    // Complete synthetic functions with deliberately unsupported words in
    // reachable and bypassed paths. These are compiled fault boundaries.
    let programs: &[(u32, &[u32])] = &[
        (
            0x80000,
            &[
                0x38600007, 0x90640000, 0x7c6323d3, 0x38600063, 0x90640000, 0x4e800020,
            ],
        ),
        (0x80040, &[0x7ca322d2, 0x38a00063, 0x4e800020]), // unadmitted arithmetic opcode
        (
            0x80100,
            &[
                0x2c030000, 0x4182000c, 0x7c6323d3, 0x38a00063, 0x38a00007, 0x4e800020,
            ],
        ),
        (
            0x80140,
            &[
                0x38a00000, 0x38a50001, 0x2c050003, 0x4180fff8, 0x48000008, 0x7c6323d3, 0x4e800020,
            ],
        ),
        (0x80200, &[0x4e800420, 0x7c6323d3, 0x38a00009, 0x4e800020]),
        (0x80300, &[0x42000005, 0x38a00063, 0x4e800020]), // unsupported linked conditional
        (0x80400, &[0x7ca102a6, 0x38a00063, 0x4e800020]), // unsupported MFSPR XER
    ];
    let mut image = vec![0; 0x420];
    let functions: Vec<_> = programs
        .iter()
        .map(|(address, words)| {
            let offset = (address - 0x80000) as usize;
            for (i, word) in words.iter().enumerate() {
                image[offset + 4 * i..offset + 4 * i + 4].copy_from_slice(&word.to_be_bytes());
            }
            emitter::Function {
                address: *address,
                instructions: words.len(),
            }
        })
        .collect();
    let source = emitter::emit_with_options(
        &image,
        0x80000,
        &functions,
        &emitter::EmitOptions {
            allow_untranslated_edges: true,
            fault_unsupported_instructions: true,
            local_indirect_edges: &[(0x80200, 0x80204), (0x80200, 0x80208)],
            ..emitter::EmitOptions::default()
        },
    )
    .expect("opt-in unsupported-instruction fixtures must emit");
    std::fs::write(out.join("instruction_faults.rs"), source)
        .expect("write instruction fault fixture");

    // Exact register-add idiom, with r0 as each of its six distinct roles.
    let standard = [5_u32, 6, 4, 7, 8, 13];
    let mut layouts = vec![standard];
    for role in 0..6 {
        let mut registers = standard;
        registers[role] = 0;
        layouts.push(registers);
    }
    let add_words = |registers: [u32; 6]| {
        let [address, old, source, result, saved, disable] = registers;
        [
            x_form(saved, 0, 0, 83, false),
            x_form(disable, 1, 0, 178, false),
            x_form(old, 0, address, 20, false),
            x_form(result, source, old, 266, false),
            x_form(result, 0, address, 150, true),
            x_form(saved, 1, 0, 178, false),
            0x4082ffe8,
        ]
    };
    let mut image = vec![0; 0x240];
    let mut functions = Vec::new();
    let mut blocks = Vec::new();
    for (i, registers) in layouts.into_iter().enumerate() {
        let address = 0x90000 + i as u32 * 0x40;
        let words: Vec<_> = add_words(registers)
            .into_iter()
            .chain([0x4e800020])
            .collect();
        for (index, word) in words.iter().enumerate() {
            let offset = (address - 0x90000) as usize + index * 4;
            image[offset..offset + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address,
            instructions: words.len(),
        });
        blocks.push(address);
    }
    let words: Vec<_> = [0x39600002, 0x7d6903a6]
        .into_iter()
        .chain(add_words(standard))
        .chain([0x4200ffe4, 0x4e800020])
        .collect();
    for (i, word) in words.iter().enumerate() {
        image[0x200 + i * 4..0x204 + i * 4].copy_from_slice(&word.to_be_bytes());
    }
    functions.push(emitter::Function {
        address: 0x90200,
        instructions: words.len(),
    });
    blocks.push(0x90208);
    let source = emitter::emit_with_options(
        &image,
        0x90000,
        &functions,
        &emitter::EmitOptions {
            allow_untranslated_edges: true,
            native_add_blocks: &blocks,
            ..emitter::EmitOptions::default()
        },
    )
    .expect("exact synthetic register-add native blocks must translate");
    std::fs::write(out.join("native_add.rs"), source).expect("write native register-add fixture");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    for (d, a) in [(5_u32, 3_u32), (3, 3), (5, 0), (0, 3), (0, 0), (31, 30)] {
        for immediate in [-32768_i16, -32767, -104, -3, -1, 0, 1, 3, 104, 32766, 32767] {
            functions.push(emitter::Function {
                address: 0xa0000 + image.len() as u32,
                instructions: 2,
            });
            let word = (7 << 26) | (d << 21) | (a << 16) | u32::from(immediate as u16);
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        }
    }
    let source = emitter::emit(&image, 0xa0000, &functions)
        .expect("strict multiply-immediate fixtures translate");
    std::fs::write(out.join("multiply_immediate.rs"), source)
        .expect("write multiply-immediate fixture");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    for (d, a) in [(0_u32, 4_u32), (7, 3), (31, 30)] {
        for immediate in [-32768_i16, -4, 0, 4, 16, 32767] {
            functions.push(emitter::Function {
                address: 0xb0000 + image.len() as u32,
                instructions: 2,
            });
            let word = (33 << 26) | (d << 21) | (a << 16) | u32::from(immediate as u16);
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        }
    }
    let source = emitter::emit(&image, 0xb0000, &functions)
        .expect("strict load-word-update fixtures translate");
    std::fs::write(out.join("load_word_update.rs"), source)
        .expect("write load-word-update fixture");

    let mut image = vec![0; 0x1100];
    let mut functions = Vec::new();
    let layouts = [
        (5, 3, 4),
        (3, 3, 4),
        (4, 3, 4),
        (0, 3, 4),
        (5, 0, 4),
        (5, 3, 0),
    ];
    for (op, xo) in [8, 10, 136, 138].into_iter().enumerate() {
        for (layout, &(d, a, b)) in layouts.iter().enumerate() {
            for record in [false, true] {
                let offset = (op * 12 + layout * 2 + usize::from(record)) * 8;
                for (i, word) in [x_form(d, a, b, xo, record), 0x4e800020].iter().enumerate() {
                    image[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&word.to_be_bytes());
                }
                functions.push(emitter::Function {
                    address: 0xc0000 + offset as u32,
                    instructions: 2,
                });
            }
        }
    }
    for (offset, words) in [
        (
            0x1000,
            vec![
                0x356a0008_u32,
                0x4082000c,
                0x38a00000,
                0x48000008,
                0x38a00001,
                0x4e800020,
            ],
        ),
        (0x1040, vec![0x356a0008, 0x41800008, 0x38a00001, 0x4e800020]),
        (
            0x1080,
            vec![0x356a0008, 0x2c0b0000, 0x41800008, 0x38a00001, 0x4e800020],
        ),
        (0x10c0, vec![0x7d0b4810, 0x7d684110, 0x4e800020]),
    ] {
        for (i, word) in words.iter().enumerate() {
            image[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address: 0xc0000 + offset as u32,
            instructions: words.len(),
        });
    }
    let source = emitter::emit(&image, 0xc0000, &functions)
        .expect("strict carry and CR knowledge fixtures translate");
    std::fs::write(out.join("integer_carry.rs"), source).expect("write carry fixture");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    for (destination, source, other) in [
        (10, 5, 5),
        (5, 3, 4),
        (3, 3, 4),
        (4, 3, 4),
        (0, 3, 4),
        (5, 0, 4),
        (5, 3, 0),
        (0, 0, 0),
    ] {
        for record in [false, true] {
            functions.push(emitter::Function {
                address: 0xd0000 + image.len() as u32,
                instructions: 2,
            });
            image.extend_from_slice(&x_form(source, destination, other, 124, record).to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        }
    }
    let source = emitter::emit(&image, 0xd0000, &functions).expect("strict NOR fixtures translate");
    std::fs::write(out.join("nor.rs"), source).expect("write NOR fixture");

    let mut pairs = std::collections::BTreeSet::new();
    for n in 0..64 {
        for boundary in [0, 31, 32, 63] {
            pairs.insert((n, boundary));
            pairs.insert((boundary, n));
        }
    }
    pairs.extend([
        (21, 43),
        (56, 8),
        (26, 38),
        (59, 5),
        (29, 35),
        (53, 11),
        (52, 12),
        (42, 22),
    ]);
    let mut cases: Vec<_> = pairs
        .into_iter()
        .map(|(shift, begin)| (3, 5, shift, begin))
        .collect();
    for (source, destination) in [(3, 3), (0, 5), (3, 0), (0, 0)] {
        for (shift, begin) in [(0, 0), (0, 32), (32, 0), (63, 63), (21, 43), (56, 8)] {
            cases.push((source, destination, shift, begin));
        }
    }
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(usize,usize,u32,u32,bool,u32)] = &[\n");
    for (source, destination, shift, begin) in cases {
        for record in [false, true] {
            let address = 0xf0000 + image.len() as u32;
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            let word = (30_u32 << 26)
                | (source << 21)
                | (destination << 16)
                | ((shift & 31) << 11)
                | ((begin & 31) << 6)
                | (begin & 32)
                | ((shift & 32) >> 4)
                | u32::from(record);
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            metadata.push_str(&format!(
                "({source},{destination},{shift},{begin},{record},{address}),\n"
            ));
        }
    }
    metadata.push_str("];\n");
    let mut source =
        emitter::emit(&image, 0xf0000, &functions).expect("strict RLDICL fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("rldicl.rs"), source).expect("write RLDICL fixture");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from(
        "pub type CompareCase = (bool,usize,usize,Option<usize>,u16,u32);\n\
         pub const CASES: &[CompareCase] = &[\n",
    );
    for field in 0..8_u32 {
        for signed in [false, true] {
            for a in [0, 7, 31] {
                for immediate in [0, 1, 0x7fff, 0x8000, 0xfffe, 0xffff] {
                    let address = 0x100000 + image.len() as u32;
                    let word = ((if signed { 11_u32 } else { 10 }) << 26)
                        | (field << 23)
                        | (1 << 21)
                        | (a << 16)
                        | immediate;
                    image.extend_from_slice(&word.to_be_bytes());
                    image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                    functions.push(emitter::Function {
                        address,
                        instructions: 2,
                    });
                    metadata.push_str(&format!(
                        "({signed},{field},{a},None,{immediate},{address}),\n"
                    ));
                }
            }
            for (a, b) in [(0, 0), (0, 31), (31, 0), (7, 7), (3, 4)] {
                let address = 0x100000 + image.len() as u32;
                let word = (31_u32 << 26)
                    | (field << 23)
                    | (1 << 21)
                    | (a << 16)
                    | (b << 11)
                    | if signed { 0 } else { 32 << 1 };
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({signed},{field},{a},Some({b}),0,{address}),\n"));
            }
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x100000, &functions)
        .expect("strict doubleword compare family translates");
    source.push_str(&metadata);
    std::fs::write(out.join("compare_doubleword.rs"), source)
        .expect("write doubleword compare fixture");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const PERMUTATIONS: &[(u32,usize,usize,u8)] = &[\n");
    let mut permutations = Vec::new();
    for immediate in 0..256_u32 {
        permutations.push((immediate & 127, (immediate * 37 + 11) & 127, immediate));
    }
    for register in 0..128_u32 {
        permutations.push((register, register, (register * 17 + 3) & 255));
    }
    for (destination, source, immediate) in permutations {
        let address = 0x110000 + image.len() as u32;
        let word = (6_u32 << 26)
            | ((destination & 31) << 21)
            | ((immediate & 31) << 16)
            | ((source & 31) << 11)
            | ((immediate >> 5) << 6)
            | ((destination >> 5) << 2)
            | (source >> 5)
            | 0x210;
        image.extend_from_slice(&word.to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        metadata.push_str(&format!(
            "({address},{destination},{source},{immediate}),\n"
        ));
    }
    metadata.push_str("];\npub const UNPACKS: &[(u32,usize,usize,bool)] = &[\n");
    for destination in 0..128_u32 {
        for source in [destination, (destination * 37 + 11) & 127] {
            for four in [false, true] {
                let address = 0x110000 + image.len() as u32;
                let word = (6_u32 << 26)
                    | ((destination & 31) << 21)
                    | ((if four { 16 } else { 4 }) << 16)
                    | ((source & 31) << 11)
                    | ((destination >> 5) << 2)
                    | (source >> 5)
                    | 0x7f0;
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({address},{destination},{source},{four}),\n"));
            }
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x110000, &functions)
        .expect("strict vector permutation and packed-short fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("vector_permute_unpack.rs"), source)
        .expect("write vector permutation and unpack fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from(
        "pub type Case = (u32,u8,usize,usize,usize,usize,u8);\npub const CASES: &[Case] = &[\n",
    );
    for kind in 0..7_u8 {
        let count = if kind < 5 { 128 } else { 32 };
        for d in 0..count {
            for alias in [false, true] {
                let a = if alias { d } else { (d * 13 + 7) % count };
                let b = if alias { d } else { (d * 19 + 11) % count };
                let c = if alias { d } else { (d * 23 + 17) % count };
                let immediate = d % 32;
                let word = if kind < 3 {
                    (5_u32 << 26)
                        | ((d & 31) << 21)
                        | ((a & 31) << 16)
                        | ((b & 31) << 11)
                        | ((a >> 6) << 10)
                        | (((a >> 5) & 1) << 5)
                        | ((d >> 5) << 2)
                        | (b >> 5)
                        | [0x2d0, 0x90, 0x1d0][kind as usize]
                } else if kind < 5 {
                    (6_u32 << 26)
                        | ((d & 31) << 21)
                        | ((b & 31) << 11)
                        | ((d >> 5) << 2)
                        | (b >> 5)
                        | if kind == 3 {
                            0x2b0 | (immediate << 16)
                        } else {
                            0x670
                        }
                } else {
                    (4_u32 << 26)
                        | (d << 21)
                        | (a << 16)
                        | (b << 11)
                        | (c << 6)
                        | if kind == 5 { 46 } else { 47 }
                };
                let address = 0x120000 + image.len() as u32;
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!(
                    "({address},{kind},{d},{a},{b},{c},{immediate}),\n"
                ));
            }
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x120000, &functions)
        .expect("strict vector floating point fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("vector_float.rs"), source)
        .expect("write vector floating point fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const LOADS: &[(u32,usize,usize,usize)] = &[\n");
    for d in 0..128_u32 {
        for (a, b) in [(0, d % 32), ((d + 5) % 32, (d + 11) % 32), (7, 7)] {
            let word =
                (4_u32 << 26) | ((d & 31) << 21) | (a << 16) | (b << 11) | ((d >> 5) << 2) | 0x443;
            let address = 0x130000 + image.len() as u32;
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            metadata.push_str(&format!("({address},{d},{a},{b}),\n"));
        }
    }
    metadata.push_str("];\npub const BINARY: &[(u32,bool,usize,usize,usize)] = &[\n");
    for add in [false, true] {
        for d in 0..32_u32 {
            for (a, b) in [(d, d), (d, (d + 1) % 32), ((d + 7) % 32, d)] {
                let word = (4_u32 << 26)
                    | (d << 21)
                    | (a << 16)
                    | (b << 11)
                    | if add { 0x380 } else { 0x4c };
                let address = 0x130000 + image.len() as u32;
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({address},{add},{d},{a},{b}),\n"));
            }
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x130000, &functions)
        .expect("strict vector right-load, merge and signed-add fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("vector_collision.rs"), source)
        .expect("write collision vector fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const LOADS: &[(u32,usize,usize,usize)] = &[\n");
    for d in 0..32_u32 {
        for (a, b) in [
            (0, 0),
            (0, d),
            (d, 0),
            (d, d),
            (d, (d + 1) % 32),
            ((d + 1) % 32, d),
            (11, 25),
        ] {
            let address = 0x140000 + image.len() as u32;
            image.extend_from_slice(&x_form(d, a, b, 21, false).to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            metadata.push_str(&format!("({address},{d},{a},{b}),\n"));
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x140000, &functions)
        .expect("strict indexed doubleword load fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("indexed_doubleword.rs"), source)
        .expect("write indexed doubleword fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut sites = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,[usize;6])] = &[\n");
    for rotation in 0..32_u32 {
        let r: [u32; 6] = std::array::from_fn(|i| (rotation + i as u32) % 32);
        let [a, old, expected, desired, saved, disable] = r;
        let words = [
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
        ];
        let address = 0x150000 + image.len() as u32;
        image.extend(words.into_iter().flat_map(u32::to_be_bytes));
        functions.push(emitter::Function {
            address,
            instructions: words.len(),
        });
        sites.push(address);
        metadata.push_str(&format!("({address},{r:?}),\n"));
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit_with_options(
        &image,
        0x150000,
        &functions,
        &emitter::EmitOptions {
            allow_untranslated_edges: true,
            native_compare_exchange_blocks: &sites,
            ..emitter::EmitOptions::default()
        },
    )
    .expect("exact native compare/exchange fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("native_compare_exchange.rs"), source)
        .expect("write native compare/exchange fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    for destination in 0..32_u32 {
        let word = 0x7c0c42e6 | destination << 21;
        let address = 0x160000 + image.len() as u32;
        image.extend_from_slice(&word.to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
    }
    let source = emitter::emit(&image, 0x160000, &functions)
        .expect("strict full-width timebase observation fixtures translate");
    std::fs::write(out.join("timebase.rs"), source).expect("write timebase fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,bool,usize,usize,usize)] = &[\n");
    for d in 0..128_u32 {
        for (a, b) in [
            (d, d),
            (d, (d + 37) % 128),
            ((d + 79) % 128, d),
            ((d + 37) % 128, (d + 79) % 128),
        ] {
            for maximum in [false, true] {
                let word = (6 << 26)
                    | ((d & 31) << 21)
                    | ((a & 31) << 16)
                    | ((b & 31) << 11)
                    | ((d >> 5) << 2)
                    | (b >> 5)
                    | (a & 32)
                    | ((a & 64) << 4)
                    | if maximum { 0x280 } else { 0x2c0 };
                let address = 0x170000 + image.len() as u32;
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({address},{maximum},{d},{a},{b}),\n"));
            }
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x170000, &functions)
        .expect("strict vector min/max fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("vector_minmax.rs"), source).expect("write vector min/max fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const TRAPS: &[(u32,usize,u8,i16,u32)] = &[\n");
    for options in 0..32_u32 {
        for (i, immediate) in [i16::MIN, -255, -1, 0, 1, 255, i16::MAX]
            .into_iter()
            .enumerate()
        {
            let a = (options * 7 + i as u32) % 32;
            let word = (2 << 26) | (options << 21) | (a << 16) | u32::from(immediate as u16);
            let address = 0x180000 + image.len() as u32;
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            metadata.push_str(&format!("({address},{a},{options},{immediate},{word}),\n"));
        }
    }
    metadata.push_str("];\npub const DIVIDES: &[(u32,usize,usize,usize)] = &[\n");
    for d in 0..32_u32 {
        for (a, b) in [
            (0, 0),
            (d, d),
            (d, (d + 1) % 32),
            ((d + 1) % 32, d),
            ((d + 1) % 32, (d + 2) % 32),
            (0, (d + 1) % 32),
            ((d + 1) % 32, 0),
        ] {
            let address = 0x180000 + image.len() as u32;
            image.extend_from_slice(&x_form(d, a, b, 457, false).to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            metadata.push_str(&format!("({address},{d},{a},{b}),\n"));
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x180000, &functions)
        .expect("strict full-width trap/divide fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("doubleword_calibration.rs"), source)
        .expect("write full-width trap/divide fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,bool,usize,usize,usize,i16)] = &[\n");
    for (opcode, store, width) in [(32, false, 4), (62, true, 8), (58, false, 8)] {
        for register in 0..32_u32 {
            for base in [0, register, (register + 1) % 32] {
                for displacement in [i16::MIN, -4, 0, 4, 32764] {
                    let word = (opcode << 26)
                        | (register << 21)
                        | (base << 16)
                        | u32::from(displacement as u16);
                    let address = 0x190000 + image.len() as u32;
                    image.extend_from_slice(&word.to_be_bytes());
                    image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                    functions.push(emitter::Function {
                        address,
                        instructions: 2,
                    });
                    metadata.push_str(&format!(
                        "({address},{store},{width},{register},{base},{displacement}),\n"
                    ));
                }
            }
        }
    }
    metadata.push_str("];\n");
    for (name, word) in [
        ("CATALOG_LD", 0xe91e04e4_u32), // ld r8,1252(r30), reached original catalog load
        ("STRICT_LDU", 0xe91e04e5),     // ldu r8,1252(r30)
        ("STRICT_LDX", x_form(8, 30, 9, 21, false)),
    ] {
        let address = 0x190000 + image.len() as u32;
        image.extend_from_slice(&word.to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        metadata.push_str(&format!("pub const {name}: u32 = {address};\n"));
    }
    let mut source = emitter::emit(&image, 0x190000, &functions)
        .expect("strict ordinary RAM load/store fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("ordinary_ram.rs"), source).expect("write ordinary RAM fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize)] = &[\n");
    let roles = (0..32).flat_map(|d| {
        [
            (d, 0, 0),
            (d, d, d),
            (d, 0, (d + 1) % 32),
            (d, (d + 1) % 32, 0),
            (d, (d + 1) % 32, (d + 2) % 32),
            (d, d, (d + 1) % 32),
            (d, (d + 1) % 32, d),
        ]
    });
    for (d, a, b) in roles.chain([(11, 31, 8)]) {
        let address = 0x1e0000 + image.len() as u32;
        let word = x_form(d, a, b, 407, false);
        image.extend_from_slice(&word.to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        metadata.push_str(&format!("({address},{d},{a},{b}),\n"));
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x1e0000, &functions)
        .expect("strict indexed halfword store fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("indexed_halfword.rs"), source)
        .expect("write indexed halfword store fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize)] = &[\n");
    let roles = (0..32).flat_map(|d| {
        [
            (d, 0, 0),
            (d, d, d),
            (d, 0, (d + 1) % 32),
            (d, (d + 1) % 32, 0),
            (d, (d + 1) % 32, (d + 2) % 32),
            (d, d, (d + 1) % 32),
            (d, (d + 1) % 32, d),
        ]
    });
    for (d, a, b) in roles.chain([(6, 8, 7)]) {
        let address = 0x1f0000 + image.len() as u32;
        image.extend_from_slice(&x_form(d, a, b, 11, false).to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        metadata.push_str(&format!("({address},{d},{a},{b}),\n"));
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x1f0000, &functions)
        .expect("strict multiply-high unsigned word fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("multiply_high_word.rs"), source)
        .expect("write multiply-high unsigned word fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const PERMUTES: &[(u32,usize,usize,usize,usize)] = &[\n");
    for extended in [false, true] {
        let limit = if extended { 128 } else { 32 };
        for d in 0..limit {
            for (i, (a, b)) in [
                (d, d),
                (d, (d + 37) % limit),
                ((d + 79) % limit, d),
                ((d + 37) % limit, (d + 79) % limit),
            ]
            .into_iter()
            .enumerate()
            {
                let c = (d + i as u32) % if extended { 8 } else { 32 };
                let word = if extended {
                    (5 << 26)
                        | ((d & 31) << 21)
                        | ((a & 31) << 16)
                        | ((b & 31) << 11)
                        | ((d >> 5) << 2)
                        | (b >> 5)
                        | (a & 32)
                        | ((a & 64) << 4)
                        | (c << 6)
                } else {
                    (4 << 26) | (d << 21) | (a << 16) | (b << 11) | (c << 6) | 43
                };
                let address = 0x1a0000 + image.len() as u32;
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({address},{d},{a},{b},{c}),\n"));
            }
        }
    }
    metadata.push_str("];\npub const MEMORY: &[(u32,u8,usize,usize,usize)] = &[\n");
    for kind in 0..5 {
        for v in 0..if kind < 2 { 128 } else { 32 } {
            for (a, b) in [(0, v % 32), (v % 32, 0), ((v + 5) % 32, (v + 7) % 32)] {
                let word = match kind {
                    0 | 1 => {
                        (4 << 26)
                            | ((v & 31) << 21)
                            | (a << 16)
                            | (b << 11)
                            | ((v >> 5) << 2)
                            | if kind == 0 { 0x503 } else { 0x543 }
                    }
                    2 => x_form(v, a, b, 103, false),
                    3 => x_form(v, a, b, 231, false),
                    _ => x_form(1, a, b, 1014, false),
                };
                let address = 0x1a0000 + image.len() as u32;
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({address},{kind},{v},{a},{b}),\n"));
            }
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x1a0000, &functions)
        .expect("strict original copy instruction fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("copy_instructions.rs"), source)
        .expect("write copy instruction fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut sites = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,[usize;4])] = &[\n");
    for rotation in 0..32_u32 {
        let r: [u32; 4] = std::array::from_fn(|i| (rotation + i as u32) % 32);
        let [address_register, result, saved, disable] = r;
        if result == 0 {
            continue;
        }
        let words = [
            0x7c0000a6 | saved << 21,
            0x7c010164 | disable << 21,
            0x7c000028 | result << 21 | address_register << 11,
            0x3800ffff | result << 21 | result << 16,
            0x7c00012d | result << 21 | address_register << 11,
            0x7c010164 | saved << 21,
            0x4082ffe8,
            0x4e800020,
        ];
        let address = 0x1b0000 + image.len() as u32;
        image.extend(words.into_iter().flat_map(u32::to_be_bytes));
        functions.push(emitter::Function {
            address,
            instructions: words.len(),
        });
        sites.push(address);
        metadata.push_str(&format!("({address},{r:?}),\n"));
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit_with_options(
        &image,
        0x1b0000,
        &functions,
        &emitter::EmitOptions {
            native_decrement_blocks: &sites,
            allow_untranslated_edges: true,
            ..emitter::EmitOptions::default()
        },
    )
    .expect("exact native decrement fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("native_decrement.rs"), source)
        .expect("write native decrement fixtures");

    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,bool,usize,usize,usize)] = &[\n");
    for store in [false, true] {
        for d in 0..32 {
            for (a, b) in [
                (d, d),
                (0, (d + 1) % 32),
                ((d + 1) % 32, 0),
                ((d + 1) % 32, (d + 2) % 32),
                ((d + 1) % 32, d),
            ] {
                let address = 0x1c0000 + image.len() as u32;
                let word = x_form(d, a, b, if store { 149 } else { 489 }, false);
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({address},{store},{d},{a},{b}),\n"));
            }
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x1c0000, &functions)
        .expect("strict indexed store and signed doubleword division fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("worker_scalar.rs"), source).expect("write worker scalar fixtures");

    let programs: &[(u32, &[u32])] = &[
        // Wait on shared RAM using a real compiled loop, retaining its caller.
        (0x1d0000, &[0x80640000, 0x2c030000, 0x4182fff8, 0x4e800020]),
        (
            0x1d0020,
            &[0x7d8802a6, 0x4bffffdd, 0x38a50001, 0x7d8803a6, 0x4e800020],
        ),
        (0x1d0040, &[0x90640000, 0x7c2004ac, 0x4e800020]),
        (0x1d0050, &[0x7c2004ac, 0x4e800020]),
    ];
    let mut image = vec![0; 0x58];
    let mut functions = Vec::new();
    for &(address, words) in programs {
        let offset = (address - 0x1d0000) as usize;
        for (i, word) in words.iter().enumerate() {
            image[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address,
            instructions: words.len(),
        });
    }
    let source =
        emitter::emit(&image, 0x1d0000, &functions).expect("native process fixtures translate");
    std::fs::write(out.join("process_threads.rs"), source).expect("write process fixtures");
}

fn write_xoris_fixtures() {
    const BASE: u32 = 0xd00000;
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut cases = String::from("\npub const CASES:&[(u32,usize,usize,u32)]=&[\n");
    for source in 0..32 {
        for destination in [source, 0, (source + 1) % 32, 31] {
            for immediate in [0, 1, 0x8000, 0xffff, 0x050c, 0xa55a] {
                let entry = BASE + image.len() as u32;
                let word: u32 = (27 << 26) | (source << 21) | (destination << 16) | immediate;
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address: entry,
                    instructions: 2,
                });
                cases.push_str(&format!("({entry},{source},{destination},{immediate}),\n"));
            }
        }
    }
    cases.push_str("];\n");
    let mut source =
        emitter::emit(&image, BASE, &functions).expect("canonical XORIS fixtures translate");
    source.push_str(&cases);
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("xoris.rs"), source).expect("write XORIS fixtures");
}

fn write_scalar_frontier_fixtures() {
    const BASE: u32 = 0xb00000;
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut cases = Vec::new();
    let mut append = |word: u32, class, d, a, b, shift| {
        let address = BASE + image.len() as u32;
        image.extend_from_slice(&word.to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        cases.push((address, class, d, a, b, shift));
        address
    };
    for class in 0..9_u32 {
        if class == 5 {
            for d in 0..32 {
                for a in [d, (d + 1) % 32] {
                    for shift in [0, 1, 2, 31, 32, 63] {
                        let word = (31 << 26)
                            | (d << 21)
                            | (a << 16)
                            | ((shift & 31) << 11)
                            | (413 << 2)
                            | ((shift >> 5) << 1);
                        append(word, class, d, a, 0, shift);
                    }
                }
            }
            continue;
        }
        for r in 0..32 {
            for (d, a, mut b) in [
                (r, (r + 1) % 32, (r + 2) % 32),
                (r, r, r),
                (r, (r + 1) % 32, r),
                (r, r, (r + 1) % 32),
            ] {
                if class == 8 && a == 0 {
                    continue;
                }
                if class == 2 {
                    b = 0;
                }
                let xo = [412, 28, 986, 27, 536, 0, 534, 341, 183][class as usize];
                let word = (31 << 26)
                    | (d << 21)
                    | (a << 16)
                    | (b << 11)
                    | (xo << 1)
                    | u32::from(class == 1 || class == 2);
                append(word, class, d, a, b, 0);
            }
        }
    }
    let mut actual = Vec::new();
    // Individual original instruction words; no original function is public.
    for word in [
        0x7d01616e_u32,
        0x7d605c2c,
        0x7d274aaa,
        0x7d4a4c30,
        0x7d2b5836,
        0x7d043b38,
        0x7d6b5039,
        0x7d681674,
        0x7d4a07b5,
    ] {
        let xo = (word >> 1) & 1023;
        let class = match xo {
            412 => 0,
            28 => 1,
            986 => 2,
            27 => 3,
            536 => 4,
            826 | 827 => 5,
            534 => 6,
            341 => 7,
            183 => 8,
            _ => unreachable!(),
        };
        let shift = if class == 5 {
            ((word >> 11) & 31) | ((word & 2) << 4)
        } else {
            0
        };
        let entry = append(
            word,
            class,
            (word >> 21) & 31,
            (word >> 16) & 31,
            (word >> 11) & 31,
            shift,
        );
        actual.push((entry, word));
    }
    let mut source = emitter::emit(&image, BASE, &functions)
        .expect("canonical scalar frontier fixtures translate");
    source.push_str("\npub const CASES:&[(u32,u32,usize,usize,usize,u32)]=&[\n");
    for (entry, class, d, a, b, shift) in cases {
        source.push_str(&format!("({entry},{class},{d},{a},{b},{shift}),\n"));
    }
    source.push_str("];\npub const ACTUAL:&[(u32,u32)]=&[\n");
    for (entry, word) in actual {
        source.push_str(&format!("({entry},{word}),\n"));
    }
    source.push_str("];\n");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out.join("scalar_frontier.rs"), source).expect("write scalar frontier fixtures");
}

fn write_count_leading_doubleword_fixtures() {
    const BASE: u32 = 0xc00000;
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("\npub const CASES:&[(u32,usize,usize)]=&[\n");
    for source in 0..32 {
        for destination in 0..32 {
            let entry = BASE + image.len() as u32;
            let word = x_form(source, destination, 0, 58, false);
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            functions.push(emitter::Function {
                address: entry,
                instructions: 2,
            });
            metadata.push_str(&format!("({entry},{source},{destination}),\n"));
        }
    }
    metadata.push_str("];\n");
    let mut source =
        emitter::emit(&image, BASE, &functions).expect("canonical CNTLZD fixtures translate");
    source.push_str(&metadata);
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out.join("count_leading_doubleword.rs"), source).expect("write CNTLZD fixtures");
}

fn write_packed_word_store_fixture() {
    let programs: &[(u32, &[u32])] = &[
        (0x290000, &[0x91230006, 0x91430002, 0x4e800020]), // stw r9,6(r3); stw r10,2(r3); blr
        (0x29000c, &[0x91230006, 0x4e800020]),             // isolate one faulting word store
    ];
    let mut image = Vec::new();
    let mut functions = Vec::new();
    for &(address, words) in programs {
        image.extend(words.iter().flat_map(|word| word.to_be_bytes()));
        functions.push(emitter::Function {
            address,
            instructions: words.len(),
        });
    }
    let source = emitter::emit(&image, 0x290000, &functions)
        .expect("strict packed ordinary RAM word stores translate");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out.join("packed_word_store.rs"), source)
        .expect("write packed word-store fixture");
}

fn write_formatter_integer_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut append = |word: u32| {
        let address = 0x280000 + image.len() as u32;
        image.extend_from_slice(&word.to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        address
    };
    let mut metadata = String::from("pub const LHA: &[(u32,usize,usize,i16)] = &[\n");
    for d in 0..32 {
        for a in [0, d, (d + 1) % 32] {
            for displacement in [-32768_i16, -32767, -2, -1, 0, 1, 2, 32767] {
                let word = (42 << 26) | (d << 21) | (a << 16) | u32::from(displacement as u16);
                let address = append(word);
                metadata.push_str(&format!("({address},{d},{a},{displacement}),\n"));
            }
        }
    }
    metadata.push_str("];\npub const EXTSH: &[(u32,usize,usize,bool)] = &[\n");
    for source in 0..32 {
        for destination in 0..32 {
            for record in [false, true] {
                let address = append(x_form(source, destination, 0, 922, record));
                metadata.push_str(&format!("({address},{source},{destination},{record}),\n"));
            }
        }
    }
    metadata.push_str("];\npub const SRD: &[(u32,usize,usize,usize)] = &[\n");
    for destination in 0..32 {
        let next = (destination + 1) % 32;
        let next2 = (destination + 2) % 32;
        for (source, shift) in [
            (destination, destination),
            (destination, next),
            (next, destination),
            (next, next),
            (next, next2),
            (0, next),
            (next, 0),
        ] {
            let address = append(x_form(source, destination, shift, 539, false));
            metadata.push_str(&format!("({address},{source},{destination},{shift}),\n"));
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x280000, &functions)
        .expect("strict halfword-sign and logical doubleword-shift fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("formatter_integer.rs"), source)
        .expect("write formatter integer fixtures");
}

fn write_ds_word_algebraic_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,i16)] = &[\n");
    for d in 0..32 {
        for a in [0, d, (d + 1) % 32] {
            for displacement in [-32768_i16, -4660, -4, 0, 4, 4660, 32764] {
                let address = 0x260000 + image.len() as u32;
                let word = (58 << 26)
                    | (d as u32) << 21
                    | (a as u32) << 16
                    | u32::from(displacement as u16 & !3)
                    | 2;
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({address},{d},{a},{displacement}),\n"));
            }
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x260000, &functions)
        .expect("strict DS-form word algebraic load fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("ds_word_algebraic.rs"), source)
        .expect("write DS-form word algebraic load fixtures");
}

fn write_indexed_halfword_load_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize)] = &[\n");
    let roles = (0..32).flat_map(|d| {
        [
            (d, 0, 0),
            (d, d, d),
            (d, 0, (d + 1) % 32),
            (d, (d + 1) % 32, 0),
            (d, (d + 1) % 32, (d + 2) % 32),
            (d, d, (d + 1) % 32),
            (d, (d + 1) % 32, d),
        ]
    });
    for (d, a, b) in roles.chain([(0, 12, 0)]) {
        let address = 0x240000 + image.len() as u32;
        image.extend_from_slice(&x_form(d, a, b, 279, false).to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        metadata.push_str(&format!("({address},{d},{a},{b}),\n"));
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x240000, &functions)
        .expect("strict indexed halfword load fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("indexed_halfword_load.rs"), source)
        .expect("write indexed halfword load fixtures");
}

fn write_indexed_word_load_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize)] = &[\n");
    let roles = (0..32).flat_map(|d| {
        [
            (d, 0, 0),
            (d, d, d),
            (d, 0, (d + 1) % 32),
            (d, (d + 1) % 32, 0),
            (d, (d + 1) % 32, (d + 2) % 32),
            (d, d, (d + 1) % 32),
            (d, (d + 1) % 32, d),
        ]
    });
    for (d, a, b) in roles.chain([(11, 27, 30)]) {
        let address = 0x250000 + image.len() as u32;
        image.extend_from_slice(&x_form(d, a, b, 23, false).to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        metadata.push_str(&format!("({address},{d},{a},{b}),\n"));
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x250000, &functions)
        .expect("ordinary RAM indexed word-load fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("indexed_word_load.rs"), source)
        .expect("write ordinary RAM indexed word-load fixtures");
}

fn write_signed_high_doubleword_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize)] = &[\n");
    let roles = (0..32).flat_map(|d| {
        [
            (d, 0, 0),
            (d, d, d),
            (d, 0, (d + 1) % 32),
            (d, (d + 1) % 32, 0),
            (d, (d + 1) % 32, (d + 2) % 32),
            (d, d, (d + 1) % 32),
            (d, (d + 1) % 32, d),
        ]
    });
    for (d, a, b) in roles.chain([(6, 31, 8)]) {
        let address = 0x270000 + image.len() as u32;
        image.extend_from_slice(&x_form(d, a, b, 73, false).to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        metadata.push_str(&format!("({address},{d},{a},{b}),\n"));
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x270000, &functions)
        .expect("nonrecording signed high doubleword fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("signed_high_doubleword.rs"), source)
        .expect("write signed high doubleword fixtures");
}

fn write_add_record_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize,bool)] = &[\n");
    let mut layouts = vec![(11, 10, 11)]; // Reached original word 7D6A5A15.
    for d in 0..32 {
        let next = (d + 1) % 32;
        layouts.extend([
            (d, next, (d + 2) % 32),
            (d, d, next),
            (d, next, d),
            (d, d, d),
            (d, next, next),
            (d, 0, next),
            (d, next, 0),
        ]);
    }
    for (d, a, b) in layouts {
        for record in [false, true] {
            let address = 0x200000 + image.len() as u32;
            image.extend_from_slice(&x_form(d, a, b, 266, record).to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            metadata.push_str(&format!("({address},{d},{a},{b},{record}),\n"));
        }
    }
    metadata.push_str("];\n");
    image.resize(0x2120, 0);
    for (offset, words) in [
        (
            0x2000,
            vec![0x7d6a5a15_u32, 0x41820008, 0x38a00063, 0x4e800020],
        ),
        (0x2020, vec![0x7d6a5a15, 0x40000008, 0x38a00063, 0x4e800020]),
        (0x2100, vec![0x7d6a5e14, 0x38a00063, 0x4e800020]),
        (0x2110, vec![0x7d6a5e15, 0x38a00063, 0x4e800020]),
    ] {
        for (i, word) in words.iter().enumerate() {
            image[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address: 0x200000 + offset as u32,
            instructions: words.len(),
        });
    }
    let mut source = emitter::emit_with_options(
        &image,
        0x200000,
        &functions,
        &emitter::EmitOptions {
            allow_untranslated_edges: true,
            fault_unsupported_instructions: true,
            ..Default::default()
        },
    )
    .expect("recording ADD fixtures and explicit OE boundaries translate");
    source.push_str(&metadata);
    std::fs::write(out.join("add_record.rs"), source).expect("write recording ADD fixtures");
}

fn write_word_record_fixtures() {
    let base = 0x300000;
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut annotations = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize)] = &[\n");
    let mut layouts = vec![(5, 3, 4)];
    for d in 0..32 {
        let next = (d + 1) % 32;
        layouts.extend([
            (d, next, (d + 2) % 32),
            (d, d, next),
            (d, next, d),
            (d, d, d),
            (d, next, next),
            (d, 0, next),
            (d, next, 0),
        ]);
    }
    for (d, a, b) in layouts {
        let pc = base + image.len() as u32;
        let word = x_form(d, a, b, 266, true);
        image.extend_from_slice(&word.to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address: pc,
            instructions: 2,
        });
        annotations.push((pc, word));
        metadata.push_str(&format!("({pc},{d},{a},{b}),\n"));
    }
    metadata.push_str("];\n");
    image.resize(0x1050, 0);
    for (offset, words) in [
        (0x1000, vec![x_form(5, 3, 4, 266, true), 0x4e800020]),
        (
            0x1020,
            vec![
                x_form(5, 3, 4, 266, true),
                0x41820008,
                0x38c00063,
                0x4e800020,
            ],
        ),
        (
            0x1040,
            vec![
                x_form(5, 3, 4, 266, true),
                0x41820008,
                0x38c00063,
                0x4e800020,
            ],
        ),
    ] {
        for (i, word) in words.iter().enumerate() {
            image[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        functions.push(emitter::Function {
            address: base + offset as u32,
            instructions: words.len(),
        });
    }
    annotations.push((base + 0x1020, x_form(5, 3, 4, 266, true)));
    let mut source = emitter::emit_with_options(
        &image,
        base,
        &functions,
        &emitter::EmitOptions {
            word_record_adds: &annotations,
            ..Default::default()
        },
    )
    .expect("source-declared word record fixtures translate");
    source.push_str(&metadata);
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("word_record.rs"), source).expect("write word record fixtures");
}

fn write_floating_move_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize)] = &[\n");
    for destination in 0..32 {
        for source in 0..32 {
            let address = 0x1e0000 + image.len() as u32;
            let word: u32 = (63 << 26) | (destination << 21) | (source << 11) | (72 << 1);
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            metadata.push_str(&format!("({address},{destination},{source}),\n"));
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x1e0000, &functions)
        .expect("strict floating register move fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("floating_move.rs"), source).expect("write floating move fixtures");
}

fn write_floating_fused_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize,usize)] = &[\n");
    for d in 0..32 {
        for (a, c, b) in [
            ((d + 1) % 32, (d + 2) % 32, (d + 3) % 32),
            (d, (d + 1) % 32, (d + 2) % 32),
            ((d + 1) % 32, d, (d + 2) % 32),
            ((d + 1) % 32, (d + 2) % 32, d),
            (d, d, d),
            ((d + 1) % 32, (d + 1) % 32, (d + 2) % 32),
        ] {
            let address = 0x1f0000 + image.len() as u32;
            let word: u32 = (59 << 26) | (d << 21) | (a << 16) | (b << 11) | (c << 6) | (29 << 1);
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            metadata.push_str(&format!("({address},{d},{a},{c},{b}),\n"));
        }
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit(&image, 0x1f0000, &functions)
        .expect("strict single fused multiply-add fixtures translate");
    source.push_str(&metadata);
    std::fs::write(out.join("floating_fused.rs"), source).expect("write fused arithmetic fixtures");
}

fn write_vector_byte_splat_fixtures() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut metadata = String::from("pub const CASES: &[(u32,usize,usize,usize)] = &[\n");
    for destination in 0..32 {
        for index in 0..16 {
            for source in [destination, (destination + 13) % 32] {
                let address = 0x210000 + image.len() as u32;
                let word: u32 = 0x1000_020c | (destination << 21) | (index << 16) | (source << 11);
                image.extend_from_slice(&word.to_be_bytes());
                image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
                functions.push(emitter::Function {
                    address,
                    instructions: 2,
                });
                metadata.push_str(&format!("({address},{destination},{source},{index}),\n"));
            }
        }
    }
    metadata.push_str("];\npub const REJECTED: &[(u32,u32)] = &[\n");
    for word in (0..16_u32)
        .map(|index| 0x1010_020c | (index << 16) | (7 << 21) | (19 << 11))
        .chain([
            0x1000_020d, // Different extended opcode.
            0x1000_024c, // VSPLTH remains a separate unsupported instruction.
            0x1000_028c, // Standard VSPLTW is not Xenon VSPLTW128.
        ])
    {
        let address = 0x210000 + image.len() as u32;
        image.extend_from_slice(&word.to_be_bytes());
        image.extend_from_slice(&0x4e800020_u32.to_be_bytes());
        functions.push(emitter::Function {
            address,
            instructions: 2,
        });
        metadata.push_str(&format!("({address},{word}),\n"));
    }
    metadata.push_str("];\n");
    let mut source = emitter::emit_with_options(
        &image,
        0x210000,
        &functions,
        &emitter::EmitOptions {
            allow_untranslated_edges: true,
            fault_unsupported_instructions: true,
            ..Default::default()
        },
    )
    .expect("byte splat fixtures and explicit reserved-form boundaries translate");
    source.push_str(&metadata);
    std::fs::write(out.join("vector_byte_splat.rs"), source).expect("write byte splat fixtures");
}

fn write_indexed_single_memory_fixtures() {
    const BASE: u32 = 0x900000;
    let mut programs = Vec::new();
    for d in 0..32 {
        for (a, b) in [((d + 1) % 32, (d + 7) % 32), (d, d), (0, d), (d, 0)] {
            let slot = programs.len() as u32 / 2;
            for (store, xo) in [(false, 535), (true, 663)] {
                programs.push((
                    BASE + slot * 32 + u32::from(store) * 16,
                    x_form(d, a, b, xo, false),
                ));
            }
        }
    }
    programs.extend([(BASE + 0x1000, 0x7dbe4c2e), (BASE + 0x1010, 0x7fde2d2e)]);
    let mut image = vec![0; 0x1020];
    let functions: Vec<_> = programs
        .into_iter()
        .map(|(address, word)| {
            let start = (address - BASE) as usize;
            image[start..start + 4].copy_from_slice(&word.to_be_bytes());
            image[start + 4..start + 8].copy_from_slice(&0x4e800020_u32.to_be_bytes());
            emitter::Function {
                address,
                instructions: 2,
            }
        })
        .collect();
    let source = emitter::emit(&image, BASE, &functions)
        .expect("canonical indexed single memory fixtures must translate");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("indexed_single_memory.rs"), source)
        .expect("write indexed single memory fixture");
}

fn write_gamma_scalar_fixtures() {
    const BASE: u32 = 0xa00000;
    let mut image = Vec::new();
    let mut functions = Vec::new();
    let mut cases = Vec::new();
    for class in 0..7_u32 {
        for (d, mut a, mut c, mut b) in [
            (7, 1, 2, 3),
            (1, 1, 2, 3),
            (2, 1, 2, 3),
            (3, 1, 2, 3),
            (0, 1, 2, 3),
            (7, 0, 2, 3),
            (7, 1, 0, 3),
            (7, 1, 2, 0),
            (0, 0, 0, 0),
            (31, 30, 29, 28),
        ] {
            let address = BASE + image.len() as u32;
            let word: u32 = if class == 6 {
                a = 0;
                c = 0;
                (63 << 26) | (d << 21) | (b << 11) | (814 << 1)
            } else {
                let xo = match class {
                    0 => 28,
                    1 => {
                        b = 0;
                        25
                    }
                    2 => 29,
                    3 => 28,
                    4 => 30,
                    _ => {
                        c = 0;
                        18
                    }
                };
                ((if class == 0 { 59 } else { 63 }) << 26)
                    | (d << 21)
                    | (a << 16)
                    | (b << 11)
                    | (c << 6)
                    | (xo << 1)
            };
            image.extend_from_slice(&word.to_be_bytes());
            image.extend_from_slice(&0x4e800020u32.to_be_bytes());
            functions.push(emitter::Function {
                address,
                instructions: 2,
            });
            cases.push((address, class, d, a, c, b));
        }
    }
    let mut source = emitter::emit(&image, BASE, &functions)
        .expect("canonical renderer scalar FP fixtures must translate");
    source.push_str("\npub const CASES:&[(u32,u32,usize,usize,usize,usize)]=&[\n");
    for (address, class, d, a, c, b) in cases {
        source.push_str(&format!("(0x{address:08x},{class},{d},{a},{c},{b}),\n"));
    }
    source.push_str("];\n");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("gamma_scalar.rs"), source).expect("write renderer scalar FP fixtures");
}
