//! GPR inputs/outputs for every supported instruction. Called only after the
//! strict opcode matcher accepts an instruction; missing metadata is an error.
//! Guards precede effects, and knowledge is restored only after success.
pub fn gprs(word: u32) -> Option<(u32, u32)> {
    let d = (word >> 21) & 31;
    let a = (word >> 16) & 31;
    let b = (word >> 11) & 31;
    let rd = 1 << d;
    let ra = 1 << a;
    let rb = 1 << b;
    let ea = if a == 0 { 0 } else { ra };
    Some(match word >> 26 {
        2 if d == 0 => (0, 0),
        2 | 3 | 10 | 11 => (ra, 0),
        7 | 8 | 12 | 13 => (ra, rd),
        14 | 15 => (ea, rd),
        20 => (rd | ra, ra),
        21 | 24..=28 => (rd, ra),
        30 if word & 0x1c == 0 || word & 0x1d == 4 => (rd, ra),
        30 if word & 0x1d == 12 => (rd | ra, ra),
        32 | 34 | 40 | 42 => (ea, rd),
        33 | 35 => (ra, rd | ra),
        36 | 38 | 44 => (ea | rd, 0),
        37 | 39 => (ra | rd, ra),
        48 | 50 | 52 | 54 => (ea, 0),
        58 => (ea, rd | if word & 3 == 1 { ra } else { 0 }),
        62 => (ea | rd, if word & 3 == 1 { ra } else { 0 }),
        16 | 18 | 19 | 59 | 63 => (0, 0),
        4 if word & 3 == 3 && [12, 28, 64, 68, 80, 84].contains(&((word >> 4) & 127)) => {
            (ea | rb, 0)
        }
        4 if word & 0xfc10_07ff == 0x1000_020c => (0, 0),
        4 if matches!(word & 0x7ff, 0x4c | 0x380) => (0, 0),
        4 if (word & 0x7ff == 780 && b == 0) || word & 0x7ff == 1024 => (0, 0),
        4 if matches!(word & 63, 46 | 47) => (0, 0),
        4 if word & 63 == 43 => (0, 0),
        5 if word & 0x210 == 0 => (0, 0),
        5 if matches!(word & 0x3d0, 0x90 | 0x1d0 | 0x2d0) => (0, 0),
        6 if matches!(word & 0x3d0, 0x280 | 0x2c0) => (0, 0),
        6 if word & 0x7f0 == 0x2b0 || (word & 0x7f0 == 0x670 && a == 0) => (0, 0),
        6 if word & 0x7f0 == 0x730 && a < 4 => (0, 0),
        6 if word & 0xfff3 == 0x770 => (0, 0),
        6 if word & 0x630 == 0x210 => (0, 0),
        6 if word & 0x7f0 == 0x7f0 && matches!(a, 4 | 16) => (0, 0),
        31 => match (word >> 1) & 1023 {
            8 | 10 | 11 | 73 | 136 | 138 | 233 | 235 | 457 | 459 | 489 | 491 | 266 | 40 => {
                (ra | rb, rd)
            }
            922 | 954 | 986 | 824 | 826 | 827 | 26 | 58 => (rd, ra),
            21 | 23 | 87 | 279 | 341 | 534 => (ea | rb, rd),
            24 | 27 | 28 | 60 | 124 | 316 | 412 | 444 | 536 | 539 => (rd | rb, ra),
            183 => (ra | rb | rd, ra),
            202 | 104 => (ra, rd),
            149 | 151 | 215 | 407 => (ea | rb | rd, 0),
            535 | 663 | 983 => (ea | rb, 0),
            278 | 246 | 6 | 103 | 231 | 1014 => (ea | rb, 0),
            0 | 32 => (ra | rb, 0),
            339 | 371 => (0, rd),
            467 => (rd, 0),
            598 if word == 0x7c2004ac => (0, 0),
            _ => return None,
        },
        _ => return None,
    })
}
