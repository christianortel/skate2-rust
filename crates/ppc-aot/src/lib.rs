//! Strict, intentionally small, ahead-of-time PowerPC -> Rust source emitter.
//! Input is a mapped big-endian guest image, never pseudocode or generated C++.
#![forbid(unsafe_code)]
use std::collections::BTreeSet;
use std::fmt::Write;

#[derive(Clone, Copy, Debug)]
pub struct Function {
    pub address: u32,
    pub instructions: usize,
}

fn error(pc: u32, word: u32) -> String {
    format!("unsupported instruction at {pc:08x}: {word:08x}; no output emitted")
}

pub fn emit(image: &[u8], base: u32, functions: &[Function]) -> Result<String, String> {
    let starts: BTreeSet<_> = functions.iter().map(|f| f.address).collect();
    if functions.is_empty() || starts.len() != functions.len() {
        return Err("empty or duplicate function inventory".into());
    }
    let mut intervals = Vec::new();
    for f in functions {
        let length = f
            .instructions
            .checked_mul(4)
            .ok_or("function length overflow")?;
        let end = u64::from(f.address) + length as u64;
        if f.address % 4 != 0 || length == 0 || end > 1_u64 << 32 {
            return Err("invalid function range".into());
        }
        if intervals
            .iter()
            .any(|&(a, b)| u64::from(f.address) < b && end > a)
        {
            return Err("overlapping function inventory".into());
        }
        intervals.push((u64::from(f.address), end));
    }
    let mut output = String::from(
        "// PRIVATE: generated from user-owned executable; review distribution separately.\nuse ppc_runtime::{Fault,GuestAddr,Machine,exact_fadds,exact_lfs,exact_stfs};\npub fn dispatch(m: &mut Machine, target: u32) -> Result<(),Fault> {\n m.enter(target)?;\n match target {\n",
    );
    for f in functions {
        writeln!(output, " 0x{:08x} => f_{:08x}(m),", f.address, f.address).unwrap();
    }
    output.push_str(" _ => Err(Fault::UnsupportedTarget(target)),\n }\n}\n");
    for f in functions {
        let offset = f
            .address
            .checked_sub(base)
            .ok_or("function below mapped base")? as usize;
        let length = f
            .instructions
            .checked_mul(4)
            .ok_or("function length overflow")?;
        let bytes = image
            .get(offset..offset.checked_add(length).ok_or("image range overflow")?)
            .ok_or("function outside mapped image")?;
        writeln!(
            output,
            "fn f_{:08x}(m: &mut Machine) -> Result<(),Fault> {{\n let expected_return = (m.ctx.lr as u32) & !3;",
            f.address
        )
        .unwrap();
        let mut terminated = false;
        for (i, bytes) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let pc = f.address + (i as u32) * 4;
            let w = u32::from_be_bytes(*bytes);
            if terminated {
                return Err(format!("instructions after terminator at {pc:08x}"));
            }
            let d = ((w >> 21) & 31) as usize;
            let a = ((w >> 16) & 31) as usize;
            let b = ((w >> 11) & 31) as usize;
            let imm = w as u16 as i16 as i64;
            let xo = (w >> 1) & 1023;
            writeln!(output, " // {pc:08x}: {w:08x}").unwrap();
            let line = match w >> 26 {
                14 | 15 => {
                    let imm = if w >> 26 == 15 { imm << 16 } else { imm };
                    let base = if a == 0 {
                        "0_u64".into()
                    } else {
                        format!("m.ctx.gpr[{a}]")
                    };
                    format!("m.ctx.gpr[{d}] = {base}.wrapping_add({imm}_i64 as u64);")
                }
                32 => format!("m.ctx.gpr[{d}] = u64::from(m.memory.load_u32(m.ea({a},{imm}))?);"),
                36 => format!("m.memory.store_u32(m.ea({a},{imm}), m.ctx.gpr[{d}] as u32)?;"),
                37 if a != 0 => format!(
                    "let ea = m.ea({a},{imm}); m.memory.store_u32(ea, m.ctx.gpr[{d}] as u32)?; m.ctx.gpr[{a}] = u64::from(ea.0);"
                ),
                48 => format!(
                    "m.ctx.fpr[{d}] = exact_lfs(m.memory.load_u32(m.ea({a},{imm}))?,m.ctx.fpscr)?;"
                ),
                52 => format!(
                    "m.memory.store_u32(m.ea({a},{imm}), exact_stfs(m.ctx.fpr[{d}],m.ctx.fpscr)?)?;"
                ),
                59 if xo & 31 == 21 && (w & 1) == 0 && ((w >> 6) & 31) == 0 => format!(
                    "m.ctx.fpr[{d}] = exact_fadds(m.ctx.fpr[{a}],m.ctx.fpr[{b}],m.ctx.fpscr)?;"
                ),
                31 if xo == 266 && w & 1 == 0 => {
                    format!("m.ctx.gpr[{d}] = m.ctx.gpr[{a}].wrapping_add(m.ctx.gpr[{b}]);")
                }
                31 if xo == 339 && w & 1 == 0 => {
                    let spr = ((w >> 16) & 31) | ((w >> 6) & 0x3e0);
                    match spr {
                        8 => format!("m.ctx.gpr[{d}] = m.ctx.lr;"),
                        9 => format!("m.ctx.gpr[{d}] = m.ctx.ctr;"),
                        _ => return Err(error(pc, w)),
                    }
                }
                31 if xo == 467 && w & 1 == 0 => {
                    let spr = ((w >> 16) & 31) | ((w >> 6) & 0x3e0);
                    match spr {
                        8 => format!("m.ctx.lr = m.ctx.gpr[{d}];"),
                        9 => format!("m.ctx.ctr = m.ctx.gpr[{d}];"),
                        _ => return Err(error(pc, w)),
                    }
                }
                // A deliberately narrow MD-form: rldicl RA,RS,0,32 (clrldi).
                30 if (w & 0x0000_ffff) == 0x20 => {
                    format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}] & 0xffff_ffff;")
                }
                18 => {
                    let disp = (((w & 0x03ff_fffc) as i32) << 6) >> 6;
                    let target = if w & 2 != 0 {
                        disp as u32
                    } else {
                        pc.wrapping_add(disp as u32)
                    };
                    if !starts.contains(&target) {
                        return Err(format!("unresolved direct target {target:08x} at {pc:08x}"));
                    }
                    if w & 1 == 1 {
                        format!(
                            "m.ctx.lr = 0x{:08x}; dispatch(m,0x{target:08x})?;",
                            pc.wrapping_add(4)
                        )
                    } else {
                        terminated = true;
                        format!("m.check_return_to(expected_return)?; dispatch(m,0x{target:08x})")
                    }
                }
                19 if w == 0x4e80_0020 => {
                    terminated = true;
                    "m.check_return_to(expected_return)".into()
                }
                19 if w == 0x4e80_0420 => {
                    terminated = true;
                    "m.check_return_to(expected_return)?; dispatch(m,(m.ctx.ctr as u32) & !3)"
                        .into()
                }
                4 if w & 0x7ff == 780 && b == 0 => {
                    let simm = ((a as i8) << 3) >> 3;
                    format!("m.ctx.vr[{d}] = [{simm}_i8 as u8;16];")
                }
                4 if w & 0x7ff == 1024 => format!(
                    "for lane in 0..16 {{ m.ctx.vr[{d}][lane] = m.ctx.vr[{a}][lane].wrapping_sub(m.ctx.vr[{b}][lane]); }}"
                ),
                31 if xo == 6 && w & 1 == 0 => format!(
                    "let shift = (m.indexed_ea({a},{b}).0 & 15) as u8; for lane in 0..16 {{ m.ctx.vr[{d}][lane] = shift + lane as u8; }}"
                ),
                4 if w & 3 == 3 && (w >> 4) & 127 == 28 => {
                    let v = d | (((w >> 2) & 3) as usize * 32);
                    format!(
                        "let ea = GuestAddr(m.indexed_ea({a},{b}).0 & !15); m.memory.write(ea,m.ctx.vr[{v}],16)?;"
                    )
                }
                _ => return Err(error(pc, w)),
            };
            writeln!(output, " {line}").unwrap();
        }
        if !terminated {
            return Err(format!(
                "function {:08x} has no terminal return/tail call",
                f.address
            ));
        }
        output.push_str("}\n");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundary_link_address_rejects_incomplete_function_without_panicking() {
        let result = emit(
            &0x48000001_u32.to_be_bytes(),
            0xfffffffc,
            &[Function {
                address: 0xfffffffc,
                instructions: 1,
            }],
        );
        assert!(result.unwrap_err().contains("no terminal"));
    }
    #[test]
    fn reject_unknown_and_partial_function() {
        assert!(
            emit(
                &[0; 4],
                0,
                &[Function {
                    address: 0,
                    instructions: 1
                }]
            )
            .unwrap_err()
            .contains("unsupported")
        );
        assert!(
            emit(
                &0x3860_0001_u32.to_be_bytes(),
                0,
                &[Function {
                    address: 0,
                    instructions: 1
                }]
            )
            .unwrap_err()
            .contains("no terminal")
        );
    }
    #[test]
    fn reject_unresolved_call_before_output() {
        assert!(
            emit(
                &0x4800_0009_u32.to_be_bytes(),
                0,
                &[Function {
                    address: 0,
                    instructions: 1
                }]
            )
            .unwrap_err()
            .contains("unresolved")
        );
    }
    #[test]
    fn reject_duplicate_overlapping_and_truncated_inventory() {
        let f = Function {
            address: 0,
            instructions: 1,
        };
        assert!(emit(&[0; 4], 0, &[f, f]).is_err());
        assert!(
            emit(
                &[0; 4],
                0,
                &[Function {
                    address: 0,
                    instructions: 2
                }]
            )
            .is_err()
        );
        assert!(
            emit(
                &[0; 16],
                0,
                &[
                    Function {
                        address: 0,
                        instructions: 3
                    },
                    Function {
                        address: 4,
                        instructions: 1
                    }
                ]
            )
            .is_err()
        );
    }
    #[test]
    fn output_is_native_statements_without_opcode_loop() {
        let code = [0x3860_ffff_u32, 0x4e80_0020];
        let bytes: Vec<_> = code.iter().flat_map(|w| w.to_be_bytes()).collect();
        let result = emit(
            &bytes,
            0,
            &[Function {
                address: 0,
                instructions: 2,
            }],
        )
        .unwrap();
        assert!(result.contains("wrapping_add(-1_i64 as u64)"));
        assert!(!result.contains("match opcode"));
    }
}
