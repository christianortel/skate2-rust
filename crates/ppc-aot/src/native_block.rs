//! Exact, opt-in native reconstruction recognition. No runtime opcode decoding.
#[derive(Clone, Copy)]
pub struct AtomicIncrement {
    pub address: usize,
    pub result: usize,
    pub saved: usize,
    pub disable: usize,
}
pub const WORDS: usize = 7;
pub fn atomic_increment(words: &[u32]) -> Option<AtomicIncrement> {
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
        0x38000001 | (result as u32) << 21 | (result as u32) << 16, // addi result,result,1
        0x7c00012d | (result as u32) << 21 | (address as u32) << 11, // stwcx. result,0,address
        0x7c010164 | (saved as u32) << 21,   // mtmsrd saved,1
        0x4082ffe8,                          // bne to first instruction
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
