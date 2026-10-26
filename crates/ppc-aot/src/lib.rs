//! Strict, intentionally small, ahead-of-time PowerPC -> Rust source emitter.
//! Input is a mapped big-endian guest image, never pseudocode or generated C++.
#![forbid(unsafe_code)]
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
mod control;
mod effects;
mod native_block;

#[derive(Default)]
pub struct EmitOptions<'a> {
    pub external_targets: &'a [u32],
    /// Explicit half-open holes in a bounded function inventory. Any reached
    /// branch/fallthrough into a hole faults; its bytes are never translated.
    pub excluded_ranges: &'a [(u32, u32)],
    /// Missing statically known code produces an explicit execution fault.
    /// This is only for reviewable, deliberately bounded boot inventories.
    pub allow_untranslated_edges: bool,
    /// In bounded mode only, an unsupported instruction becomes an unconditional
    /// fault at its original PC. No instruction effects or operand reads occur.
    /// Structural inventory/control errors remain generation errors.
    pub fault_unsupported_instructions: bool,
    /// Explicit starts of exact seven-word native atomic-increment blocks.
    /// Generic MSR/reservation opcodes remain unsupported.
    pub native_atomic_blocks: &'a [u32],
    /// Separate exact seven-word decrement idiom; increment opt-in cannot
    /// select this signed-immediate operation.
    pub native_decrement_blocks: &'a [u32],
    /// Separate exact six-word exchange idiom; never selected by increment opt-in.
    pub native_exchange_blocks: &'a [u32],
    /// Separate exact six-word LDARX/STDCX exchange, with distinct roles and
    /// canonical r13/L1 input. Runtime requires a real current-thread RAM lease.
    pub native_exchange64_blocks: &'a [u32],
    /// Separate exact seven-word register-add idiom. Increment/exchange
    /// opt-ins cannot select it, and all six register roles must be distinct.
    pub native_add_blocks: &'a [u32],
    /// Separate exact eleven-word compare/exchange idiom, including both
    /// successful conditional-store paths and the signed CR6 comparison.
    pub native_compare_exchange_blocks: &'a [u32],
    /// Explicit (BCTR site, same-function code target) pairs. Only exact,
    /// non-linking BCTR is accepted; unlisted dynamic targets fault. This is
    /// native CFG lowering, never a runtime instruction decoder.
    pub local_indirect_edges: &'a [(u32, u32)],
    /// Source-declared (PC, expected word) ADD. sites whose CR0 classification
    /// uses the signed low word. Only exact ADD Rc=1/OE=0 is admitted; the GPR
    /// result stays 64-bit and stale source words fail generation.
    /// Unannotated record forms retain their conservative dual-width knowledge.
    pub word_record_adds: &'a [(u32, u32)],
}

#[derive(Clone, Copy, Debug)]
pub struct Function {
    pub address: u32,
    pub instructions: usize,
}

fn error(pc: u32, word: u32) -> String {
    format!("unsupported instruction at {pc:08x}: {word:08x}; no output emitted")
}

enum InstructionError {
    Unsupported,
    InvalidControl(String),
}

fn floating_result(destination: usize, call: &str, integer_result: bool) -> String {
    let status = if integer_result {
        // FCTID/FCTIDZ leave classification architecturally undefined. Zero is only
        // its stored representation; the separate mask prevents a parity claim.
        "m.ctx.fpscr = status & !0x1f000; m.ctx.fpscr_unknown_mask |= 0x1f000;"
    } else {
        "m.ctx.fpscr = status; m.ctx.fpscr_unknown_mask &= !0x1f000;"
    };
    format!(
        "let (value,status) = {call}?; m.ctx.fpr[{destination}] = value; {status} m.set_fpr_integer_origin({destination},{integer_result});"
    )
}

// Prove the narrow shared stack-restore shape directly from machine words.
fn is_stack_restore(bytes: &[u8]) -> bool {
    let words: Vec<_> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_be_bytes(*b))
        .collect();
    if words.len() < 3 || words[words.len() - 3..] != [0x8181fff8, 0x7d8803a6, 0x4e800020] {
        return false;
    }
    words[..words.len() - 3].iter().all(|&w| {
        w >> 26 == 58 && w & 3 == 0 && (w >> 16) & 31 == 1 && (14..=31).contains(&((w >> 21) & 31))
    })
}

pub fn emit(image: &[u8], base: u32, functions: &[Function]) -> Result<String, String> {
    emit_with_options(image, base, functions, &EmitOptions::default())
}

pub fn emit_with_options(
    image: &[u8],
    base: u32,
    functions: &[Function],
    options: &EmitOptions<'_>,
) -> Result<String, String> {
    let starts: BTreeSet<_> = functions.iter().map(|f| f.address).collect();
    if functions.is_empty() || starts.len() != functions.len() {
        return Err("empty or duplicate function inventory".into());
    }
    let external: BTreeSet<_> = options.external_targets.iter().copied().collect();
    if options.fault_unsupported_instructions && !options.allow_untranslated_edges {
        return Err("instruction fault boundaries require bounded mode".into());
    }
    if !options.excluded_ranges.is_empty() && !options.allow_untranslated_edges {
        return Err("excluded code ranges require bounded mode".into());
    }
    for &(a, b) in options.excluded_ranges {
        if a >= b || a % 4 != 0 || b % 4 != 0 {
            return Err("invalid excluded code range".into());
        }
    }
    if external.len() != options.external_targets.len()
        || external.iter().any(|a| a % 4 != 0 || starts.contains(a))
    {
        return Err("invalid external target inventory".into());
    }
    let mut intervals = Vec::new();
    let mut untranslated_instructions = BTreeMap::new();
    for f in functions {
        let length = f
            .instructions
            .checked_mul(4)
            .ok_or("function length overflow")?;
        let end = u64::from(f.address) + length as u64;
        if f.address % 4 != 0 || length == 0 || end > 1_u64 << 32 {
            return Err("invalid function range".into());
        }
        if intervals.iter().any(|&(a, b)| {
            u64::from(f.address) < b && end > a && !(options.allow_untranslated_edges && end == b)
        }) {
            return Err("overlapping function inventory".into());
        }
        intervals.push((u64::from(f.address), end));
    }
    let mut native_blocks: BTreeMap<u32, native_block::Operation> = BTreeMap::new();
    for (pc, kind) in options
        .native_atomic_blocks
        .iter()
        .map(|&pc| (pc, native_block::Kind::Increment))
        .chain(
            options
                .native_decrement_blocks
                .iter()
                .map(|&pc| (pc, native_block::Kind::Decrement)),
        )
        .chain(
            options
                .native_exchange_blocks
                .iter()
                .map(|&pc| (pc, native_block::Kind::Exchange)),
        )
        .chain(
            options
                .native_exchange64_blocks
                .iter()
                .map(|&pc| (pc, native_block::Kind::Exchange64)),
        )
        .chain(
            options
                .native_add_blocks
                .iter()
                .map(|&pc| (pc, native_block::Kind::Add)),
        )
        .chain(
            options
                .native_compare_exchange_blocks
                .iter()
                .map(|&pc| (pc, native_block::Kind::CompareExchange)),
        )
    {
        let size = kind.words() * 4;
        let end = u64::from(pc) + size as u64;
        if !options.allow_untranslated_edges
            || pc % 4 != 0
            || end > 1_u64 << 32
            || intervals
                .iter()
                .filter(|&&(a, b)| u64::from(pc) >= a && end <= b)
                .count()
                != 1
            || options
                .excluded_ranges
                .iter()
                .any(|&(a, b)| u64::from(pc) < u64::from(b) && end > u64::from(a))
            || native_blocks.iter().any(|(&a, block)| {
                u64::from(pc) < u64::from(a) + block.words() as u64 * 4 && end > u64::from(a)
            })
        {
            return Err(format!("invalid native block inventory at {pc:08x}"));
        }
        let offset = pc
            .checked_sub(base)
            .ok_or("native block below mapped base")? as usize;
        let bytes = image
            .get(
                offset
                    ..offset
                        .checked_add(size)
                        .ok_or("native block range overflow")?,
            )
            .ok_or("native block outside mapped image")?;
        let words: Vec<_> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_be_bytes(*b))
            .collect();
        let block = kind
            .recognize(&words)
            .ok_or_else(|| format!("native atomic pattern mismatch at {pc:08x}"))?;
        native_blocks.insert(pc, block);
    }
    let interior = |pc: u32| {
        native_blocks
            .iter()
            .any(|(&a, block)| pc > a && u64::from(pc) < u64::from(a) + block.words() as u64 * 4)
    };
    if starts.iter().chain(&external).any(|&pc| interior(pc)) {
        return Err("declared target inside native reconstruction".into());
    }
    let mut word_record_adds = BTreeSet::new();
    for &(pc, expected_word) in options.word_record_adds {
        if pc % 4 != 0
            || !word_record_adds.insert(pc)
            || intervals
                .iter()
                .filter(|&&(a, b)| u64::from(pc) >= a && u64::from(pc) < b)
                .count()
                != 1
            || options
                .excluded_ranges
                .iter()
                .any(|&(a, b)| pc >= a && pc < b)
            || native_blocks.iter().any(|(&a, block)| {
                pc >= a && u64::from(pc) < u64::from(a) + block.words() as u64 * 4
            })
        {
            return Err(format!("invalid word-record ADD inventory at {pc:08x}"));
        }
        let offset = pc
            .checked_sub(base)
            .ok_or("word-record ADD below mapped base")? as usize;
        let bytes = image
            .get(
                offset
                    ..offset
                        .checked_add(4)
                        .ok_or("word-record ADD range overflow")?,
            )
            .ok_or("word-record ADD outside mapped image")?;
        let word = u32::from_be_bytes(bytes.try_into().expect("four-byte instruction"));
        if word != expected_word || word & 0xfc00_07ff != 0x7c00_0215 {
            return Err(format!(
                "word-record annotation requires ADD Rc=1/OE=0 at {pc:08x}"
            ));
        }
    }
    let mut local_indirect: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for &(site, target) in options.local_indirect_edges {
        let owners: Vec<_> = intervals
            .iter()
            .filter(|&&(a, b)| u64::from(site) >= a && u64::from(site) < b)
            .collect();
        if !options.allow_untranslated_edges
            || site % 4 != 0
            || target % 4 != 0
            || owners.len() != 1
            || !owners
                .first()
                .is_some_and(|&&(a, b)| u64::from(target) >= a && u64::from(target) < b)
            || interior(site)
            || interior(target)
            || options
                .excluded_ranges
                .iter()
                .any(|&(a, b)| (site >= a && site < b) || (target >= a && target < b))
        {
            return Err(format!(
                "invalid local indirect edge {site:08x}:{target:08x}"
            ));
        }
        let offset = site
            .checked_sub(base)
            .ok_or("local BCTR below mapped base")? as usize;
        let word = image
            .get(offset..offset.checked_add(4).ok_or("local BCTR range overflow")?)
            .ok_or("local BCTR outside mapped image")?;
        if word != 0x4e80_0420_u32.to_be_bytes()
            || !local_indirect.entry(site).or_default().insert(target)
        {
            return Err(format!(
                "invalid or duplicate local BCTR site {site:08x}:{target:08x}"
            ));
        }
    }
    // Only branches already verified inside the same native pattern may target
    // its interior. No ordinary code or different block may enter the middle.
    for f in functions {
        let offset = f
            .address
            .checked_sub(base)
            .ok_or("function below mapped base")? as usize;
        let bytes = image
            .get(
                offset
                    ..offset
                        .checked_add(f.instructions * 4)
                        .ok_or("image range overflow")?,
            )
            .ok_or("function outside mapped image")?;
        for (i, word) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let pc = f.address + i as u32 * 4;
            if options
                .excluded_ranges
                .iter()
                .any(|&(a, b)| pc >= a && pc < b)
            {
                continue;
            }
            let word = u32::from_be_bytes(*word);
            let target = control::branch_target(pc, word);
            let verified_internal_edge = native_blocks.iter().any(|(&start, block)| {
                let end = u64::from(start) + block.words() as u64 * 4;
                pc >= start && u64::from(pc) < end && target > start && u64::from(target) < end
            });
            if matches!(word >> 26, 16 | 18) && interior(target) && !verified_internal_edge {
                return Err(format!(
                    "direct edge enters native reconstruction at {pc:08x}"
                ));
            }
        }
    }
    let restoring: BTreeSet<_> = functions
        .iter()
        .filter_map(|f| {
            let offset = f.address.checked_sub(base)? as usize;
            let length = f.instructions.checked_mul(4)?;
            let bytes = image.get(offset..offset.checked_add(length)?)?;
            is_stack_restore(bytes).then_some(f.address)
        })
        .collect();
    let mut output = String::from(
        "// PRIVATE: generated from user-owned executable; review distribution separately.\nuse ppc_runtime::{Fault,GuestAddr,Machine,Services,RejectServices,exact_fadds,bounded_fdivs,exact_lfs,exact_stfs,bounded_fcfid,bounded_frsp,bounded_fmuls,bounded_fctidz,bounded_fadd,bounded_fsub,bounded_fsubs,bounded_fcmpu,fsel_nonnegative};\npub fn dispatch(m: &mut Machine, target: u32) -> Result<(),Fault> { dispatch_with_services(m,target,&mut RejectServices) }\npub fn dispatch_with_services(m: &mut Machine, target: u32, services: &mut dyn Services) -> Result<(),Fault> {\n let expected_return = (m.ctx.lr as u32) & !3; dispatch_expected(m,target,services,expected_return)\n}\nfn dispatch_expected(m:&mut Machine,target:u32,services:&mut dyn Services,expected_return:u32)->Result<(),Fault> {\n m.enter(target)?;\n match target {\n",
    );
    for f in functions {
        writeln!(
            output,
            " 0x{:08x} => f_{:08x}(m,services,expected_return),",
            f.address, f.address
        )
        .unwrap();
    }
    for address in &external {
        writeln!(output, " 0x{address:08x} => services.call(m,target),").unwrap();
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
            "#[allow(unreachable_code,unused_variables,unused_mut,unused_labels,clippy::needless_return,clippy::never_loop)]\nfn f_{:08x}(m: &mut Machine, services: &mut dyn Services, expected_return:u32) -> Result<(),Fault> {{\n let _ = &services;",
            f.address
        )
        .unwrap();
        let words: Vec<_> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_be_bytes(*b))
            .collect();
        let relevant: Vec<_> = options
            .excluded_ranges
            .iter()
            .copied()
            .filter(|&(a, b)| u64::from(a) < u64::from(f.address) + length as u64 && b > f.address)
            .collect();
        // Treat the verified operation as one fallthrough native block while
        // constructing control flow. Original words are retained for evidence.
        let mut layout_words = words.clone();
        for (&pc, block) in native_blocks.iter().filter(|&(&pc, _)| {
            pc >= f.address && u64::from(pc) < u64::from(f.address) + length as u64
        }) {
            let i = ((pc - f.address) / 4) as usize;
            layout_words[i..i + block.words()].fill(0x60000000);
        }
        let layout = if options.allow_untranslated_edges {
            let local_targets: BTreeSet<_> = local_indirect
                .iter()
                .filter(|&(&pc, _)| {
                    pc >= f.address && u64::from(pc) < u64::from(f.address) + length as u64
                })
                .flat_map(|(_, targets)| targets.iter().copied())
                .collect();
            control::Layout::bounded(f.address, &layout_words, &relevant, &local_targets)?
        } else {
            control::Layout::new(f.address, &layout_words)?
        };
        layout.open_root(&mut output);
        let mut terminated = false;
        for (i, bytes) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let pc = f.address + (i as u32) * 4;
            if !layout.is_code(pc) {
                continue;
            }
            if interior(pc) {
                continue;
            }
            let w = u32::from_be_bytes(*bytes);
            if terminated && !layout.is_target(pc) {
                return Err(format!("instructions after terminator at {pc:08x}"));
            }
            terminated = false;
            layout.before(pc, &mut output);
            if pc == f.address || layout.is_target(pc) {
                writeln!(output, " services.checkpoint(m,0x{pc:08x})?;").unwrap();
            }
            if let Some(block) = native_blocks.get(&pc) {
                writeln!(output, " // Audited native reconstruction at {pc:08x}: {} original words; no original-instruction steps.",block.words()).unwrap();
                for (j, word) in words[i..i + block.words()].iter().enumerate() {
                    writeln!(output, " // {:08x}: {word:08x}", pc + j as u32 * 4).unwrap();
                }
                writeln!(output, " {}", block.statement(pc)).unwrap();
                layout.after(pc + (block.words() as u32 - 1) * 4, &mut output);
                continue;
            }
            let d = ((w >> 21) & 31) as usize;
            let a = ((w >> 16) & 31) as usize;
            let b = ((w >> 11) & 31) as usize;
            let imm = w as u16 as i16 as i64;
            let xo = (w >> 1) & 1023;
            writeln!(output, " // {pc:08x}: {w:08x}").unwrap();
            writeln!(output, " m.step(0x{pc:08x})?;").unwrap();
            let lowered = (|| -> Result<String, InstructionError> {
                Ok(match w >> 26 {
                2 if d == 0 => String::new(),
                31 if w == 0x7c2004ac => format!("services.lightweight_barrier(m,0x{pc:08x})?;"),
                2 => format!(
                    "let signed = (m.ctx.gpr[{a}] as i64).cmp(&{imm}_i64); let unsigned = m.ctx.gpr[{a}].cmp(&({imm}_i64 as u64)); let conditions = (match signed {{ std::cmp::Ordering::Less => 16, std::cmp::Ordering::Greater => 8, std::cmp::Ordering::Equal => 4 }}) | (match unsigned {{ std::cmp::Ordering::Less => 2, std::cmp::Ordering::Greater => 1, std::cmp::Ordering::Equal => 0 }}); if conditions & {d} != 0 {{ return Err(Fault::GuestTrap {{ pc:0x{pc:08x}, word:0x{w:08x} }}); }}"
                ),
                3 => format!(
                    "m.trap_word_immediate(m.ctx.gpr[{a}],{imm}_i16,{d},0x{pc:08x},0x{w:08x})?;"
                ),
                7 => format!(
                    "m.ctx.gpr[{d}] = m.ctx.gpr[{a}].wrapping_mul({imm}_i64 as u64);"
                ),
                31 if xo == 235 => format!(
                    "m.ctx.gpr[{d}] = m.multiply_word(m.ctx.gpr[{a}],m.ctx.gpr[{b}],{})?;",
                    w & 1 != 0
                ),
                // PowerPC2.02 BookI p57 leaves MULHWU's upper32 destination bits
                // undefined. Choose zero deterministically; this does not assert
                // console upper-word parity. Rc forms remain unsupported.
                31 if xo == 11 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = (u64::from(m.ctx.gpr[{a}] as u32) * u64::from(m.ctx.gpr[{b}] as u32)) >> 32;"
                ),
                // PowerPC2.02 BookI p57: signed 64x64 product, high 64 bits.
                // Rc0 changes no special registers; the reserved OE bit and
                // unrequested recording form remain outside this exact match.
                31 if xo == 73 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = (((m.ctx.gpr[{a}] as i64 as i128) * (m.ctx.gpr[{b}] as i64 as i128)) >> 64) as u64;"
                ),
                31 if xo == 233 && w & 1 == 0 => {
                    format!("m.ctx.gpr[{d}] = m.ctx.gpr[{a}].wrapping_mul(m.ctx.gpr[{b}]);")
                }
                31 if xo == 986 && b == 0 && w & 1 == 0 => {
                    format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}] as i32 as i64 as u64;")
                }
                31 if xo == 986 && b == 0 && w & 1 != 0 => {
                    format!("let value = m.ctx.gpr[{d}] as i32 as i64 as u64; m.record_result(value)?; m.ctx.gpr[{a}] = value;")
                }
                31 if xo == 457 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = m.ctx.gpr[{a}].checked_div(m.ctx.gpr[{b}]).ok_or(Fault::UnsupportedIntegerState)?;"
                ),
                31 if xo == 489 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = (m.ctx.gpr[{a}] as i64).checked_div(m.ctx.gpr[{b}] as i64).ok_or(Fault::UnsupportedIntegerState)? as u64;"
                ),
                31 if xo == 459 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = u64::from((m.ctx.gpr[{a}] as u32).checked_div(m.ctx.gpr[{b}] as u32).ok_or(Fault::UnsupportedIntegerState)?);"
                ),
                31 if xo == 491 => format!(
                    "m.ctx.gpr[{d}] = m.divide_word(m.ctx.gpr[{a}],m.ctx.gpr[{b}],{})?;",
                    w & 1 != 0
                ),
                31 if [8, 10, 136, 138].contains(&xo) => {
                    let operation = if xo == 8 || xo == 136 {
                        "subtract_carry"
                    } else {
                        "add_carry"
                    };
                    format!(
                        "m.ctx.gpr[{d}] = m.{operation}(m.ctx.gpr[{a}],m.ctx.gpr[{b}],{},{})?;",
                        xo >= 128,
                        w & 1 != 0
                    )
                }
                31 if xo == 104 && b == 0 => {
                    let record = if w & 1 != 0 {
                        "m.record_result(value)?;"
                    } else {
                        ""
                    };
                    format!(
                        "let value = m.ctx.gpr[{a}].wrapping_neg(); {record} m.ctx.gpr[{d}] = value;"
                    )
                }
                31 if xo == 954 && b == 0 => {
                    let record = if w & 1 != 0 {
                        "m.record_result(value)?;"
                    } else {
                        ""
                    };
                    format!(
                        "let value = m.ctx.gpr[{d}] as i8 as i64 as u64; {record} m.ctx.gpr[{a}] = value;"
                    )
                }
                31 if xo == 922 && b == 0 => {
                    let record = if w & 1 != 0 {
                        "m.record_result(value)?;"
                    } else {
                        ""
                    };
                    format!(
                        "let value = m.ctx.gpr[{d}] as i16 as i64 as u64; {record} m.ctx.gpr[{a}] = value;"
                    )
                }
                31 if xo == 21 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = m.memory.load_u64(m.indexed_ea({a},{b}))?;"
                ),
                31 if xo == 23 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = u64::from(m.memory.load_u32_ram(m.indexed_ea({a},{b}))?);"
                ),
                31 if xo == 341 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = m.memory.load_u32_ram(m.indexed_ea({a},{b}))? as i32 as i64 as u64;"
                ),
                31 if xo == 534 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = u64::from(m.memory.load_u32_ram(m.indexed_ea({a},{b}))?.swap_bytes());"
                ),
                31 if xo == 87 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = u64::from(m.memory.read::<1>(m.indexed_ea({a},{b}),1)?[0]);"
                ),
                31 if xo == 279 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{d}] = u64::from(u16::from_be_bytes(m.memory.read(m.indexed_ea({a},{b}),2)?));"
                ),
                31 if xo == 24 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{a}] = u64::from((m.ctx.gpr[{d}] as u32).checked_shl((m.ctx.gpr[{b}] & 63) as u32).unwrap_or(0));"
                ),
                31 if xo == 539 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{a}] = m.ctx.gpr[{d}].checked_shr((m.ctx.gpr[{b}] & 127) as u32).unwrap_or(0);"
                ),
                31 if xo == 27 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{a}] = m.ctx.gpr[{d}].checked_shl((m.ctx.gpr[{b}] & 127) as u32).unwrap_or(0);"
                ),
                31 if xo == 536 && w & 1 == 0 => format!(
                    "m.ctx.gpr[{a}] = u64::from((m.ctx.gpr[{d}] as u32).checked_shr((m.ctx.gpr[{b}] & 63) as u32).unwrap_or(0));"
                ),
                31 if (w >> 2) & 511 == 413 && w & 1 == 0 => {
                    let shift = ((w >> 11) & 31) | ((w & 2) << 4);
                    format!("let source = m.ctx.gpr[{d}]; let value = ((source as i64) >> {shift}) as u64; let carry = source >> 63 != 0 && source & ((1_u64 << {shift}) - 1) != 0; m.ctx.xer = (m.ctx.xer & !0x20000000) | (u32::from(carry) << 29); m.ctx.gpr[{a}] = value;")
                }
                40 => format!(
                    "m.ctx.gpr[{d}] = u64::from(u16::from_be_bytes(m.memory.read(m.ea({a},{imm}),2)?));"
                ),
                42 => format!(
                    "m.ctx.gpr[{d}] = i16::from_be_bytes(m.memory.read(m.ea({a},{imm}),2)?) as i64 as u64;"
                ),
                31 if xo == 824 => format!(
                    "m.ctx.gpr[{a}] = m.shift_right_word(m.ctx.gpr[{d}],{b},{})?;",
                    w & 1 != 0
                ),
                31 if xo == 202 && b == 0 => format!(
                    "m.ctx.gpr[{d}] = m.add_zero_extended(m.ctx.gpr[{a}],{})?;",
                    w & 1 != 0
                ),
                31 if xo == 151 && w & 1 == 0 => {
                    format!("m.memory.store_u32(m.indexed_ea({a},{b}),m.ctx.gpr[{d}] as u32)?;")
                }
                31 if xo == 149 && w & 1 == 0 => {
                    format!("m.memory.store_u64(m.indexed_ea({a},{b}),m.ctx.gpr[{d}])?;")
                }
                31 if xo == 183 && a != 0 && w & 1 == 0 => format!(
                    "let ea = m.indexed_ea({a},{b}); let value = m.ctx.gpr[{d}] as u32; m.memory.store_u32(ea,value)?; m.ctx.gpr[{a}] = u64::from(ea.0);"
                ),
                31 if xo == 215 && w & 1 == 0 => {
                    format!("m.memory.write(m.indexed_ea({a},{b}),[m.ctx.gpr[{d}] as u8],1)?;")
                }
                31 if xo == 407 && w & 1 == 0 => {
                    format!("m.memory.write(m.indexed_ea({a},{b}),(m.ctx.gpr[{d}] as u16).to_be_bytes(),2)?;")
                }
                8 => format!("m.ctx.gpr[{d}] = m.subfic(m.ctx.gpr[{a}],{imm}_i16)?;"),
                12 | 13 => format!(
                    "m.ctx.gpr[{d}] = m.addic(m.ctx.gpr[{a}],{imm}_i16,{})?;",
                    w >> 26 == 13
                ),
                14 | 15 => {
                    let imm = if w >> 26 == 15 { imm << 16 } else { imm };
                    let base = if a == 0 {
                        "0_u64".into()
                    } else {
                        format!("m.ctx.gpr[{a}]")
                    };
                    format!("m.ctx.gpr[{d}] = {base}.wrapping_add({imm}_i64 as u64);")
                }
                32 => format!("m.ctx.gpr[{d}] = u64::from(m.memory.load_u32_ram(m.ea({a},{imm}))?);"),
                33 if a != 0 && a != d => format!(
                    "let ea = m.ea({a},{imm}); let value = m.memory.load_u32(ea)?; m.ctx.gpr[{d}] = u64::from(value); m.ctx.gpr[{a}] = u64::from(ea.0);"
                ),
                34 => format!(
                    "m.ctx.gpr[{d}] = u64::from(m.memory.read::<1>(m.ea({a},{imm}),1)?[0]);"
                ),
                36 => format!("m.memory.store_u32_ram(m.ea({a},{imm}), m.ctx.gpr[{d}] as u32)?;"),
                35 if a != 0 && a != d => format!(
                    "let ea = m.ea({a},{imm}); let value = m.memory.read::<1>(ea,1)?[0]; m.ctx.gpr[{d}] = u64::from(value); m.ctx.gpr[{a}] = u64::from(ea.0);"
                ),
                38 => format!("m.memory.write(m.ea({a},{imm}),[m.ctx.gpr[{d}] as u8],1)?;"),
                44 => format!(
                    "m.memory.write(m.ea({a},{imm}),(m.ctx.gpr[{d}] as u16).to_be_bytes(),2)?;"
                ),
                39 if a != 0 => format!(
                    "let ea = m.ea({a},{imm}); m.memory.write(ea,[m.ctx.gpr[{d}] as u8],1)?; m.ctx.gpr[{a}] = u64::from(ea.0);"
                ),
                58 if w & 3 == 0 => {
                    format!("m.ctx.gpr[{d}] = m.memory.load_u64_ram(m.ea({a},{imm}))?;")
                }
                58 if w & 3 == 2 => format!(
                    "m.ctx.gpr[{d}] = m.memory.load_u32_ram(m.ea({a},{}))? as i32 as i64 as u64;",
                    imm & !3
                ),
                50 => {
                    format!(
                        "m.ctx.fpr[{d}] = f64::from_bits(m.memory.load_u64(m.ea({a},{imm}))?); m.set_fpr_integer_origin({d},false);"
                    )
                }
                54 => format!("m.memory.store_u64(m.ea({a},{imm}),m.ctx.fpr[{d}].to_bits())?;"),
                62 if w & 3 == 0 => format!("m.memory.store_u64_ram(m.ea({a},{imm}),m.ctx.gpr[{d}])?;"),
                58 if w & 3 == 1 && a != 0 && a != d => format!(
                    "let ea = m.ea({a},{}); let value = m.memory.load_u64(ea)?; m.ctx.gpr[{d}] = value; m.ctx.gpr[{a}] = u64::from(ea.0);",
                    imm & !3
                ),
                62 if w & 3 == 1 && a != 0 => format!(
                    "let ea = m.ea({a},{}); m.memory.store_u64(ea,m.ctx.gpr[{d}])?; m.ctx.gpr[{a}] = u64::from(ea.0);",
                    imm & !3
                ),
                10 | 11 if w & 0x0040_0000 == 0 => {
                    let field = (w >> 23) & 7;
                    let signed = w >> 26 == 11;
                    if w & 0x0020_0000 != 0 {
                        let operand = if signed {
                            imm as u64
                        } else {
                            u64::from(w & 0xffff)
                        };
                        format!(
                            "m.compare_doubleword({field},m.ctx.gpr[{a}],0x{operand:016x},{signed});"
                        )
                    } else {
                        let operand = if signed { imm as u32 } else { w & 0xffff };
                        format!(
                            "m.compare_word({field},m.ctx.gpr[{a}] as u32,0x{operand:08x},{signed});"
                        )
                    }
                }
                24..=27 => {
                    let op = if w >> 26 >= 26 { "^" } else { "|" };
                    let operand = (w & 0xffff) << if matches!(w >> 26, 25 | 27) { 16 } else { 0 };
                    if a == d {
                        format!("m.ctx.gpr[{a}] {op}= {operand}_u64;")
                    } else {
                        format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}] {op} {operand}_u64;")
                    }
                }
                28 => format!(
                    "let value = m.ctx.gpr[{d}] & {}_u64; m.record_result(value)?; m.ctx.gpr[{a}] = value;",
                    w & 0xffff
                ),
                20 | 21 => {
                    let sh = (w >> 11) & 31;
                    let mb = (w >> 6) & 31;
                    let me = (w >> 1) & 31;
                    let mut mask = 0_u32;
                    for bit in 0..32 {
                        if (mb <= me && bit >= mb && bit <= me)
                            || (mb > me && (bit >= mb || bit <= me))
                        {
                            mask |= 1 << (31 - bit);
                        }
                    }
                    let record = if w & 1 != 0 {
                        "m.record_result(value)?;"
                    } else {
                        ""
                    };
                    // ROTL32 duplicates the low word across 64 bits. MASK uses
                    // MB+32..ME+32; a wrapped mask includes the upper word.
                    if w >> 26 == 20 || mb > me {
                        let mask =
                            u64::from(mask) | if mb > me { 0xffff_ffff_0000_0000 } else { 0 };
                        let value = if w >> 26 == 20 {
                            format!(
                                "((rotated | (rotated << 32)) & 0x{mask:016x}_u64) | (m.ctx.gpr[{a}] & 0x{:016x}_u64)",
                                !mask
                            )
                        } else {
                            format!("(rotated | (rotated << 32)) & 0x{mask:016x}_u64")
                        };
                        format!(
                            "let rotated = u64::from((m.ctx.gpr[{d}] as u32).rotate_left({sh})); let value = {value}; {record} m.ctx.gpr[{a}] = value;"
                        )
                    } else {
                        let masked = if mask == u32::MAX {
                            format!("(m.ctx.gpr[{d}] as u32).rotate_left({sh})")
                        } else {
                            format!("(m.ctx.gpr[{d}] as u32).rotate_left({sh}) & 0x{mask:08x}")
                        };
                        format!("let value = u64::from({masked}); {record} m.ctx.gpr[{a}] = value;")
                    }
                }
                37 if a != 0 => format!(
                    "let ea = m.ea({a},{imm}); m.memory.store_u32(ea, m.ctx.gpr[{d}] as u32)?; m.ctx.gpr[{a}] = u64::from(ea.0);"
                ),
                48 => format!(
                    "m.ctx.fpr[{d}] = exact_lfs(m.memory.load_u32(m.ea({a},{imm}))?,m.ctx.fpscr)?; m.set_fpr_integer_origin({d},false);"
                ),
                52 => format!(
                    "m.memory.store_u32(m.ea({a},{imm}), exact_stfs(m.ctx.fpr[{d}],m.ctx.fpscr)?)?;"
                ),
                59 if xo & 31 == 21 && (w & 1) == 0 && ((w >> 6) & 31) == 0 => floating_result(
                    d,
                    &format!("exact_fadds(m.ctx.fpr[{a}],m.ctx.fpr[{b}],m.ctx.fpscr)"),
                    false,
                ),
                59 if xo & 31 == 20 && w & 1 == 0 && ((w >> 6) & 31) == 0 => floating_result(
                    d,
                    &format!("bounded_fsubs(m.ctx.fpr[{a}],m.ctx.fpr[{b}],m.ctx.fpscr)"),
                    false,
                ),
                59 if xo & 31 == 18 && (w & 1) == 0 && ((w >> 6) & 31) == 0 => floating_result(
                    d,
                    &format!("bounded_fdivs(m.ctx.fpr[{a}],m.ctx.fpr[{b}],m.ctx.fpscr)"),
                    false,
                ),
                59 if xo & 31 == 25 && w & 1 == 0 && b == 0 => {
                    let c = (w >> 6) & 31;
                    floating_result(
                        d,
                        &format!("bounded_fmuls(m.ctx.fpr[{a}],m.ctx.fpr[{c}],m.ctx.fpscr)"),
                        false,
                    )
                }
                59 if xo & 31 == 28 && w & 1 == 0 => {
                    let c = (w >> 6) & 31;
                    floating_result(d, &format!("ppc_runtime::bounded_fmsubs(m.ctx.fpr[{a}],m.ctx.fpr[{c}],m.ctx.fpr[{b}],m.ctx.fpscr)"), false)
                }
                59 if xo & 31 == 29 && w & 1 == 0 => {
                    let c = (w >> 6) & 31;
                    floating_result(
                        d,
                        &format!("ppc_runtime::bounded_fmadds(m.ctx.fpr[{a}],m.ctx.fpr[{c}],m.ctx.fpr[{b}],m.ctx.fpscr)"),
                        false,
                    )
                }
                63 if xo == 814 && w & 1 == 0 && a == 0 => floating_result(
                    d, &format!("ppc_runtime::bounded_fctid(m.ctx.fpr[{b}],m.ctx.fpscr)"), true
                ),
                63 if [18,25,28,29,30].contains(&(xo & 31)) && w & 1 == 0
                    && (xo & 31 != 25 || b == 0) && (xo & 31 != 18 || (w >> 6) & 31 == 0) => {
                    let c = (w >> 6) & 31;
                    let call = match xo & 31 {
                        18 => format!("ppc_runtime::bounded_fdiv(m.ctx.fpr[{a}],m.ctx.fpr[{b}],m.ctx.fpscr)"),
                        25 => format!("ppc_runtime::bounded_fmul(m.ctx.fpr[{a}],m.ctx.fpr[{c}],m.ctx.fpscr)"),
                        operation => {
                            let name = match operation {28 => "bounded_fmsub",29 => "bounded_fmadd",_ => "bounded_fnmsub"};
                            format!("ppc_runtime::{name}(m.ctx.fpr[{a}],m.ctx.fpr[{c}],m.ctx.fpr[{b}],m.ctx.fpscr)")
                        }
                    };
                    floating_result(d, &call, false)
                }
                63 if [12, 815, 846].contains(&xo) && w & 1 == 0 && a == 0 => {
                    let name = match xo {
                        12 => "bounded_frsp",
                        815 => "bounded_fctidz",
                        _ => "bounded_fcfid",
                    };
                    floating_result(d, &format!("{name}(m.ctx.fpr[{b}],m.ctx.fpscr)"), xo == 815)
                }
                63 if xo == 0 && w & 1 == 0 && d & 3 == 0 => {
                    let field = d >> 2;
                    format!(
                        "let (code,status) = bounded_fcmpu(m.ctx.fpr[{a}],m.ctx.fpr[{b}],m.ctx.fpscr)?; m.set_cr_field({field},u32::from(code)); m.ctx.fpscr = status; m.ctx.fpscr_unknown_mask &= !0xf000;"
                    )
                }
                63 if [20, 21].contains(&(xo & 31)) && w & 1 == 0 && ((w >> 6) & 31) == 0 => {
                    let name = if xo & 31 == 20 {
                        "bounded_fsub"
                    } else {
                        "bounded_fadd"
                    };
                    floating_result(
                        d,
                        &format!("{name}(m.ctx.fpr[{a}],m.ctx.fpr[{b}],m.ctx.fpscr)"),
                        false,
                    )
                }
                // PowerPC2.02 BookI4.6.4: FMR copies all64 bits, including
                // NaN payloads, and leaves FPSCR/CR untouched when Rc is zero.
                63 if xo == 72 && w & 1 == 0 && a == 0 => {
                    format!(
                        "let integer = m.fpr_has_integer_origin({b}); let bits = m.ctx.fpr[{b}].to_bits(); m.ctx.fpr[{d}] = f64::from_bits(bits); m.set_fpr_integer_origin({d},integer);"
                    )
                }
                63 if [40, 264].contains(&xo) && w & 1 == 0 && a == 0 => {
                    let operation = if xo == 40 {
                        "^ 0x8000000000000000"
                    } else {
                        "& 0x7fffffffffffffff"
                    };
                    format!(
                        "let integer = m.fpr_has_integer_origin({b}); m.ctx.fpr[{d}] = f64::from_bits(m.ctx.fpr[{b}].to_bits() {operation}); m.set_fpr_integer_origin({d},integer);"
                    )
                }
                63 if xo & 31 == 23 && w & 1 == 0 => {
                    let c = (w >> 6) & 31;
                    format!(
                        "let source = if fsel_nonnegative(m.ctx.fpr[{a}]) {{ {c} }} else {{ {b} }}; let integer = m.fpr_has_integer_origin(source); m.ctx.fpr[{d}] = m.ctx.fpr[source]; m.set_fpr_integer_origin({d},integer);"
                    )
                }
                31 if xo == 535 && w & 1 == 0 => format!(
                    "m.ctx.fpr[{d}] = exact_lfs(m.memory.load_u32(m.indexed_ea({a},{b}))?,m.ctx.fpscr)?; m.set_fpr_integer_origin({d},false);"
                ),
                31 if xo == 663 && w & 1 == 0 => format!(
                    "m.memory.store_u32(m.indexed_ea({a},{b}), exact_stfs(m.ctx.fpr[{d}],m.ctx.fpscr)?)?;"
                ),
                31 if xo == 983 && w & 1 == 0 => {
                    format!("m.store_fpr_word({d},m.indexed_ea({a},{b}))?;")
                }
                31 if xo == 266 => {
                    let record = if word_record_adds.contains(&pc) {
                        "m.compare_word(0,value as u32,0,true);"
                    } else if w & 1 != 0 {
                        "m.record_result(value)?;"
                    } else {
                        ""
                    };
                    format!("let value = m.ctx.gpr[{a}].wrapping_add(m.ctx.gpr[{b}]); {record} m.ctx.gpr[{d}] = value;")
                }
                31 if xo == 40 => {
                    let record = if w & 1 != 0 {
                        "m.record_result(value)?;"
                    } else {
                        ""
                    };
                    format!(
                        "let value = m.ctx.gpr[{b}].wrapping_sub(m.ctx.gpr[{a}]); {record} m.ctx.gpr[{d}] = value;"
                    )
                }
                31 if (xo == 278 || xo == 246) && d == 0 && w & 1 == 0 => {
                    "// Architecturally optional cache touch hint; no architectural data result."
                        .into()
                }
                31 if xo == 28 && w & 1 == 0 => {
                    format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}] & m.ctx.gpr[{b}];")
                }
                31 if xo == 28 && w & 1 != 0 => {
                    format!("let value = m.ctx.gpr[{d}] & m.ctx.gpr[{b}]; m.record_result(value)?; m.ctx.gpr[{a}] = value;")
                }
                31 if xo == 412 && w & 1 == 0 => {
                    format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}] | !m.ctx.gpr[{b}];")
                }
                31 if (xo == 60 || xo == 316) && w & 1 == 0 => {
                    let op = if xo == 60 { "& !" } else { "^" };
                    format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}] {op} m.ctx.gpr[{b}];")
                }
                31 if xo == 124 => {
                    let record = if w & 1 != 0 { "m.record_result(value)?;" } else { "" };
                    let value = if d == b { format!("!m.ctx.gpr[{d}]") } else { format!("!(m.ctx.gpr[{d}] | m.ctx.gpr[{b}])") };
                    format!("let value = {value}; {record} m.ctx.gpr[{a}] = value;")
                }
                31 if xo == 444 && w & 1 != 0 => {
                    format!(
                        "let value = m.ctx.gpr[{d}] | m.ctx.gpr[{b}]; m.record_result(value)?; m.ctx.gpr[{a}] = value;"
                    )
                }
                31 if xo == 444 && w & 1 == 0 => {
                    if d == b && a == d {
                        "// Register move to itself.".into()
                    } else if d == b {
                        format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}];")
                    } else {
                        format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}] | m.ctx.gpr[{b}];")
                    }
                }
                31 if xo == 26 && w & 1 == 0 && b == 0 => {
                    format!("m.ctx.gpr[{a}] = u64::from((m.ctx.gpr[{d}] as u32).leading_zeros());")
                }
                31 if xo == 58 && w & 1 == 0 && b == 0 => {
                    format!("m.ctx.gpr[{a}] = u64::from(m.ctx.gpr[{d}].leading_zeros());")
                }
                31 if (xo == 0 || xo == 32) && w & 0x0040_0001 == 0 => {
                    if w & 0x0020_0000 != 0 {
                        format!(
                            "m.compare_doubleword({},m.ctx.gpr[{a}],m.ctx.gpr[{b}],{});",
                            (w >> 23) & 7,
                            xo == 0
                        )
                    } else {
                        format!(
                            "m.compare_word({},m.ctx.gpr[{a}] as u32,m.ctx.gpr[{b}] as u32,{});",
                            (w >> 23) & 7,
                            xo == 0
                        )
                    }
                }
                31 if xo == 371
                    && w & 1 == 0
                    && (((w >> 16) & 31) | ((w >> 6) & 0x3e0)) == 268 =>
                {
                    format!("let value = services.read_timebase(m,0x{pc:08x})?; m.ctx.gpr[{d}] = value;")
                }
                31 if xo == 339 && w & 1 == 0 => {
                    let spr = ((w >> 16) & 31) | ((w >> 6) & 0x3e0);
                    match spr {
                        8 => format!("m.ctx.gpr[{d}] = m.ctx.lr;"),
                        9 => format!("m.ctx.gpr[{d}] = m.ctx.ctr;"),
                        _ => return Err(InstructionError::Unsupported),
                    }
                }
                31 if xo == 467 && w & 1 == 0 => {
                    let spr = ((w >> 16) & 31) | ((w >> 6) & 0x3e0);
                    match spr {
                        8 => format!("m.ctx.lr = m.ctx.gpr[{d}];"),
                        9 => format!("m.ctx.ctr = m.ctx.gpr[{d}];"),
                        _ => return Err(InstructionError::Unsupported),
                    }
                }
                // MD-form RLDICL. The high SH and MB bits are split from
                // their low five bits; bit numbering in MASK is MSB-first.
                30 if w & 0x1c == 0 => {
                    let shift = ((w >> 11) & 31) | ((w & 2) << 4);
                    let begin = ((w >> 6) & 31) | (w & 32);
                    let mask = u64::MAX >> begin;
                    let record = if w & 1 != 0 { "m.record_result(value)?;" } else { "" };
                    let rotated = format!("m.ctx.gpr[{d}].rotate_left({shift})");
                    let value = if mask == u64::MAX { rotated } else { format!("{rotated} & 0x{mask:016x}_u64") };
                    format!("let value = {value}; {record} m.ctx.gpr[{a}] = value;")
                }
                // MD-form RLDICR, Rc=0. SH/ME each have a separately encoded
                // high bit; all arithmetic here is explicitly 64-bit.
                30 if w & 0x1d == 4 => {
                    let shift = ((w >> 11) & 31) | ((w & 2) << 4);
                    let end = ((w >> 6) & 31) | (w & 32);
                    let mask = u64::MAX << (63 - end);
                    if mask == u64::MAX {
                        format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}].rotate_left({shift});")
                    } else {
                        format!(
                            "m.ctx.gpr[{a}] = m.ctx.gpr[{d}].rotate_left({shift}) & 0x{mask:016x}_u64;"
                        )
                    }
                }
                30 if w & 0x1d == 12 => {
                    let shift = ((w >> 11) & 31) | ((w & 2) << 4);
                    let begin = ((w >> 6) & 31) | (w & 32);
                    let end = 63 - shift;
                    let mask = if begin <= end {
                        (u64::MAX >> begin) & (u64::MAX << (63 - end))
                    } else {
                        (u64::MAX >> begin) | (u64::MAX << (63 - end))
                    };
                    if mask == u64::MAX {
                        format!("m.ctx.gpr[{a}] = m.ctx.gpr[{d}].rotate_left({shift});")
                    } else {
                        format!(
                            "let value = (m.ctx.gpr[{d}].rotate_left({shift}) & 0x{mask:016x}) | (m.ctx.gpr[{a}] & 0x{:016x}); m.ctx.gpr[{a}] = value;",
                            !mask
                        )
                    }
                }
                18 => {
                    let disp = (((w & 0x03ff_fffc) as i32) << 6) >> 6;
                    let target = if w & 2 != 0 {
                        disp as u32
                    } else {
                        pc.wrapping_add(disp as u32)
                    };
                    let internal = layout.is_code(target);
                    if w & 1 == 0 && internal {
                        layout.jump(pc, target)
                    } else if w & 1 == 0
                        && target >= f.address
                        && u64::from(target) < u64::from(f.address) + length as u64
                    {
                        format!("return Err(Fault::UntranslatedCode(0x{target:08x}));")
                    } else {
                        if !starts.contains(&target)
                            && !external.contains(&target)
                            && !options.allow_untranslated_edges
                        {
                            return Err(InstructionError::InvalidControl(format!(
                                "unresolved direct target {target:08x} at {pc:08x}"
                            )));
                        }
                        if w & 1 == 1 {
                            format!(
                                "m.ctx.lr = 0x{:08x}; dispatch_with_services(m,0x{target:08x},services)?;",
                                pc.wrapping_add(4)
                            )
                        } else {
                            terminated = true;
                            if restoring.contains(&target) {
                                format!(
                                    "return dispatch_expected(m,0x{target:08x},services,expected_return);"
                                )
                            } else {
                                format!(
                                    "m.check_return_to(expected_return)?; return dispatch_with_services(m,0x{target:08x},services);"
                                )
                            }
                        }
                    }
                }
                16 if w & 1 == 0 => {
                    let bo = (w >> 21) & 31;
                    let bi = (w >> 16) & 31;
                    if ![
                        0, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 25, 26,
                    ]
                    .contains(&bo)
                    {
                        return Err(InstructionError::Unsupported);
                    }
                    let target = control::branch_target(pc, w);
                    let edge = if layout.is_code(target) {
                        layout.jump(pc, target)
                    } else if options.allow_untranslated_edges {
                        format!("return Err(Fault::UntranslatedCode(0x{target:08x}));")
                    } else {
                        return Err(InstructionError::InvalidControl(format!(
                            "conditional target outside function at {pc:08x}"
                        )));
                    };
                    format!("if m.branch_condition({bo},{bi})? {{ {edge} }}")
                }
                19 if w == 0x4e80_0020 => {
                    terminated = true;
                    "return m.check_return_to(expected_return);".into()
                }
                19 if xo == 16
                    && w & 0xe001 == 0
                    && [4, 5, 6, 7, 12, 13, 14, 15, 26].contains(&d) =>
                {
                    format!(
                        "if m.branch_condition({d},{a})? {{ return m.check_return_to(expected_return); }}"
                    )
                }
                19 if w == 0x4e80_0420 => {
                    terminated = true;
                    if let Some(targets) = local_indirect.get(&pc) {
                        let mut branch = String::from("match (m.ctx.ctr as u32) & !3 {\n");
                        for &target in targets {
                            writeln!(
                                branch,
                                " 0x{target:08x} => {{ {} }},",
                                layout.jump(pc, target)
                            )
                            .unwrap();
                        }
                        branch.push_str(
                            " target => return Err(Fault::UntranslatedCode(target)),\n }",
                        );
                        branch
                    } else {
                        "m.check_return_to(expected_return)?; return dispatch_with_services(m,(m.ctx.ctr as u32) & !3,services);"
                            .into()
                    }
                }
                19 if w == 0x4e80_0421 => format!(
                    "let target = (m.ctx.ctr as u32) & !3; m.ctx.lr = 0x{:08x}; dispatch_with_services(m,target,services)?;",
                    pc.wrapping_add(4)
                ),
                // Power ISA 2.07B Book I 6.8.3: VSPLTB has a four-bit UIM;
                // instruction bit 11 is reserved. Capture the byte before an
                // aliased destination overwrites the source vector.
                4 if w & 0xfc10_07ff == 0x1000_020c => format!(
                    "let byte = m.ctx.vr[{b}][{a}]; m.ctx.vr[{d}] = [byte;16];"
                ),
                4 if w & 0x7ff == 780 && b == 0 => {
                    let simm = ((a as i8) << 3) >> 3;
                    format!("m.ctx.vr[{d}] = [{simm}_i8 as u8;16];")
                }
                4 if w & 0x7ff == 1024 => format!(
                    "for lane in 0..16 {{ m.ctx.vr[{d}][lane] = m.ctx.vr[{a}][lane].wrapping_sub(m.ctx.vr[{b}][lane]); }}"
                ),
                4 if w & 0x7ff == 0x4c => format!(
                    "let left = m.ctx.vr[{a}]; let right = m.ctx.vr[{b}]; m.ctx.vr[{d}] = std::array::from_fn(|i| {{ let source = (i / 4) * 2 + i % 2; if i % 4 < 2 {{ left[source] }} else {{ right[source] }} }});"
                ),
                4 if w & 0x7ff == 0x380 => format!(
                    "m.ctx.vr[{d}] = ppc_runtime::bounded_vector_add_signed_words(m.ctx.vr[{a}],m.ctx.vr[{b}])?;"
                ),
                4 if matches!(w & 63, 46 | 47) => {
                    let c = ((w >> 6) & 31) as usize;
                    let subtract = w & 63 == 47;
                    format!(
                        "m.ctx.vr[{d}] = ppc_runtime::vector_fp::fused(m.ctx.vr[{a}],m.ctx.vr[{c}],m.ctx.vr[{b}],{subtract})?;"
                    )
                }
                5 if matches!(w & 0x3d0, 0x90 | 0x1d0 | 0x2d0) => {
                    let destination = d | (((w >> 2) & 3) as usize * 32);
                    let left = a | (((w >> 5) & 1) as usize * 32) | (((w >> 10) & 1) as usize * 64);
                    let right = b | ((w & 3) as usize * 32);
                    match w & 0x3d0 {
                        0x90 => format!("m.ctx.vr[{destination}] = ppc_runtime::vector_fp::multiply(m.ctx.vr[{left}],m.ctx.vr[{right}])?;"),
                        0x1d0 => format!("m.ctx.vr[{destination}] = ppc_runtime::vector_fp::sparse_dot(m.ctx.vr[{left}],m.ctx.vr[{right}])?;"),
                        _ => format!("let left = m.ctx.vr[{left}]; let right = m.ctx.vr[{right}]; m.ctx.vr[{destination}] = std::array::from_fn(|i| left[i] | right[i]);"),
                    }
                }
                6 if matches!(w & 0x3d0, 0x280 | 0x2c0) => {
                    let destination = d | (((w >> 2) & 3) as usize * 32);
                    let left = a | (((w >> 5) & 1) as usize * 32) | (((w >> 10) & 1) as usize * 64);
                    let right = b | ((w & 3) as usize * 32);
                    let maximum = w & 0x3d0 == 0x280;
                    format!("m.ctx.vr[{destination}] = ppc_runtime::vector_fp::min_max(m.ctx.vr[{left}],m.ctx.vr[{right}],{maximum})?;")
                }
                31 if xo == 6 && w & 1 == 0 => format!(
                    "let shift = (m.indexed_ea({a},{b}).0 & 15) as u8; for lane in 0..16 {{ m.ctx.vr[{d}][lane] = shift + lane as u8; }}"
                ),
                31 if xo == 103 && w & 1 == 0 => format!(
                    "m.ctx.vr[{d}] = m.memory.read::<16>(GuestAddr(m.indexed_ea({a},{b}).0 & !15),16)?;"
                ),
                31 if xo == 231 && w & 1 == 0 => format!(
                    "m.memory.write(GuestAddr(m.indexed_ea({a},{b}).0 & !15),m.ctx.vr[{d}],16)?;"
                ),
                // The reached Xenon DCBZL / DCBZ128 encoding, not plain DCBZ.
                // Guest memory is ordinary owned RAM; no cache/MMIO state is modeled.
                31 if xo == 1014 && d == 1 && w & 1 == 0 => format!(
                    "m.memory.write(GuestAddr(m.indexed_ea({a},{b}).0 & !127),[0;128],128)?;"
                ),
                4 if w & 63 == 43 => {
                    let control = ((w >> 6) & 31) as usize;
                    format!("let left = m.ctx.vr[{a}]; let right = m.ctx.vr[{b}]; let control = m.ctx.vr[{control}]; m.ctx.vr[{d}] = std::array::from_fn(|i| {{ let index = usize::from(control[i] & 31); if index < 16 {{ left[index] }} else {{ right[index - 16] }} }});")
                }
                5 if w & 0x210 == 0 => {
                    let destination = d | (((w >> 2) & 3) as usize * 32);
                    let left = a | (((w >> 5) & 1) as usize * 32) | (((w >> 10) & 1) as usize * 64);
                    let right = b | ((w & 3) as usize * 32);
                    let control = ((w >> 6) & 7) as usize;
                    format!("let left = m.ctx.vr[{left}]; let right = m.ctx.vr[{right}]; let control = m.ctx.vr[{control}]; m.ctx.vr[{destination}] = std::array::from_fn(|i| {{ let index = usize::from(control[i] & 31); if index < 16 {{ left[index] }} else {{ right[index - 16] }} }});")
                }
                4 if matches!(w & 0x7f3, 0x503 | 0x543) => {
                    let v = d | (((w >> 2) & 3) as usize * 32);
                    let method = if w & 0x7f3 == 0x503 { "store_vector_left" } else { "store_vector_right" };
                    format!("m.memory.{method}(m.indexed_ea({a},{b}),m.ctx.vr[{v}])?;")
                }
                4 if w & 3 == 3 && (w >> 4) & 127 == 12 => {
                    let v = d | (((w >> 2) & 3) as usize * 32);
                    format!(
                        "let ea = GuestAddr(m.indexed_ea({a},{b}).0 & !15); m.ctx.vr[{v}] = m.memory.read(ea,16)?;"
                    )
                }
                4 if w & 3 == 3 && (w >> 4) & 127 == 28 => {
                    let v = d | (((w >> 2) & 3) as usize * 32);
                    format!(
                        "let ea = GuestAddr(m.indexed_ea({a},{b}).0 & !15); m.memory.write(ea,m.ctx.vr[{v}],16)?;"
                    )
                }
                4 if w & 0x7f3 == 0x403 => {
                    let v = d | (((w >> 2) & 3) as usize * 32);
                    format!("m.ctx.vr[{v}] = m.memory.load_vector_left(m.indexed_ea({a},{b}))?;")
                }
                4 if w & 0x7f3 == 0x443 => {
                    let v = d | (((w >> 2) & 3) as usize * 32);
                    format!("m.ctx.vr[{v}] = m.memory.load_vector_right(m.indexed_ea({a},{b}))?;")
                }
                6 if w & 0x7f0 == 0x730 && a < 4 => {
                    let destination = d | (((w >> 2) & 3) as usize * 32);
                    let source = b | ((w & 3) as usize * 32);
                    let offset = a * 4;
                    let index = if offset == 0 {
                        "i % 4".into()
                    } else {
                        format!("{offset} + i % 4")
                    };
                    format!(
                        "let source = m.ctx.vr[{source}]; m.ctx.vr[{destination}] = std::array::from_fn(|i| source[{index}]);"
                    )
                }
                6 if w & 0x7f0 == 0x2b0 || (w & 0x7f0 == 0x670 && a == 0) => {
                    let destination = d | (((w >> 2) & 3) as usize * 32);
                    let source = b | ((w & 3) as usize * 32);
                    if w & 0x7f0 == 0x2b0 {
                        format!("m.ctx.vr[{destination}] = ppc_runtime::vector_fp::signed_fixed(m.ctx.vr[{source}],{a})?;")
                    } else {
                        format!("m.ctx.vr[{destination}] = ppc_runtime::vector_fp::reciprocal_sqrt_estimate(m.ctx.vr[{source}])?;")
                    }
                }
                6 if w & 0xfff3 == 0x770 => {
                    let destination = d | (((w >> 2) & 3) as usize * 32);
                    let immediate = i32::from(((a as i8) << 3) >> 3);
                    format!(
                        "let word = ({immediate}_i32).to_be_bytes(); m.ctx.vr[{destination}] = std::array::from_fn(|i| word[i % 4]);"
                    )
                }
                6 if w & 0x630 == 0x210 => {
                    let destination = d | (((w >> 2) & 3) as usize * 32);
                    let source = b | ((w & 3) as usize * 32);
                    let permutation = a | (((w >> 6) & 7) as usize * 32);
                    format!(
                        "let source = m.ctx.vr[{source}]; m.ctx.vr[{destination}] = std::array::from_fn(|i| {{ let lane = ({permutation}_usize >> (6 - (i / 4) * 2)) & 3; source[lane * 4 + i % 4] }});"
                    )
                }
                6 if w & 0x7f0 == 0x7f0 && matches!(a, 4 | 16) => {
                    let destination = d | (((w >> 2) & 3) as usize * 32);
                    let source = b | ((w & 3) as usize * 32);
                    let four = a == 16;
                    format!(
                        "m.ctx.vr[{destination}] = ppc_runtime::unpack_normalized_shorts(m.ctx.vr[{source}],{four});"
                    )
                }
                _ => return Err(InstructionError::Unsupported),
                })
            })();
            let (line, unsupported) = match lowered {
                Ok(line) => (line, false),
                Err(InstructionError::Unsupported) if options.fault_unsupported_instructions => {
                    untranslated_instructions.insert(pc, w);
                    (
                        format!("return Err(Fault::UntranslatedCode(0x{pc:08x}));"),
                        true,
                    )
                }
                Err(InstructionError::Unsupported) => return Err(error(pc, w)),
                Err(InstructionError::InvalidControl(message)) => return Err(message),
            };
            // An unsupported word has no inferred effects, including no GPR
            // knowledge requirement. Its emitted return cannot fall through;
            // later code remains available only through original known edges.
            let (reads, writes) = if unsupported {
                (0, 0)
            } else {
                effects::gprs(w).ok_or_else(|| format!("missing GPR effects at {pc:08x}"))?
            };
            if reads != 0 {
                writeln!(output, " m.require_known_gprs(0x{reads:08x})?;").unwrap();
            }
            writeln!(output, " {line}").unwrap();
            if writes != 0 {
                writeln!(output, " m.mark_gprs_known(0x{writes:08x});").unwrap();
            }
            layout.after(pc, &mut output);
        }
        layout.finish(&mut output);
        if !terminated && !options.allow_untranslated_edges {
            return Err(format!(
                "function {:08x} has no terminal return/tail call",
                f.address
            ));
        }
        if options.allow_untranslated_edges {
            writeln!(
                output,
                " Err(Fault::UntranslatedCode(0x{:08x}))",
                f.address.wrapping_add(length as u32)
            )
            .unwrap();
        }
        output.push_str("}\n");
    }
    if options.fault_unsupported_instructions {
        output.push_str("// Static unsupported-instruction boundaries, not translated coverage.\npub const UNTRANSLATED_INSTRUCTIONS: &[(u32,u32)] = &[\n");
        for (pc, word) in untranslated_instructions {
            writeln!(output, " (0x{pc:08x},0x{word:08x}),").unwrap();
        }
        output.push_str("];\n");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn floating_division_rejects_record_and_reserved_operand_forms() {
        for word in [0xec011025_u32, 0xec011064] {
            let image: Vec<u8> = [word, 0x4e800020]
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
    #[test]
    fn vector_and_wide_integer_extensions_do_not_accept_unverified_forms() {
        for word in [
            0x1be4ff35_u32,
            0x1bffff35,
            0x13e04e47, // LVRXL128 remains unimplemented; LVRX128 is now verified.
            0x13e04e07,
            0x7924000f,
            0x7ce349d3,
            0x7ce34dd2,
            0x7d4807b5,
            0x7d480fb4,
            0x1be00f74, // VSPLTISW128 unused VB field must be zero.
            0x1be00775, // VSPLTISW128 unused source extension must be zero.
            0x1be00776,
            0x1be00764, // Different vector opcode is not the immediate splat.
            0x7c6538af, // LBZX has no record form.
            0x7c6539af, // STBX has no record form.
            0xcc030000, // Floating double update forms are not implemented.
            0xdc030000,
            0x7c0324ae, // Floating double indexed forms are not implemented.
            0x7c0325ae,
        ] {
            let image: Vec<u8> = [word, 0x4e800020]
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
            assert!(
                error.contains("unsupported instruction"),
                "{word:08x}: {error}"
            );
        }
    }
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
    fn unsupported_processor_state_reservations_and_record_rotate_remain_rejected() {
        // Synthetic single-instruction inputs, not game function bodies.
        for word in [
            0x7c6000a6_u32, // mfmsr r3
            0x7c610164,     // mtmsrd r3,1
            0x7c602028,     // lwarx r3,0,r4
            0x7c60212d,     // stwcx. r3,0,r4
            0x78640005,     // rldicr. r4,r3,0,0
            0x7ca31dd6,     // mullwo r5,r3,r3 (OE=1)
            0x7ca31dd7,     // mullwo. r5,r3,r3 (OE=1)
        ] {
            let error = emit_with_options(
                &word.to_be_bytes(),
                0,
                &[Function {
                    address: 0,
                    instructions: 1,
                }],
                &EmitOptions {
                    allow_untranslated_edges: true,
                    ..EmitOptions::default()
                },
            )
            .unwrap_err();
            assert!(error.contains("unsupported instruction"), "{error}");
        }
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
