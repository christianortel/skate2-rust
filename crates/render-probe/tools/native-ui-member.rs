#![forbid(unsafe_code)]
// Development harness copied to private/ui-member/src before compilation.
#[path = "../generated.rs"]
#[allow(unused_imports, dead_code)]
mod game;
#[path = "../../../crates/private_output.rs"]
mod private_output;
use ppc_runtime::{Fault, GuestAddr, Machine, Services};
use render_probe::{sha256, ui_hash::reconstruct_name_hash};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};

struct UiServices<'a, K: Services> {
    kernel: &'a mut K,
    reconstructed_functions: Vec<Value>,
}
impl<K: Services> Services for UiServices<'_, K> {
    fn call(&mut self, machine: &mut Machine, target: u32) -> Result<(), Fault> {
        if target != 0x827af300 {
            return self.kernel.call(machine, target);
        }
        machine.require_known_gprs((1 << 3) | (1 << 4))?;
        let unavailable = || Fault::ServiceUnavailable { target };
        let pointer_register = machine.ctx.gpr[3];
        // The original byte loads use 32-bit effective addresses. In particular,
        // LIS/ADDI in the real outer constructor produces a sign-extended pointer.
        let address = pointer_register as u32;
        let length = u32::try_from(machine.ctx.gpr[4]).map_err(|_| unavailable())?;
        if length > 65_536 || address.checked_add(length).is_none() {
            return Err(unavailable());
        }
        let bytes: Vec<u8> = (0..length)
            .map(|offset| {
                machine
                    .memory
                    .read::<1>(GuestAddr(address + offset), 1)
                    .map(|b| b[0])
            })
            .collect::<Result<_, _>>()?;
        let before = json!({"cr":machine.ctx.cr,"cr_unknown_mask":machine.ctx.cr_unknown_mask,"xer":machine.ctx.xer,"ctr":machine.ctx.ctr});
        let outcome =
            reconstruct_name_hash(&bytes, machine.ctx.cr, machine.ctx.xer, machine.ctx.ctr)
                .map_err(|_| unavailable())?;
        machine.ctx.gpr[3] = outcome.result;
        machine.mark_gprs_known(1 << 3);
        // The original tail compare always establishes CR6. Its counted loop
        // establishes CR0 only when at least one complete12-byte block ran.
        machine.set_cr_field(6, (outcome.cr >> 4) & 15);
        if bytes.len() >= 12 {
            machine.set_cr_field(0, outcome.cr >> 28);
        }
        machine.ctx.xer = outcome.xer;
        machine.ctx.ctr = outcome.ctr;
        let volatile: Vec<_> = std::iter::once(0).chain(4..=12).collect();
        for &register in &volatile {
            machine.invalidate_gpr(register, target);
        }
        self.reconstructed_functions.push(json!({"target":target,"kind":"native_ui_name_hash","input_pointer_register":pointer_register,"input_address":address,"input_bytes":length,"input_sha256":sha256(&bytes),"before":before,"after":outcome,"after_cr_unknown_mask":machine.ctx.cr_unknown_mask,"invalidated_gprs":volatile,"callee_saved_gprs_and_lr_preserved":true,"kernel_import":false,"completed":true}));
        Ok(())
    }
}

fn check_hash_reference(
    path: &Path,
    actual_name: &[u8],
) -> Result<(usize, u64), Box<dyn std::error::Error>> {
    let bytes = fs::read(path)?;
    if sha256(&bytes) != "dd918a0f99be222fac80bb10f5d707c265be31af135d27553e69744ae088ed52" {
        return Err(
            "unrecognized original hash reference; do not certify caller-supplied expected values"
                .into(),
        );
    }
    let cases: Vec<Value> = serde_json::from_slice(&bytes)?;
    if cases.len() != 515 {
        return Err("expected complete 515-case development reference".into());
    }
    for (index, case) in cases.iter().enumerate() {
        let length = if index == 514 {
            actual_name.len()
        } else {
            index / 2
        };
        if case["length"] != length {
            return Err("reference case order changed".into());
        }
        let bytes: Vec<_> = if index == 514 {
            actual_name.to_vec()
        } else {
            (0..length)
                .map(|i| ((i * 73 + length * 19) ^ 0xa5) as u8)
                .collect()
        };
        let initial_cr = if index % 2 == 0 { 0 } else { 0xa5a5a5a5 };
        let initial_xer = if index % 2 == 0 { 0 } else { 0xe0000000 };
        let actual = reconstruct_name_hash(&bytes, initial_cr, initial_xer, 0x1234567887654321)?;
        if case["initial_cr"] != initial_cr
            || case["initial_xer"] != initial_xer
            || actual.result
                != u64::from_str_radix(case["result"].as_str().ok_or("missing hash")?, 16)?
            || actual.cr != case["cr"].as_u64().ok_or("missing CR")? as u32
            || actual.xer != case["xer"].as_u64().ok_or("missing XER")? as u32
            || actual.ctr != u64::from_str_radix(case["ctr"].as_str().ok_or("missing CTR")?, 16)?
        {
            return Err(format!(
                "native hash differs from the original helper reference at case {index}: {actual:?}"
            )
            .into());
        }
    }
    Ok((
        cases.len(),
        u64::from_str_radix(
            cases[514]["result"]
                .as_str()
                .ok_or("missing actual name reference")?,
            16,
        )?,
    ))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 4 {
        return Err("usage: native-ui-member XEX HASH_REFERENCE private/new-report.json".into());
    }
    let output = private_output::prepare(&std::env::current_dir()?, Path::new(&args[3]), "json")?;
    if output.exists() {
        return Err("refusing to replace existing UI evidence".into());
    }
    let mut boot = skate_runtime::BootState::from_xex(&fs::read(&args[1])?)?;
    let name: Vec<_> = (0..8)
        .map(|i| {
            boot.machine
                .memory
                .read::<1>(GuestAddr(0x822a69d8 + i), 1)
                .unwrap()[0]
        })
        .collect();
    let (reference_cases, actual_name_reference) =
        check_hash_reference(Path::new(&args[2]), &name)?;
    let object = 0x72000010;
    boot.machine
        .memory
        .map(GuestAddr(object - 16), vec![0xa5; 96])?;
    boot.machine.ctx.gpr[3] = u64::from(object);
    boot.machine.ctx.gpr[4] = 0xffff_ffff_822a_69d8; // Original LIS/ADDI name argument.
    boot.machine.ctx.gpr[5] = 7; // Original outer constructor's category argument.
    let initial_sp = boot.machine.ctx.gpr[1];
    let initial_lr = boot.machine.ctx.lr;
    let initial_r30 = boot.machine.ctx.gpr[30];
    let initial_r31 = boot.machine.ctx.gpr[31];
    let budget = boot.machine.instruction_budget;
    let mut services = UiServices {
        kernel: &mut boot.kernel,
        reconstructed_functions: vec![],
    };
    game::dispatch_with_services(&mut boot.machine, 0x8240b090, &mut services)?;
    let reconstructed_functions = services.reconstructed_functions;
    assert_eq!(boot.machine.ctx.gpr[3], u64::from(object));
    assert_eq!(boot.machine.ctx.gpr[1], initial_sp);
    assert_eq!(boot.machine.ctx.lr, initial_lr);
    assert_eq!(boot.machine.ctx.gpr[30], initial_r30);
    assert_eq!(boot.machine.ctx.gpr[31], initial_r31);
    let bytes = boot.machine.memory.read::<96>(GuestAddr(object - 16), 4)?;
    let mut expected = [0xa5; 96];
    let member = &mut expected[16..84];
    member[0..4].copy_from_slice(&0x822a6bcc_u32.to_be_bytes());
    let name_hash = actual_name_reference as u32;
    member[4..8].copy_from_slice(&name_hash.to_be_bytes());
    member[8..12].copy_from_slice(&7_u32.to_be_bytes());
    member[16..52].fill(0);
    member[52] = 1;
    member[56..60].fill(0);
    member[16] = 1;
    member[32..36].copy_from_slice(&u32::MAX.to_be_bytes());
    member[64..68].fill(0);
    assert_eq!(
        bytes, expected,
        "entire member and surrounding sentinel bytes must match"
    );
    assert_eq!(boot.kernel.calls.len(), 1);
    assert_eq!(boot.kernel.calls[0].target, 0x82d083ac);
    assert!(boot.kernel.calls[0].completed);
    assert!(boot.kernel.calls[0].result.is_none());
    assert_eq!(boot.machine.reconstructed_blocks.len(), 1);
    assert_eq!(boot.machine.reconstructed_blocks[0].pc, 0x8240b0e8);
    assert_eq!(reconstructed_functions.len(), 1);
    let blocks: Vec<_> = boot.machine.reconstructed_blocks.iter().map(|b|json!({"pc":b.pc,"kind":b.kind,"address":b.address.0,"previous":b.previous,"result":b.result,"stored":b.stored})).collect();
    let mut report = json!({"format":"skate2-focused-native-ui-member-v1","status":"focused-original-member-completed","entry":0x8240b090_u32,"caller":"explicit development harness using original outer constructor arguments; not reached from game startup","guest_member_address":object,"member_and_guards_sha256":sha256(&bytes),"member_and_guards_bytes":bytes.to_vec(),"name_hash":name_hash,"independent_actual_name_full_result":actual_name_reference,"translated_original_instructions":budget-boot.machine.instruction_budget,"native_function_reconstructions":reconstructed_functions,"native_blocks":blocks,"kernel_calls":boot.kernel.calls,"reference_hash_cases":reference_cases,"reference_scope":"unchanged C++ helper body with isolated memory/condition adapters; stack-save helpers outside this result/status comparison; not original-console parity","reference_sha256":sha256(&fs::read(&args[2])?),"native_hash_stack_scratch_reproduced":false,"outer_singleton_complete":false,"native_flow_complete":false,"helper_resumed":false,"renderer_submission":false,"full_game_boot":false});
    macro_rules! source { ($label:literal,$path:literal) => { json!({"path":$label,"sha256":sha256(include_bytes!($path))}) }; }
    report["compiled_sources"] = json!([
        source!("harness", "main.rs"),
        source!("generated", "../generated.rs"),
        source!("lockfile", "../Cargo.lock"),
        source!(
            "crates/private_output.rs",
            "../../../crates/private_output.rs"
        ),
        source!(
            "crates/render-probe/src/lib.rs",
            "../../../crates/render-probe/src/lib.rs"
        ),
        source!(
            "crates/render-probe/src/ui_hash.rs",
            "../../../crates/render-probe/src/ui_hash.rs"
        ),
        source!(
            "crates/ppc-runtime/src/lib.rs",
            "../../../crates/ppc-runtime/src/lib.rs"
        ),
        source!(
            "crates/skate-runtime/src/lib.rs",
            "../../../crates/skate-runtime/src/lib.rs"
        ),
        source!(
            "crates/skate-runtime/src/synchronization.rs",
            "../../../crates/skate-runtime/src/synchronization.rs"
        ),
        source!(
            "crates/skate-runtime/src/counted_strings.rs",
            "../../../crates/skate-runtime/src/counted_strings.rs"
        ),
        source!(
            "crates/skate-runtime/src/named_objects.rs",
            "../../../crates/skate-runtime/src/named_objects.rs"
        ),
        source!(
            "crates/skate-runtime/src/virtual_memory.rs",
            "../../../crates/skate-runtime/src/virtual_memory.rs"
        ),
        source!(
            "crates/skate-runtime/src/time.rs",
            "../../../crates/skate-runtime/src/time.rs"
        ),
        source!(
            "crates/skate-runtime/src/tls.rs",
            "../../../crates/skate-runtime/src/tls.rs"
        ),
        source!(
            "crates/skate-import/src/lib.rs",
            "../../../crates/skate-import/src/lib.rs"
        ),
        source!(
            "crates/skate-import/src/loader.rs",
            "../../../crates/skate-import/src/loader.rs"
        ),
        source!(
            "crates/skate-import/src/xex_image.rs",
            "../../../crates/skate-import/src/xex_image.rs"
        )
    ]);
    report["native_executable_sha256"] = json!(sha256(&fs::read(std::env::current_exe()?)?));
    report["verified_xex_sha256"] = json!(sha256(&fs::read(&args[1])?));
    report["host"] = json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH});
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    file.write_all(serde_json::to_string_pretty(&report)?.as_bytes())?;
    file.sync_all()?;
    println!(
        "{}",
        json!({"status":report["status"],"instructions":report["translated_original_instructions"],"hash_reference_cases":reference_cases,"native_flow_complete":false})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hash_adapter_uses_low_word_of_sign_extended_guest_pointer() {
        let mut kernel = ppc_runtime::RejectServices;
        let mut services = UiServices {
            kernel: &mut kernel,
            reconstructed_functions: vec![],
        };
        let mut machine = Machine::default();
        machine
            .memory
            .map(GuestAddr(0x80001000), b"name".to_vec())
            .unwrap();
        machine.ctx.gpr[3] = 0xffff_ffff_8000_1000;
        machine.ctx.gpr[4] = 4;
        services.call(&mut machine, 0x827af300).unwrap();
        assert_eq!(
            services.reconstructed_functions[0]["input_address"],
            0x80001000_u32
        );
        assert_eq!(
            services.reconstructed_functions[0]["input_pointer_register"],
            0xffff_ffff_8000_1000_u64
        );
    }
    #[test]
    fn hash_adapter_invalidates_only_unmodeled_volatile_gprs() {
        let mut kernel = ppc_runtime::RejectServices;
        let mut services = UiServices {
            kernel: &mut kernel,
            reconstructed_functions: vec![],
        };
        let mut machine = Machine::default();
        machine
            .memory
            .map(GuestAddr(0x1000), b"name".to_vec())
            .unwrap();
        for (index, value) in machine.ctx.gpr.iter_mut().enumerate() {
            *value = index as u64 + 0x12340000;
        }
        machine.ctx.gpr[3] = 0x1000;
        machine.ctx.gpr[4] = 4;
        machine.ctx.lr = 0x12345678;
        machine.invalidate_gpr(5, 0x100); // Apparent seed is not an actual input.
        let before = machine.ctx.gpr;
        services.call(&mut machine, 0x827af300).unwrap();
        for register in std::iter::once(0).chain(4..=12) {
            assert!(!machine.gpr_known(register));
        }
        for register in [1, 2].into_iter().chain(13..32) {
            assert_eq!(machine.ctx.gpr[register], before[register]);
            assert!(machine.gpr_known(register));
        }
        assert!(machine.gpr_known(3));
        assert_eq!(machine.ctx.lr, 0x12345678);
        assert_eq!(
            machine.memory.read::<4>(GuestAddr(0x1000), 1).unwrap(),
            *b"name"
        );
        assert_eq!(services.reconstructed_functions.len(), 1);
    }
    #[test]
    fn hash_adapter_rejects_unknown_or_unmapped_input_without_effects() {
        let mut kernel = ppc_runtime::RejectServices;
        let mut services = UiServices {
            kernel: &mut kernel,
            reconstructed_functions: vec![],
        };
        for unknown in [false, true] {
            let mut machine = Machine::default();
            machine.ctx.gpr[3] = 0x1000;
            machine.ctx.gpr[4] = 4;
            machine.ctx.cr = 0x12345678;
            machine.ctx.xer = 0xe0000000;
            machine.ctx.ctr = 0xabcd;
            if unknown {
                machine.invalidate_gpr(4, 0x100);
            }
            let before = machine.ctx.gpr;
            assert!(services.call(&mut machine, 0x827af300).is_err());
            assert_eq!(machine.ctx.gpr, before);
            assert_eq!(machine.ctx.cr, 0x12345678);
            assert_eq!(machine.ctx.xer, 0xe0000000);
            assert_eq!(machine.ctx.ctr, 0xabcd);
            assert!(services.reconstructed_functions.is_empty());
        }
    }
}
