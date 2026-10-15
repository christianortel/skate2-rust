//! Structured native control flow for nested natural loops and forward edges.
//! Unsupported crossing/irreducible regions are rejected at translation time.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

pub fn branch_target(pc: u32, word: u32) -> u32 {
    let displacement = if word >> 26 == 18 {
        (((word & 0x03ff_fffc) as i32) << 6) >> 6
    } else {
        (word as u16 as i16 as i32) & !3
    };
    if word & 2 != 0 {
        displacement as u32
    } else {
        pc.wrapping_add(displacement as u32)
    }
}

pub struct Layout {
    loops: BTreeMap<u32, u32>,
    forward: BTreeMap<u32, Option<u32>>,
    targets: BTreeSet<u32>,
    blocks: Option<BTreeMap<u32, usize>>,
    code: BTreeSet<u32>,
}
impl Layout {
    pub fn bounded(
        base: u32,
        words: &[u32],
        excluded: &[(u32, u32)],
        indirect_targets: &BTreeSet<u32>,
    ) -> Result<Self, String> {
        if excluded.is_empty()
            && indirect_targets.is_empty()
            && let Ok(layout) = Self::new(base, words)
        {
            return Ok(layout);
        }
        let code: BTreeSet<_> = (0..words.len())
            .map(|i| base + i as u32 * 4)
            .filter(|pc| !excluded.iter().any(|&(a, b)| *pc >= a && *pc < b))
            .collect();
        if !code.contains(&base) {
            return Err("function entry excluded from code".into());
        }
        if !indirect_targets.is_subset(&code) {
            return Err("local indirect target outside code".into());
        }
        let mut leaders = BTreeSet::from([base]);
        leaders.extend(indirect_targets);
        for (i, &w) in words.iter().enumerate() {
            let pc = base + i as u32 * 4;
            if !code.contains(&pc) {
                continue;
            }
            if matches!(w >> 26, 16 | 18 | 19) {
                if matches!(w >> 26, 16 | 18) && w & 1 == 0 {
                    let target = branch_target(pc, w);
                    if code.contains(&target) {
                        leaders.insert(target);
                    }
                }
                if code.contains(&pc.wrapping_add(4)) {
                    leaders.insert(pc.wrapping_add(4));
                }
            }
            if !code.contains(&pc.wrapping_sub(4)) {
                leaders.insert(pc);
            }
        }
        let blocks = leaders.iter().enumerate().map(|(i, &pc)| (pc, i)).collect();
        Ok(Self {
            loops: BTreeMap::new(),
            forward: BTreeMap::new(),
            targets: leaders,
            blocks: Some(blocks),
            code,
        })
    }
    pub fn is_code(&self, pc: u32) -> bool {
        self.code.contains(&pc)
    }
    pub fn new(base: u32, words: &[u32]) -> Result<Self, String> {
        let end = u64::from(base) + words.len() as u64 * 4;
        let edges: Vec<_> = words
            .iter()
            .enumerate()
            .filter_map(|(i, &word)| {
                if matches!(word >> 26, 16 | 18) && word & 1 == 0 {
                    let pc = base + i as u32 * 4;
                    let target = branch_target(pc, word);
                    (target >= base && u64::from(target) < end).then_some((pc, target))
                } else {
                    None
                }
            })
            .collect();
        let mut loops = BTreeMap::new();
        for &(pc, target) in &edges {
            if target <= pc {
                loops
                    .entry(target)
                    .and_modify(|end: &mut u32| *end = (*end).max(pc))
                    .or_insert(pc);
            }
        }
        for (&a, &b) in &loops {
            for (&c, &d) in &loops {
                if a < c && c <= b && b < d {
                    return Err("crossing loop regions are not supported".into());
                }
            }
            for &(pc, target) in &edges {
                if !(pc >= a && pc <= b) && target > a && target <= b {
                    return Err("branch into a loop body is not supported".into());
                }
                if pc >= a && pc <= b && target < a {
                    // Natural outer-loop backedges must land exactly on an enclosing header.
                    if !loops.get(&target).is_some_and(|end| *end >= b) {
                        return Err("unstructured backward branch is not supported".into());
                    }
                }
            }
        }
        let mut forward = BTreeMap::new();
        for &(pc, target) in &edges {
            if target > pc {
                let owner = loops
                    .iter()
                    .filter(|&(a, b)| target > *a && target <= *b)
                    .map(|(&a, _)| a)
                    .max();
                forward.insert(target, owner);
            }
        }
        let targets = edges.iter().map(|&(_, target)| target).collect();
        Ok(Self {
            loops,
            forward,
            targets,
            blocks: None,
            code: (0..words.len()).map(|i| base + i as u32 * 4).collect(),
        })
    }
    fn open_forward(&self, owner: Option<u32>, output: &mut String) {
        for (&target, &scope) in self.forward.iter().rev() {
            if scope == owner {
                writeln!(output, " 'forward_{target:08x}: {{").unwrap();
            }
        }
    }
    pub fn open_root(&self, output: &mut String) {
        if self.blocks.is_some() {
            output.push_str(" // Static native basic blocks for a non-structured CFG; no instruction fetch or decoding.\n let mut block = 0_usize;\n 'blocks: loop { match block {\n");
            return;
        }
        self.open_forward(None, output);
    }
    pub fn is_target(&self, pc: u32) -> bool {
        self.targets.contains(&pc)
    }
    pub fn before(&self, pc: u32, output: &mut String) {
        if let Some(blocks) = &self.blocks {
            if let Some(index) = blocks.get(&pc) {
                writeln!(output, " {index} => {{").unwrap();
            }
            return;
        }
        if self.forward.contains_key(&pc) {
            output.push_str(" }\n");
        }
        if self.loops.contains_key(&pc) {
            writeln!(output, " 'loop_{pc:08x}: loop {{").unwrap();
            self.open_forward(Some(pc), output);
        }
    }
    pub fn after(&self, pc: u32, output: &mut String) {
        if let Some(blocks) = &self.blocks {
            let next = pc.wrapping_add(4);
            if let Some(index) = blocks.get(&next) {
                writeln!(output, " block = {index}; continue 'blocks;\n }},").unwrap();
            } else if !self.code.contains(&next) {
                writeln!(
                    output,
                    " return Err(Fault::UntranslatedCode(0x{next:08x}));\n }},"
                )
                .unwrap();
            }
            return;
        }
        for (&start, &end) in self.loops.iter().rev() {
            if end == pc {
                writeln!(output, " break 'loop_{start:08x};\n }}").unwrap();
            }
        }
    }
    pub fn jump(&self, pc: u32, target: u32) -> String {
        if let Some(blocks) = &self.blocks {
            return format!("block = {}; continue 'blocks;", blocks[&target]);
        }
        if target <= pc {
            format!("continue 'loop_{target:08x};")
        } else {
            format!("break 'forward_{target:08x};")
        }
    }
    pub fn finish(&self, output: &mut String) {
        if self.blocks.is_some() {
            output.push_str(" _ => unreachable!(\"emitted block identifier\"),\n } }\n");
        }
    }
}
