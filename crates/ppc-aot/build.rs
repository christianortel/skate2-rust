// Generate synthetic regression fixtures on the build host. Test execution on
// Linux/Android never invokes a compiler, emulator, or subprocess.
#[path = "src/lib.rs"]
mod emitter;
fn main() {
    println!("cargo:rerun-if-changed=src/lib.rs");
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
    ];
    let mut image = vec![0; 0x80];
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
    let source = emitter::emit(&image, 0x1000, &functions)
        .expect("synthetic test instructions must translate");
    let out =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    std::fs::write(out.join("synthetic_aot.rs"), source).expect("write synthetic AOT fixture");
}
