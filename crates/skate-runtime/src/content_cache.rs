//! NativeReadOnlyContentCacheV1: owned FIFO blocks for verified content handles.
//! This is a native performance policy, not a claim of console cache parity.
use serde::Serialize;
use std::io;

pub(super) const BLOCK_BYTES: usize = 4096;
pub(super) const ELEMENTS: usize = 256;
const PAYLOAD_BYTES: usize = BLOCK_BYTES * ELEMENTS;
const POLICY: &str = "NativeReadOnlyContentCacheV1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContentCacheReceipt {
    pub policy: &'static str,
    pub generation: u64,
    pub element_count: u32,
    pub block_bytes: u32,
    pub payload_capacity_bytes: usize,
    pub previous_capacity_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContentCacheReadReceipt {
    pub sequence: u64,
    pub generation: u64,
    pub handle: u32,
    pub position: u64,
    pub requested_bytes: u32,
    pub read_bytes: usize,
    pub hit_blocks: u64,
    pub miss_blocks: u64,
    pub host_read_bytes: u64,
    pub evictions: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContentCacheSnapshot {
    pub configuration: ContentCacheReceipt,
    pub resident_blocks: usize,
    pub resident_bytes: usize,
    pub last_read: Option<ContentCacheReadReceipt>,
}

#[derive(Debug)]
pub(super) enum CacheError {
    Unavailable,
    Host(io::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    handle: u32,
    offset: u64,
    valid: usize,
}

struct Storage {
    payload: Vec<u8>,
    entries: [Option<Entry>; ELEMENTS],
    next_victim: usize,
    configuration: ContentCacheReceipt,
}

#[derive(Default)]
pub(super) struct NativeContentCache {
    storage: Option<Storage>,
    generation: u64,
    sequence: u64,
    last_read: Option<ContentCacheReadReceipt>,
}

pub(super) struct PreparedRead {
    entries: [Option<Entry>; ELEMENTS],
    next_victim: usize,
    updates: Vec<(usize, Vec<u8>)>,
    receipt: ContentCacheReadReceipt,
}

fn zeroed(bytes: usize) -> Result<Vec<u8>, CacheError> {
    let mut payload = Vec::new();
    payload
        .try_reserve_exact(bytes)
        .map_err(|_| CacheError::Unavailable)?;
    payload.resize(bytes, 0);
    Ok(payload)
}

impl NativeContentCache {
    pub(super) fn configure(&mut self, args: [u32; 2]) -> Result<ContentCacheReceipt, CacheError> {
        self.configure_with(args, zeroed)
    }

    fn configure_with(
        &mut self,
        args: [u32; 2],
        allocate: impl FnOnce(usize) -> Result<Vec<u8>, CacheError>,
    ) -> Result<ContentCacheReceipt, CacheError> {
        if args != [0, ELEMENTS as u32] {
            return Err(CacheError::Unavailable);
        }
        let generation = self
            .generation
            .checked_add(1)
            .ok_or(CacheError::Unavailable)?;
        let payload = allocate(PAYLOAD_BYTES)?;
        if payload.len() != PAYLOAD_BYTES {
            return Err(CacheError::Unavailable);
        }
        let receipt = ContentCacheReceipt {
            policy: POLICY,
            generation,
            element_count: ELEMENTS as u32,
            block_bytes: BLOCK_BYTES as u32,
            payload_capacity_bytes: PAYLOAD_BYTES,
            previous_capacity_bytes: self.storage.as_ref().map_or(0, |s| s.payload.len()),
        };
        // No host read, cursor change or published state precedes allocation.
        self.storage = Some(Storage {
            payload,
            entries: [None; ELEMENTS],
            next_victim: 0,
            configuration: receipt.clone(),
        });
        self.generation = generation;
        self.last_read = None;
        Ok(receipt)
    }

    pub(super) fn configured(&self) -> bool {
        self.storage.is_some()
    }

    pub(super) fn snapshot(&self) -> Option<ContentCacheSnapshot> {
        let storage = self.storage.as_ref()?;
        Some(ContentCacheSnapshot {
            configuration: storage.configuration.clone(),
            resident_blocks: storage.entries.iter().flatten().count(),
            resident_bytes: storage
                .entries
                .iter()
                .flatten()
                .map(|entry| entry.valid)
                .sum(),
            last_read: self.last_read.clone(),
        })
    }

    pub(super) fn last_read(&self) -> Option<&ContentCacheReadReceipt> {
        self.last_read.as_ref()
    }

    pub(super) fn close(&mut self, handle: u32) {
        if let Some(storage) = &mut self.storage {
            for (slot, entry) in storage.entries.iter_mut().enumerate() {
                if entry.is_some_and(|entry| entry.handle == handle) {
                    *entry = None;
                    storage.payload[slot * BLOCK_BYTES..(slot + 1) * BLOCK_BYTES].fill(0);
                }
            }
        }
    }

    /// Fill private output bytes and stage a bounded replacement plan. Neither
    /// hits, misses, host failures nor allocation failures mutate the live cache.
    /// The caller preserves the owned file cursor and commits only after all
    /// guest outputs are validated and written under its exclusive process lease.
    pub(super) fn prepare_read(
        &self,
        handle: u32,
        position: u64,
        file_bytes: u64,
        requested_bytes: u32,
        output: &mut [u8],
        mut read_exact: impl FnMut(u64, &mut [u8]) -> io::Result<()>,
    ) -> Result<PreparedRead, CacheError> {
        let storage = self.storage.as_ref().ok_or(CacheError::Unavailable)?;
        if output.is_empty()
            || output.len() > requested_bytes as usize
            || position
                .checked_add(output.len() as u64)
                .is_none_or(|end| end > file_bytes)
        {
            return Err(CacheError::Unavailable);
        }
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or(CacheError::Unavailable)?;
        let mut plan = PreparedRead {
            entries: storage.entries,
            next_victim: storage.next_victim,
            updates: Vec::new(),
            receipt: ContentCacheReadReceipt {
                sequence,
                generation: self.generation,
                handle,
                position,
                requested_bytes,
                read_bytes: output.len(),
                hit_blocks: 0,
                miss_blocks: 0,
                host_read_bytes: 0,
                evictions: 0,
            },
        };
        plan.updates
            .try_reserve(ELEMENTS)
            .map_err(|_| CacheError::Unavailable)?;
        let mut copied = 0;
        while copied < output.len() {
            let offset = position + copied as u64;
            let block_offset = offset / BLOCK_BYTES as u64 * BLOCK_BYTES as u64;
            let block_len = (file_bytes - block_offset).min(BLOCK_BYTES as u64) as usize;
            let within = (offset - block_offset) as usize;
            let count = (block_len - within).min(output.len() - copied);
            let found = plan.entries.iter().position(|entry| {
                entry.is_some_and(|entry| entry.handle == handle && entry.offset == block_offset)
            });
            let slot = if let Some(slot) = found {
                if plan.entries[slot].expect("found entry").valid != block_len {
                    return Err(CacheError::Unavailable);
                }
                plan.receipt.hit_blocks += 1;
                slot
            } else {
                let slot = plan
                    .entries
                    .iter()
                    .position(Option::is_none)
                    .unwrap_or(plan.next_victim);
                let update = if let Some(index) = plan
                    .updates
                    .iter()
                    .position(|(updated, _)| *updated == slot)
                {
                    index
                } else {
                    let bytes = zeroed(BLOCK_BYTES)?;
                    plan.updates.push((slot, bytes));
                    plan.updates.len() - 1
                };
                read_exact(block_offset, &mut plan.updates[update].1[..block_len])
                    .map_err(CacheError::Host)?;
                plan.updates[update].1[block_len..].fill(0);
                plan.receipt.miss_blocks += 1;
                plan.receipt.host_read_bytes += block_len as u64;
                plan.receipt.evictions += u64::from(plan.entries[slot].is_some());
                plan.entries[slot] = Some(Entry {
                    handle,
                    offset: block_offset,
                    valid: block_len,
                });
                plan.next_victim = (slot + 1) % ELEMENTS;
                slot
            };
            let data = if let Some((_, bytes)) =
                plan.updates.iter().find(|(updated, _)| *updated == slot)
            {
                bytes.as_slice()
            } else {
                &storage.payload[slot * BLOCK_BYTES..(slot + 1) * BLOCK_BYTES]
            };
            output[copied..copied + count].copy_from_slice(&data[within..within + count]);
            copied += count;
        }
        Ok(plan)
    }

    /// Infallible commit after the caller's validated output writes. The plan
    /// never escapes the synchronous read; configuration cannot change between
    /// preparation and commit while that exclusive borrow/lease is held.
    pub(super) fn commit_read(&mut self, plan: PreparedRead) {
        debug_assert_eq!(plan.receipt.generation, self.generation);
        debug_assert_eq!(self.sequence.checked_add(1), Some(plan.receipt.sequence));
        let storage = self.storage.as_mut().expect("prepared configured cache");
        for (slot, bytes) in plan.updates {
            storage.payload[slot * BLOCK_BYTES..(slot + 1) * BLOCK_BYTES].copy_from_slice(&bytes);
        }
        storage.entries = plan.entries;
        storage.next_victim = plan.next_victim;
        self.sequence = plan.receipt.sequence;
        self.last_read = Some(plan.receipt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(bytes: usize) -> Vec<u8> {
        (0..bytes)
            .map(|i| ((i / BLOCK_BYTES) * 19 + i * 7 + i / 251) as u8)
            .collect()
    }

    fn prepare(
        cache: &NativeContentCache,
        handle: u32,
        data: &[u8],
        offset: usize,
        bytes: usize,
    ) -> (PreparedRead, Vec<u8>, Vec<(u64, usize)>) {
        let mut output = vec![0xa5; bytes];
        let mut reads = Vec::new();
        let plan = cache
            .prepare_read(
                handle,
                offset as u64,
                data.len() as u64,
                bytes as u32,
                &mut output,
                |at, buffer| {
                    reads.push((at, buffer.len()));
                    buffer.copy_from_slice(&data[at as usize..at as usize + buffer.len()]);
                    Ok(())
                },
            )
            .unwrap();
        (plan, output, reads)
    }

    #[test]
    fn real_owned_capacity_configuration_policy_and_failure_rollback() {
        let mut cache = NativeContentCache::default();
        assert_eq!(cache.snapshot(), None);
        let receipt = cache.configure([0, 256]).unwrap();
        assert_eq!(receipt.payload_capacity_bytes, 1_048_576);
        assert_eq!(cache.storage.as_ref().unwrap().payload.len(), 1_048_576);
        let data = content(BLOCK_BYTES + 19);
        let (plan, _, _) = prepare(&cache, 1, &data, 0, 20);
        cache.commit_read(plan);
        let before = cache.snapshot();
        let payload = cache.storage.as_ref().unwrap().payload.clone();
        for args in [[1, 256], [0, 0], [0, 255], [0, 257], [0, u32::MAX]] {
            assert!(cache.configure(args).is_err());
            assert_eq!(cache.snapshot(), before);
            assert_eq!(cache.storage.as_ref().unwrap().payload, payload);
        }
        assert!(
            cache
                .configure_with([0, 256], |_| Err(CacheError::Unavailable))
                .is_err()
        );
        assert_eq!(cache.snapshot(), before);
        assert_eq!(cache.storage.as_ref().unwrap().payload, payload);
        cache.generation = u64::MAX;
        assert!(
            cache
                .configure_with([0, 256], |_| panic!("overflow must precede allocation"))
                .is_err()
        );
        assert_eq!(cache.snapshot(), before);
        cache.generation = 1;
        let receipt = cache.configure([0, 256]).unwrap();
        assert_eq!(receipt.generation, 2);
        assert_eq!(receipt.previous_capacity_bytes, 1_048_576);
        assert_eq!(cache.snapshot().unwrap().resident_blocks, 0);
        let (plan, _, _) = prepare(&cache, 1, &data, 0, 20);
        cache.commit_read(plan);
        assert_eq!(cache.last_read().unwrap().sequence, 2);
    }

    #[test]
    fn misses_and_hits_match_independent_bytes_across_blocks_and_partial_eof() {
        let data = content(BLOCK_BYTES * 2 + 17);
        let mut cache = NativeContentCache::default();
        cache.configure([0, 256]).unwrap();
        let before = cache.snapshot();
        let (plan, output, reads) = prepare(&cache, 8, &data, BLOCK_BYTES - 3, BLOCK_BYTES + 20);
        assert_eq!(output, data[BLOCK_BYTES - 3..]);
        assert_eq!(
            reads,
            vec![(0, BLOCK_BYTES), (4096, BLOCK_BYTES), (8192, 17)]
        );
        assert_eq!(plan.receipt.miss_blocks, 3);
        assert_eq!(plan.receipt.host_read_bytes, data.len() as u64);
        assert_eq!(cache.snapshot(), before); // staged bytes are not live state
        cache.commit_read(plan);
        let (plan, output, reads) = prepare(&cache, 8, &data, BLOCK_BYTES - 3, BLOCK_BYTES + 20);
        assert_eq!(output, data[BLOCK_BYTES - 3..]);
        assert!(reads.is_empty());
        assert_eq!(plan.receipt.hit_blocks, 3);
        assert_eq!(plan.receipt.host_read_bytes, 0);
        cache.commit_read(plan);
        assert_eq!(cache.snapshot().unwrap().resident_bytes, data.len());
    }

    #[test]
    fn more_than_capacity_is_bounded_and_fifo_eviction_preserves_requested_bytes() {
        let data = content(BLOCK_BYTES * (ELEMENTS + 2) + 3);
        let mut cache = NativeContentCache::default();
        cache.configure([0, 256]).unwrap();
        let (plan, output, reads) = prepare(&cache, 1, &data, 0, data.len());
        assert_eq!(output, data);
        assert_eq!(reads.len(), 259);
        assert_eq!(plan.updates.len(), 256);
        assert_eq!(
            plan.updates.iter().map(|(_, b)| b.len()).sum::<usize>(),
            PAYLOAD_BYTES
        );
        assert_eq!(plan.receipt.evictions, 3);
        cache.commit_read(plan);
        assert_eq!(cache.snapshot().unwrap().resident_blocks, 256);
        assert_eq!(
            cache.snapshot().unwrap().resident_bytes,
            BLOCK_BYTES * 255 + 3
        );
        let (plan, output, reads) = prepare(&cache, 1, &data, BLOCK_BYTES * 3, 16);
        assert_eq!(output, data[BLOCK_BYTES * 3..BLOCK_BYTES * 3 + 16]);
        assert!(reads.is_empty());
        cache.commit_read(plan);
        let (plan, output, reads) = prepare(&cache, 1, &data, 0, 16);
        assert_eq!(output, data[..16]);
        assert_eq!(reads, vec![(0, BLOCK_BYTES)]);
        assert_eq!(plan.receipt.evictions, 1);
        cache.commit_read(plan);
    }

    #[test]
    fn failed_read_and_abandoned_plan_leave_live_payload_metadata_and_receipt_unchanged() {
        let data = content(BLOCK_BYTES * 4);
        let mut cache = NativeContentCache::default();
        cache.configure([0, 256]).unwrap();
        let (plan, _, _) = prepare(&cache, 7, &data, 0, 8);
        cache.commit_read(plan);
        let before = cache.snapshot();
        let payload = cache.storage.as_ref().unwrap().payload.clone();
        let mut output = vec![0; BLOCK_BYTES * 3];
        let mut misses = 0;
        let result = cache.prepare_read(
            7,
            0,
            data.len() as u64,
            output.len() as u32,
            &mut output,
            |at, buffer| {
                misses += 1;
                if misses == 2 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "injected real read failure",
                    ));
                }
                buffer.copy_from_slice(&data[at as usize..at as usize + buffer.len()]);
                Ok(())
            },
        );
        assert!(matches!(result, Err(CacheError::Host(_))));
        assert_eq!(cache.snapshot(), before);
        assert_eq!(cache.storage.as_ref().unwrap().payload, payload);
        let (plan, _, _) = prepare(&cache, 7, &data, BLOCK_BYTES, BLOCK_BYTES);
        drop(plan);
        assert_eq!(cache.snapshot(), before);
        assert_eq!(cache.storage.as_ref().unwrap().payload, payload);
        cache.sequence = u64::MAX;
        assert!(
            cache
                .prepare_read(7, 0, data.len() as u64, 16, &mut [0; 16], |_, _| panic!(
                    "sequence exhaustion precedes host reads"
                ))
                .is_err()
        );
        assert_eq!(cache.snapshot(), before);
    }

    #[test]
    fn handles_separate_identical_offsets_and_close_prevents_stale_reuse() {
        let mut cache = NativeContentCache::default();
        cache.configure([0, 256]).unwrap();
        let a = vec![11; BLOCK_BYTES];
        let b = vec![37; BLOCK_BYTES];
        for (handle, bytes) in [(0x5000_0000, &a), (0x5000_0004, &b)] {
            let (plan, output, reads) = prepare(&cache, handle, bytes, 0, 16);
            assert_eq!(output, bytes[..16]);
            assert_eq!(reads.len(), 1);
            cache.commit_read(plan);
        }
        cache.close(0x5000_0000);
        assert_eq!(cache.snapshot().unwrap().resident_blocks, 1);
        let (plan, output, reads) = prepare(&cache, 0x5000_0004, &b, 0, 16);
        assert_eq!(output, b[..16]);
        assert!(reads.is_empty());
        cache.commit_read(plan);
        let (plan, output, reads) = prepare(&cache, 0x5000_0008, &b, 0, 16);
        assert_eq!(output, b[..16]);
        assert_eq!(reads.len(), 1);
        cache.commit_read(plan);
    }
}
