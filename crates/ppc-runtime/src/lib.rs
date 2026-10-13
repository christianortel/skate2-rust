//! Bounded PowerPC state and checked guest memory for the research AOT slice.
//! This is not a CPU interpreter and does not implement a complete Xenon CPU.
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestAddr(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Unmapped { address: GuestAddr, length: usize },
    Misaligned { address: GuestAddr, alignment: u32 },
    InvalidMapping,
    UnsupportedTarget(u32),
    UnsupportedReturn { expected: u32, actual: u32 },
    UnsupportedFloatingPoint,
    CallBudgetExhausted,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Fault {}

#[derive(Clone, Debug)]
struct Region {
    base: u32,
    bytes: Vec<u8>,
}

/// Sparse host allocations, independent of guest addresses or host pointer width.
/// Scalar accesses must be naturally aligned and cannot span mappings.
#[derive(Clone, Debug, Default)]
pub struct GuestMemory {
    regions: Vec<Region>,
}

impl GuestMemory {
    pub fn map(&mut self, base: GuestAddr, bytes: Vec<u8>) -> Result<(), Fault> {
        let end = u64::from(base.0)
            .checked_add(bytes.len() as u64)
            .ok_or(Fault::InvalidMapping)?;
        if bytes.is_empty()
            || end > (1_u64 << 32)
            || self.regions.iter().any(|r| {
                u64::from(base.0) < u64::from(r.base) + r.bytes.len() as u64
                    && end > u64::from(r.base)
            })
        {
            return Err(Fault::InvalidMapping);
        }
        self.regions.push(Region {
            base: base.0,
            bytes,
        });
        Ok(())
    }
    fn locate(
        &self,
        address: GuestAddr,
        length: usize,
        alignment: u32,
    ) -> Result<(usize, usize), Fault> {
        if !address.0.is_multiple_of(alignment) {
            return Err(Fault::Misaligned { address, alignment });
        }
        let end = u64::from(address.0)
            .checked_add(length as u64)
            .ok_or(Fault::Unmapped { address, length })?;
        if end > (1_u64 << 32) {
            return Err(Fault::Unmapped { address, length });
        }
        self.regions
            .iter()
            .enumerate()
            .find_map(|(i, r)| {
                if address.0 >= r.base && end <= u64::from(r.base) + r.bytes.len() as u64 {
                    Some((i, (address.0 - r.base) as usize))
                } else {
                    None
                }
            })
            .ok_or(Fault::Unmapped { address, length })
    }
    pub fn read<const N: usize>(
        &self,
        address: GuestAddr,
        alignment: u32,
    ) -> Result<[u8; N], Fault> {
        if !alignment.is_power_of_two() {
            return Err(Fault::InvalidMapping);
        }
        let (i, offset) = self.locate(address, N, alignment)?;
        Ok(self.regions[i].bytes[offset..offset + N]
            .try_into()
            .expect("validated length"))
    }
    pub fn write<const N: usize>(
        &mut self,
        address: GuestAddr,
        value: [u8; N],
        alignment: u32,
    ) -> Result<(), Fault> {
        if !alignment.is_power_of_two() {
            return Err(Fault::InvalidMapping);
        }
        let (i, offset) = self.locate(address, N, alignment)?;
        self.regions[i].bytes[offset..offset + N].copy_from_slice(&value);
        Ok(())
    }
    pub fn load_u32(&self, address: GuestAddr) -> Result<u32, Fault> {
        Ok(u32::from_be_bytes(self.read(address, 4)?))
    }
    pub fn store_u32(&mut self, address: GuestAddr, value: u32) -> Result<(), Fault> {
        self.write(address, value.to_be_bytes(), 4)
    }
    pub fn load_u64(&self, address: GuestAddr) -> Result<u64, Fault> {
        Ok(u64::from_be_bytes(self.read(address, 8)?))
    }
    pub fn store_u64(&mut self, address: GuestAddr, value: u64) -> Result<(), Fault> {
        self.write(address, value.to_be_bytes(), 8)
    }
}

/// Register widths remain those of Xenon; effective addresses are explicitly u32.
/// Vector bytes use guest order, so element zero is the lowest guest address.
#[derive(Clone, Debug)]
pub struct Context {
    pub gpr: [u64; 32],
    pub fpr: [f64; 32],
    pub vr: [[u8; 16]; 128],
    pub lr: u64,
    pub ctr: u64,
    pub cr: u32,
    pub xer: u32,
    pub fpscr: u32,
}
impl Default for Context {
    fn default() -> Self {
        Self {
            gpr: [0; 32],
            fpr: [0.0; 32],
            vr: [[0; 16]; 128],
            lr: 0,
            ctr: 0,
            cr: 0,
            xer: 0,
            fpscr: 0,
        }
    }
}

pub struct Machine {
    pub ctx: Context,
    pub memory: GuestMemory,
    pub calls: Vec<u32>,
    pub call_budget: usize,
}
impl Default for Machine {
    fn default() -> Self {
        Self {
            ctx: Context::default(),
            memory: GuestMemory::default(),
            calls: Vec::new(),
            call_budget: 64,
        }
    }
}
impl Machine {
    /// Native calls model only returns to the function's entry LR. Other
    /// computed LR transfers require a control-flow implementation we lack.
    pub fn check_return_to(&self, expected: u32) -> Result<(), Fault> {
        let actual = (self.ctx.lr as u32) & !3;
        if actual == expected {
            Ok(())
        } else {
            Err(Fault::UnsupportedReturn { expected, actual })
        }
    }
    pub fn enter(&mut self, address: u32) -> Result<(), Fault> {
        if self.call_budget == 0 {
            return Err(Fault::CallBudgetExhausted);
        }
        self.call_budget -= 1;
        self.calls.push(address);
        Ok(())
    }
    pub fn ea(&self, ra: usize, displacement: i64) -> GuestAddr {
        GuestAddr(
            (if ra == 0 { 0 } else { self.ctx.gpr[ra] as u32 }).wrapping_add(displacement as u32),
        )
    }
    pub fn indexed_ea(&self, ra: usize, rb: usize) -> GuestAddr {
        self.ea(ra, self.ctx.gpr[rb] as i64)
    }
}

/// Checked arithmetic-data subset for lfs. No FP status/NaN semantics assumed.
pub fn exact_lfs(bits: u32, fpscr: u32) -> Result<f64, Fault> {
    let value = f32::from_bits(bits);
    if fpscr != 0 || !value.is_finite() || (value != 0.0 && !value.is_normal()) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok(f64::from(value))
}

/// Checked arithmetic-data subset for stfs; refuses lossy or exceptional casts.
pub fn exact_stfs(value: f64, fpscr: u32) -> Result<u32, Fault> {
    let single = value as f32;
    if fpscr != 0
        || !value.is_finite()
        || f64::from(single) != value
        || (single != 0.0 && !single.is_normal())
    {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok(single.to_bits())
}

/// Deliberately narrow arithmetic-data prototype: exact f32 operands/results,
/// default FPSCR. FPRF classification is not implemented; the caller must not
/// treat this as full architectural floating-point status validation.
pub fn exact_fadds(a: f64, b: f64, fpscr: u32) -> Result<f64, Fault> {
    let supported = |x: f64| {
        x.is_finite()
            && f64::from(x as f32) == x
            && (x == 0.0 || x.abs() >= f64::from(f32::MIN_POSITIVE))
    };
    if fpscr != 0 || !supported(a) || !supported(b) {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    let sum = a + b;
    // Error-free TwoSum detects small operands lost even in the f64 addition.
    let b_virtual = sum - a;
    let residue = (a - (sum - b_virtual)) + (b - b_virtual);
    let single = sum as f32;
    if residue != 0.0
        || !single.is_finite()
        || (single != 0.0 && !single.is_normal())
        || f64::from(single) != sum
    {
        return Err(Fault::UnsupportedFloatingPoint);
    }
    Ok(f64::from(single))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn big_endian_and_high_guest_address() {
        let mut m = GuestMemory::default();
        m.map(GuestAddr(0xffff_fff0), vec![0; 16]).unwrap();
        m.store_u32(GuestAddr(0xffff_fff0), 0x12345678).unwrap();
        assert_eq!(
            m.read::<4>(GuestAddr(0xffff_fff0), 1).unwrap(),
            [0x12, 0x34, 0x56, 0x78]
        );
        m.store_u64(GuestAddr(0xffff_fff8), u64::MAX).unwrap();
        assert_eq!(m.load_u64(GuestAddr(0xffff_fff8)).unwrap(), u64::MAX);
    }
    #[test]
    fn rejects_faults_without_partial_write() {
        let mut m = GuestMemory::default();
        m.map(GuestAddr(0x1000), vec![0; 8]).unwrap();
        assert_eq!(
            m.map(GuestAddr(0x1004), vec![0; 8]),
            Err(Fault::InvalidMapping)
        );
        assert!(matches!(
            m.store_u32(GuestAddr(0x1001), 7),
            Err(Fault::Misaligned { .. })
        ));
        assert!(matches!(
            m.write(GuestAddr(0x1004), [7; 8], 4),
            Err(Fault::Unmapped { .. })
        ));
        assert_eq!(m.load_u64(GuestAddr(0x1000)).unwrap(), 0);
        assert!(m.map(GuestAddr(u32::MAX), vec![0; 2]).is_err());
        assert!(m.read::<8>(GuestAddr(0xffff_fffc), 4).is_err());
    }
    #[test]
    fn effective_address_wraps_only_in_guest_width() {
        let mut m = Machine::default();
        m.ctx.gpr[3] = 0xfeed_beef_ffff_fffc;
        assert_eq!(m.ea(3, 8), GuestAddr(4));
        assert_eq!(m.ea(0, -4), GuestAddr(0xffff_fffc));
    }
    #[test]
    fn numerical_scope_is_enforced() {
        assert_eq!(exact_fadds(1.5, -0.5, 0), Ok(1.0));
        for (a, b, f) in [
            (f64::NAN, 1.0, 0),
            (f64::INFINITY, 1.0, 0),
            (1.0, 2_f64.powi(-30), 0),
            (1.0, 1.0, 1),
            (1.0, f64::from(f32::from_bits(1)), 0),
            (1.0, 2_f64.powi(-100), 0),
        ] {
            assert_eq!(exact_fadds(a, b, f), Err(Fault::UnsupportedFloatingPoint));
        }
        assert_eq!(
            exact_fadds(-0.0, -0.0, 0).unwrap().to_bits(),
            (-0_f64).to_bits()
        );
    }
    #[test]
    fn bounded_calls() {
        let mut m = Machine {
            call_budget: 1,
            ..Machine::default()
        };
        m.enter(0x1234).unwrap();
        assert_eq!(m.enter(0x1234), Err(Fault::CallBudgetExhausted));
        assert_eq!(m.calls, [0x1234]);
    }
}
