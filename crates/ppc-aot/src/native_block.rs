//! Exact, opt-in native reconstruction recognition. No runtime opcode decoding.
#[derive(Clone, Copy)]
pub struct AtomicIncrement {
    pub address: usize,
    pub result: usize,
    pub saved: usize,
    pub disable: usize,
}
pub const WORDS: usize = 7;
pub const EXCHANGE_WORDS: usize = 6;
pub const ADD_WORDS: usize = 7;
pub const COMPARE_EXCHANGE_WORDS: usize = 11;
#[derive(Clone, Copy)]
pub struct AtomicExchange {
    pub address: usize,
    pub result: usize,
    pub source: usize,
    pub saved: usize,
    pub disable: usize,
}
#[derive(Clone, Copy)]
pub struct AtomicAdd {
    /// Address, loaded old word, source, sum, saved MSR, disabling input.
    pub registers: [usize; 6],
}
#[derive(Clone, Copy)]
pub struct AtomicCompareExchange {
    /// Address, loaded old word, expected word, desired word, saved MSR, disable.
    pub registers: [usize; 6],
}
#[derive(Clone, Copy)]
pub enum Kind {
    Increment,
    Decrement,
    Exchange,
    Exchange64,
    Add,
    CompareExchange,
}
impl Kind {
    pub fn words(self) -> usize {
        match self {
            Self::Increment | Self::Decrement => WORDS,
            Self::Exchange | Self::Exchange64 => EXCHANGE_WORDS,
            Self::Add => ADD_WORDS,
            Self::CompareExchange => COMPARE_EXCHANGE_WORDS,
        }
    }
    pub fn recognize(self, words: &[u32]) -> Option<Operation> {
        match self {
            Self::Increment => atomic_increment(words).map(Operation::Increment),
            Self::Decrement => atomic_decrement(words).map(Operation::Decrement),
            Self::Exchange => atomic_exchange(words).map(Operation::Exchange),
            Self::Exchange64 => atomic_exchange64(words).map(Operation::Exchange64),
            Self::Add => atomic_add(words).map(Operation::Add),
            Self::CompareExchange => atomic_compare_exchange(words).map(Operation::CompareExchange),
        }
    }
}
#[derive(Clone, Copy)]
pub enum Operation {
    Increment(AtomicIncrement),
    Decrement(AtomicIncrement),
    Exchange(AtomicExchange),
    Exchange64(AtomicExchange),
    Add(AtomicAdd),
    CompareExchange(AtomicCompareExchange),
}
impl Operation {
    pub fn words(self) -> usize {
        match self {
            Self::Increment(_) | Self::Decrement(_) => WORDS,
            Self::Exchange(_) | Self::Exchange64(_) => EXCHANGE_WORDS,
            Self::Add(_) => ADD_WORDS,
            Self::CompareExchange(_) => COMPARE_EXCHANGE_WORDS,
        }
    }
    pub fn statement(self, pc: u32) -> String {
        match self {
            Self::Increment(b) => format!(
                "m.reconstruct_atomic_increment(0x{pc:08x},{},{},{},{})?;",
                b.address, b.result, b.saved, b.disable
            ),
            Self::Decrement(b) => format!(
                "m.reconstruct_atomic_decrement(0x{pc:08x},{},{},{},{})?;",
                b.address, b.result, b.saved, b.disable
            ),
            Self::Exchange(b) => format!(
                "m.reconstruct_atomic_exchange(0x{pc:08x},{},{},{},{},{})?;",
                b.address, b.result, b.source, b.saved, b.disable
            ),
            Self::Exchange64(b) => format!(
                "m.reconstruct_atomic_exchange64(0x{pc:08x},{},{},{},{},{})?;",
                b.address, b.result, b.source, b.saved, b.disable
            ),
            Self::Add(b) => format!("m.reconstruct_atomic_add(0x{pc:08x},{:?})?;", b.registers),
            Self::CompareExchange(b) => format!(
                "m.reconstruct_atomic_compare_exchange(0x{pc:08x},{:?})?;",
                b.registers
            ),
        }
    }
}
pub fn atomic_exchange64(words: &[u32]) -> Option<AtomicExchange> {
    if words.len() != EXCHANGE_WORDS {
        return None;
    }
    let saved = ((words[0] >> 21) & 31) as usize;
    let disable = ((words[1] >> 21) & 31) as usize;
    let result = ((words[2] >> 21) & 31) as usize;
    let address = ((words[2] >> 11) & 31) as usize;
    let source = ((words[3] >> 21) & 31) as usize;
    let registers = [address, result, source, saved, disable];
    if disable != 13
        || registers
            .iter()
            .enumerate()
            .any(|(i, r)| registers[..i].contains(r))
    {
        return None;
    }
    let expected = [
        0x7c0000a6 | (saved as u32) << 21,
        0x7c010164 | (disable as u32) << 21,
        // Full doubleword, canonical RA=0 and EH=0. No generic reservation
        // opcodes are admitted; all reserved bits and both L1 words are exact.
        0x7c0000a8 | (result as u32) << 21 | (address as u32) << 11,
        0x7c0001ad | (source as u32) << 21 | (address as u32) << 11,
        0x7c010164 | (saved as u32) << 21,
        0x4082ffec,
    ];
    (words == expected).then_some(AtomicExchange {
        address,
        result,
        source,
        saved,
        disable,
    })
}
pub fn atomic_compare_exchange(words: &[u32]) -> Option<AtomicCompareExchange> {
    if words.len() != COMPARE_EXCHANGE_WORDS {
        return None;
    }
    let saved = ((words[0] >> 21) & 31) as usize;
    let disable = ((words[1] >> 21) & 31) as usize;
    let old = ((words[2] >> 21) & 31) as usize;
    let address = ((words[2] >> 11) & 31) as usize;
    let expected = ((words[3] >> 11) & 31) as usize;
    let desired = ((words[5] >> 21) & 31) as usize;
    let registers = [address, old, expected, desired, saved, disable];
    if registers
        .iter()
        .enumerate()
        .any(|(i, r)| registers[..i].contains(r))
    {
        return None;
    }
    let exact = [
        0x7c0000a6 | (saved as u32) << 21,
        0x7c010164 | (disable as u32) << 21,
        0x7c000028 | (old as u32) << 21 | (address as u32) << 11,
        // CMPW CR6,old,expected; all reserved bits and L=0 are exact.
        0x7f000000 | (old as u32) << 16 | (expected as u32) << 11,
        0x409a0014, // BNE CR6 to old-value store below.
        0x7c00012d | (desired as u32) << 21 | (address as u32) << 11,
        0x7c010164 | (saved as u32) << 21,
        0x4082ffe4, // Retry only the equality-path reservation failure.
        0x4800000c, // Join immediately after the complete block.
        0x7c00012d | (old as u32) << 21 | (address as u32) << 11,
        0x7c010164 | (saved as u32) << 21,
    ];
    (words == exact).then_some(AtomicCompareExchange { registers })
}
pub fn atomic_add(words: &[u32]) -> Option<AtomicAdd> {
    if words.len() != ADD_WORDS {
        return None;
    }
    let saved = ((words[0] >> 21) & 31) as usize;
    let disable = ((words[1] >> 21) & 31) as usize;
    let old = ((words[2] >> 21) & 31) as usize;
    let address = ((words[2] >> 11) & 31) as usize;
    let source = ((words[3] >> 16) & 31) as usize;
    let result = ((words[3] >> 21) & 31) as usize;
    let registers = [address, old, source, result, saved, disable];
    if registers
        .iter()
        .enumerate()
        .any(|(i, r)| registers[..i].contains(r))
    {
        return None;
    }
    let expected = [
        0x7c0000a6 | (saved as u32) << 21,
        0x7c010164 | (disable as u32) << 21,
        0x7c000028 | (old as u32) << 21 | (address as u32) << 11,
        // Exact non-recording, non-overflow ADD result,source,old. Unlike
        // ADDI, register zero is an ordinary operand in every role here.
        0x7c000214 | (result as u32) << 21 | (source as u32) << 16 | (old as u32) << 11,
        0x7c00012d | (result as u32) << 21 | (address as u32) << 11,
        0x7c010164 | (saved as u32) << 21,
        0x4082ffe8,
    ];
    (words == expected).then_some(AtomicAdd { registers })
}
pub fn atomic_exchange(words: &[u32]) -> Option<AtomicExchange> {
    if words.len() != EXCHANGE_WORDS {
        return None;
    }
    let saved = ((words[0] >> 21) & 31) as usize;
    let disable = ((words[1] >> 21) & 31) as usize;
    let result = ((words[2] >> 21) & 31) as usize;
    let address = ((words[2] >> 11) & 31) as usize;
    let source = ((words[3] >> 21) & 31) as usize;
    let registers = [address, result, source, saved, disable];
    if registers
        .iter()
        .enumerate()
        .any(|(i, r)| registers[..i].contains(r))
    {
        return None;
    }
    let expected = [
        0x7c0000a6 | (saved as u32) << 21,
        0x7c010164 | (disable as u32) << 21,
        0x7c000028 | (result as u32) << 21 | (address as u32) << 11,
        0x7c00012d | (source as u32) << 21 | (address as u32) << 11,
        0x7c010164 | (saved as u32) << 21,
        0x4082ffec,
    ];
    (words == expected).then_some(AtomicExchange {
        address,
        result,
        source,
        saved,
        disable,
    })
}
pub fn atomic_increment(words: &[u32]) -> Option<AtomicIncrement> {
    atomic_unit(words, 1)
}
pub fn atomic_decrement(words: &[u32]) -> Option<AtomicIncrement> {
    atomic_unit(words, u16::MAX)
}
fn atomic_unit(words: &[u32], immediate: u16) -> Option<AtomicIncrement> {
    if words.len() != WORDS {
        return None;
    }
    let saved = ((words[0] >> 21) & 31) as usize;
    let disable = ((words[1] >> 21) & 31) as usize;
    let result = ((words[2] >> 21) & 31) as usize;
    let address = ((words[2] >> 11) & 31) as usize;
    let registers = [address, result, saved, disable];
    if result == 0
        || registers
            .iter()
            .enumerate()
            .any(|(i, r)| registers[..i].contains(r))
    {
        return None;
    }
    let expected = [
        0x7c0000a6 | (saved as u32) << 21,   // mfmsr saved
        0x7c010164 | (disable as u32) << 21, // mtmsrd disable,1
        0x7c000028 | (result as u32) << 21 | (address as u32) << 11, // lwarx result,0,address
        0x38000000 | u32::from(immediate) | (result as u32) << 21 | (result as u32) << 16,
        0x7c00012d | (result as u32) << 21 | (address as u32) << 11, // stwcx. result,0,address
        0x7c010164 | (saved as u32) << 21,                           // mtmsrd saved,1
        0x4082ffe8,                                                  // bne to first instruction
    ];
    (words == expected).then_some(AtomicIncrement {
        address,
        result,
        saved,
        disable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn exchange(registers: [u32; 5]) -> [u32; 6] {
        let [address, result, source, saved, disable] = registers;
        [
            0x7c0000a6 | saved << 21,
            0x7c010164 | disable << 21,
            0x7c000028 | result << 21 | address << 11,
            0x7c00012d | source << 21 | address << 11,
            0x7c010164 | saved << 21,
            0x4082ffec,
        ]
    }
    #[test]
    fn exchange_pattern_is_separate_exact_and_rejects_aliases() {
        let registers = [5, 6, 4, 7, 13];
        let words = exchange(registers);
        assert!(atomic_exchange(&words).is_some());
        assert!(atomic_increment(&words).is_none());
        assert!(atomic_exchange(&synthetic(6)).is_none());
        for i in 0..6 {
            let mut changed = words;
            changed[i] ^= 1;
            assert!(atomic_exchange(&changed).is_none());
        }
        for a in 0..5 {
            for b in a + 1..5 {
                let mut changed = registers;
                changed[a] = changed[b];
                assert!(atomic_exchange(&exchange(changed)).is_none());
            }
        }
        // Without ADDI, result r0 is a normal output register, not a zero base.
        assert!(atomic_exchange(&exchange([5, 0, 4, 7, 13])).is_some());
        let words: Vec<_> = words.into_iter().chain([0x4e800020]).collect();
        let image: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let functions = [crate::Function {
            address: 0,
            instructions: words.len(),
        }];
        let options = crate::EmitOptions {
            allow_untranslated_edges: true,
            native_exchange_blocks: &[0],
            ..crate::EmitOptions::default()
        };
        assert!(crate::emit_with_options(&image, 0, &functions, &options).is_ok());
        assert!(
            crate::emit_with_options(
                &image,
                0,
                &functions,
                &crate::EmitOptions {
                    native_exchange_blocks: &[],
                    native_atomic_blocks: &[0],
                    ..options
                }
            )
            .is_err()
        );
        assert!(
            crate::emit_with_options(
                &image,
                0,
                &functions,
                &crate::EmitOptions {
                    native_atomic_blocks: &[0],
                    ..options
                }
            )
            .is_err()
        );
        assert!(
            crate::emit_with_options(
                &image,
                0,
                &functions,
                &crate::EmitOptions {
                    external_targets: &[20],
                    ..options
                }
            )
            .is_err()
        );
    }
    fn synthetic(result: u32) -> [u32; 7] {
        [
            0x7ce000a6,
            0x7da10164,
            0x7c002828 | result << 21,
            0x38000001 | result << 21 | result << 16,
            0x7c00292d | result << 21,
            0x7ce10164,
            0x4082ffe8,
        ]
    }
    #[test]
    fn native_pattern_requires_every_word_and_nonzero_addi_source() {
        let words = synthetic(6);
        assert!(atomic_increment(&words).is_some());
        assert!(atomic_increment(&words[..6]).is_none());
        for i in 0..7 {
            let mut changed = words;
            changed[i] ^= 1;
            assert!(atomic_increment(&changed).is_none(), "word {i}");
        }
        // ADDI r0,r0,1 means literal one, not an increment of loaded r0.
        assert!(atomic_increment(&synthetic(0)).is_none());
        for alias in [5, 7, 13] {
            assert!(atomic_increment(&synthetic(alias)).is_none());
        }
    }
    #[test]
    fn direct_entries_and_exclusions_cannot_split_a_native_operation() {
        let words: Vec<_> = [0x4800000c]
            .into_iter()
            .chain(synthetic(6))
            .chain([0x4e800020])
            .collect();
        let image: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let functions = [crate::Function {
            address: 0,
            instructions: 9,
        }];
        let options = crate::EmitOptions {
            allow_untranslated_edges: true,
            native_atomic_blocks: &[4],
            ..crate::EmitOptions::default()
        };
        assert!(
            crate::emit_with_options(&image, 0, &functions, &options)
                .unwrap_err()
                .contains("direct edge")
        );
        let mut image = image;
        image[..4].copy_from_slice(&0x60000000_u32.to_be_bytes());
        assert!(crate::emit_with_options(&image, 0, &functions, &options).is_ok());
        for options in [
            crate::EmitOptions {
                native_atomic_blocks: &[4, 4],
                ..options
            },
            crate::EmitOptions {
                excluded_ranges: &[(8, 12)],
                ..options
            },
            crate::EmitOptions {
                external_targets: &[8],
                ..options
            },
        ] {
            assert!(crate::emit_with_options(&image, 0, &functions, &options).is_err());
        }
    }
}
