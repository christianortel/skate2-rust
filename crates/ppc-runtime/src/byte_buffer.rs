//! Native byte-buffer copies across adjacent existing owned RAM mappings.
//! Scalar and instruction memory access contracts remain separate.

use crate::{Fault, GuestAddr, GuestMemory};

impl GuestMemory {
    fn buffer_end(address: GuestAddr, length: usize) -> Result<u64, Fault> {
        if length == 0 {
            return Err(Fault::InvalidMapping);
        }
        u64::from(address.0)
            .checked_add(length as u64)
            .filter(|&end| end <= 1_u64 << 32)
            .ok_or(Fault::Unmapped { address, length })
    }

    /// One nonempty part of the requested span, within an existing RAM region.
    /// Mapping insertion order does not determine guest-address adjacency.
    fn buffer_chunk(&self, cursor: u64, end: u64) -> Option<(usize, usize, usize)> {
        self.regions.iter().enumerate().find_map(|(index, region)| {
            let base = u64::from(region.base);
            let region_end = base + region.bytes.len() as u64;
            if base <= cursor && cursor < region_end {
                Some((
                    index,
                    (cursor - base) as usize,
                    (end.min(region_end) - cursor) as usize,
                ))
            } else {
                None
            }
        })
    }

    /// Validate a nonempty native byte buffer using only existing owned RAM.
    /// Every byte must be mapped, with no gap and no 32-bit address wrap.
    pub fn validate_buffer(&self, address: GuestAddr, length: usize) -> Result<(), Fault> {
        let end = Self::buffer_end(address, length)?;
        let mut cursor = u64::from(address.0);
        while cursor < end {
            let (_, _, count) = self
                .buffer_chunk(cursor, end)
                .ok_or(Fault::Unmapped { address, length })?;
            cursor += count as u64;
        }
        Ok(())
    }

    /// Copy a nonempty host buffer across adjacent owned RAM mappings.
    /// The first pass validates the entire span before any byte is changed.
    /// The second pass performs no allocations and does not alter mappings.
    pub fn write_buffer(&mut self, address: GuestAddr, value: &[u8]) -> Result<(), Fault> {
        self.validate_buffer(address, value.len())?;
        let end = u64::from(address.0) + value.len() as u64;
        let mut cursor = u64::from(address.0);
        let mut copied = 0;
        while cursor < end {
            // The exclusive mutable borrow prevents mappings from changing
            // between validation and copying, so every chunk remains valid.
            let (index, offset, count) = self
                .buffer_chunk(cursor, end)
                .expect("buffer coverage was validated before the first write");
            self.regions[index].bytes[offset..offset + count]
                .copy_from_slice(&value[copied..copied + count]);
            cursor += count as u64;
            copied += count;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_buffer_copies_the_observed_native_read_across_two_committed_pages() {
        let mut memory = GuestMemory::default();
        memory
            .map(GuestAddr(0x111a_0000), vec![0xa5; 0x10000])
            .unwrap();
        memory
            .map(GuestAddr(0x111b_0000), vec![0x5a; 0x10000])
            .unwrap();
        let pointers: Vec<_> = memory.regions.iter().map(|r| r.bytes.as_ptr()).collect();
        let value: Vec<_> = (0..0x57e0).map(|i| (i * 29) as u8).collect();
        memory
            .validate_buffer(GuestAddr(0x111a_f5c0), value.len())
            .unwrap();
        memory.write_buffer(GuestAddr(0x111a_f5c0), &value).unwrap();
        assert_eq!(memory.regions.len(), 2);
        assert_eq!(memory.regions[0].base, 0x111a_0000);
        assert_eq!(memory.regions[1].base, 0x111b_0000);
        assert_eq!(memory.regions[0].bytes.as_ptr(), pointers[0]);
        assert_eq!(memory.regions[1].bytes.as_ptr(), pointers[1]);
        assert_eq!(&memory.regions[0].bytes[..0xf5c0], &[0xa5; 0xf5c0]);
        assert_eq!(&memory.regions[0].bytes[0xf5c0..], &value[..0xa40]);
        assert_eq!(&memory.regions[1].bytes[..0x4da0], &value[0xa40..]);
        assert!(memory.regions[1].bytes[0x4da0..].iter().all(|&b| b == 0x5a));
    }

    #[test]
    fn byte_buffer_follows_addresses_instead_of_mapping_insertion_order() {
        let mut memory = GuestMemory::default();
        memory.map(GuestAddr(0x2008), vec![0x33; 8]).unwrap();
        memory.map(GuestAddr(0x2000), vec![0x11; 4]).unwrap();
        memory.map(GuestAddr(0x2004), vec![0x22; 4]).unwrap();
        memory.write_buffer(GuestAddr(0x2001), &[7; 14]).unwrap();
        assert_eq!(
            memory.read::<4>(GuestAddr(0x2000), 1).unwrap(),
            [0x11, 7, 7, 7]
        );
        assert_eq!(memory.read::<4>(GuestAddr(0x2004), 1).unwrap(), [7; 4]);
        assert_eq!(
            memory.read::<8>(GuestAddr(0x2008), 1).unwrap(),
            [7, 7, 7, 7, 7, 7, 7, 0x33]
        );
        assert_eq!(
            memory.regions.iter().map(|r| r.base).collect::<Vec<_>>(),
            [0x2008, 0x2000, 0x2004]
        );
    }

    #[test]
    fn byte_buffer_rejects_a_gap_after_a_valid_prefix_before_any_write() {
        let mut memory = GuestMemory::default();
        memory.map(GuestAddr(0x1000), vec![0xa1; 4]).unwrap();
        memory.map(GuestAddr(0x1005), vec![0xb2; 4]).unwrap();
        let expected = Err(Fault::Unmapped {
            address: GuestAddr(0x1002),
            length: 6,
        });
        assert_eq!(memory.validate_buffer(GuestAddr(0x1002), 6), expected);
        assert_eq!(memory.write_buffer(GuestAddr(0x1002), &[0; 6]), expected);
        assert_eq!(memory.read::<4>(GuestAddr(0x1000), 1).unwrap(), [0xa1; 4]);
        assert_eq!(memory.read::<4>(GuestAddr(0x1005), 1).unwrap(), [0xb2; 4]);
    }

    #[test]
    fn byte_buffer_rejects_zero_and_address_overflow_without_mutating_memory() {
        let mut memory = GuestMemory::default();
        memory.map(GuestAddr(0xffff_fff0), vec![0xa5; 16]).unwrap();
        assert_eq!(
            memory.validate_buffer(GuestAddr(0xffff_fff0), 0),
            Err(Fault::InvalidMapping)
        );
        assert_eq!(
            memory.write_buffer(GuestAddr(0xffff_fff0), &[]),
            Err(Fault::InvalidMapping)
        );
        let expected = Err(Fault::Unmapped {
            address: GuestAddr(0xffff_fffc),
            length: 8,
        });
        assert_eq!(memory.validate_buffer(GuestAddr(0xffff_fffc), 8), expected);
        assert_eq!(
            memory.write_buffer(GuestAddr(0xffff_fffc), &[0; 8]),
            expected
        );
        assert_eq!(
            memory.read::<16>(GuestAddr(0xffff_fff0), 1).unwrap(),
            [0xa5; 16]
        );
        memory.write_buffer(GuestAddr(u32::MAX), &[0x7b]).unwrap();
        assert_eq!(memory.read::<1>(GuestAddr(u32::MAX), 1).unwrap(), [0x7b]);
    }

    #[test]
    fn byte_buffer_keeps_existing_scalar_and_single_mapping_contracts_strict() {
        let mut memory = GuestMemory::default();
        memory.map(GuestAddr(0x1000), vec![0xa1; 4]).unwrap();
        memory.map(GuestAddr(0x1004), vec![0xb2; 4]).unwrap();
        assert_eq!(memory.validate_buffer(GuestAddr(0x1002), 4), Ok(()));
        assert!(memory.validate_range(GuestAddr(0x1002), 4, 1).is_err());
        assert!(memory.read::<4>(GuestAddr(0x1002), 1).is_err());
        assert!(memory.write_slice(GuestAddr(0x1002), &[0; 4], 1).is_err());
        assert_eq!(memory.read::<4>(GuestAddr(0x1000), 1).unwrap(), [0xa1; 4]);
        assert_eq!(memory.read::<4>(GuestAddr(0x1004), 1).unwrap(), [0xb2; 4]);
    }
}
