// Generate synthetic regression fixtures on the build host. Test execution on
// Linux/Android never invokes a compiler, emulator, or subprocess.
#[path = "src/lib.rs"]
#[allow(dead_code)]
mod emitter;
fn x_form(d: u32, a: u32, b: u32, xo: u32, record: bool) -> u32 {
    (31 << 26) | (d << 21) | (a << 16) | (b << 11) | (xo << 1) | u32::from(record)
}
fn rotate(op: u32, source: u32, target: u32, shift: u32, begin: u32, end: u32) -> u32 {
    (op << 26) | (source << 21) | (target << 16) | (shift << 11) | (begin << 6) | (end << 1)
}
fn main() {
    println!("cargo:rerun-if-changed=src/lib.rs");
    println!("cargo:rerun-if-changed=src/control.rs");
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
        },
    )
    .expect("synthetic test instructions must translate");
    let out =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    std::fs::write(out.join("synthetic_aot.rs"), source).expect("write synthetic AOT fixture");
    let bounded: &[(u32, &[u32])] = &[
        (0x17c0, &[rotate(20, 4, 4, 8, 16, 23), 0x4e800020]),
        (0x16a0, &[x_form(5, 3, 4, 459, false), 0x4e800020]),
        (0x16b0, &[x_form(5, 3, 4, 235, true), 0x4e800020]),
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
        },
    )
    .expect("bounded synthetic control flow must translate");
    std::fs::write(out.join("bounded_aot.rs"), source).expect("write bounded AOT fixture");
}
