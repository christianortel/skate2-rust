//! Bounded native notification ownership with one explicitly partial publisher.
//!
//! The actual Windows assigned-drive-letter mask is sampled at construction and
//! accepted polls. A changed mask publishes storage ID11, without an initial
//! event. This is logical-volume membership only, not physical/media presence.
//! No sign-in, Guide UI, Live, friends or other platform events are invented.
//! Whole consumers823BFD68 and828DD560 prove storage11's parameter is dead on
//! their exact routes: only the ID is written and the parameter is unspecified.
//! The manager's other IDs9/10 have live parameters and no publisher here.
//! Raw image SHA256 de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11.
use crate::{NativeKernel, ServiceOutput};
use native_platform::volumes::{LogicalDrives, query_logical_drives};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::{
    collections::VecDeque,
    io,
    sync::atomic::{AtomicU32, Ordering},
};

const CREATE: u32 = 0x82d0_81fc;
const POLL: u32 = 0x82d0_806c;
const CLOSE: u32 = 0x82d0_880c;
const STORAGE: u32 = 11;
const LISTENER_LIMIT: usize = 32;
const QUEUE_LIMIT: usize = 64;
static NEXT_HANDLE: AtomicU32 = AtomicU32::new(0x6000_0000);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NotificationListenerSnapshot {
    pub handle: u32,
    pub mask: u64,
    pub maximum_version: u32,
    pub pending_storage_changes: usize,
    pub queue_not_empty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeNotificationsSnapshot {
    pub backend: &'static str,
    pub mapped_source_scope: &'static str,
    pub guest_parameter_coverage: &'static str,
    pub baseline_assigned_letters: Option<u32>,
    pub observed_change_sequence: u64,
    pub successful_os_observations: u64,
    pub last_query_error: Option<String>,
    pub listener_limit: usize,
    pub queue_limit: usize,
    pub listeners: Vec<NotificationListenerSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "operation")]
pub enum NativeNotificationReceipt {
    Created {
        handle: u32,
        mask: u64,
        maximum_version: u32,
        baseline_assigned_letters: u32,
        observation_sequence: u64,
        initial_notifications: usize,
    },
    Polled {
        handle: u32,
        match_id: u32,
        previous_assigned_letters: u32,
        observed_assigned_letters: u32,
        observed_change_sequence: u64,
        observation_sequence: u64,
        returned_id: Option<u32>,
        delivered_storage_change: Option<StorageMembershipChange>,
        id_output_address: u32,
        parameter_output_address: u32,
        id_output_bytes: usize,
        parameter_output_bytes: usize,
        parameter_coverage: &'static str,
        remaining_storage_changes: usize,
    },
    Closed {
        handle: u32,
        removed_subscription: bool,
        discarded_storage_changes: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StorageMembershipChange {
    // These are real internal source provenance, never a guessed guest payload.
    pub previous_letters: u32,
    pub current_letters: u32,
    pub sequence: u64,
}

struct Listener {
    handle: u32,
    mask: u64,
    maximum_version: u32,
    queue: VecDeque<StorageMembershipChange>,
}

pub(super) struct NativeNotifications {
    listeners: Vec<Listener>,
    baseline: Option<u32>,
    changes: u64,
    observations: u64,
    last_error: Option<String>,
}

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

fn word(machine: &Machine, register: usize, target: u32) -> Result<u32, Fault> {
    machine.require_known_gprs(1 << register)?;
    let raw = machine.ctx.gpr[register];
    let low = raw as u32;
    if raw != u64::from(low) && raw != low as i32 as i64 as u64 {
        return Err(unavailable(target));
    }
    Ok(low)
}

fn caller(machine: &Machine, target: u32, pc: u32, instruction: u32, lr: u32) -> Result<(), Fault> {
    if !machine.exclusive_single_thread
        || machine.last_pc != Some(pc)
        || machine.memory.load_u32(GuestAddr(pc))? != instruction
        || (machine.ctx.lr != u64::from(lr) && machine.ctx.lr != lr as i32 as i64 as u64)
        || !word(machine, 1, target)?.is_multiple_of(16)
    {
        return Err(unavailable(target));
    }
    Ok(())
}

fn create_mask(machine: &Machine, target: u32) -> Result<u64, Fault> {
    let (return_pc, mask) = match machine.ctx.lr as u32 {
        0x82c6_2014 => (0x82c6_2014, 0xef),
        0x828d_cdec => {
            // The whole 448B object's constructor keeps its allocation in both
            // r28 and r31 until this call. Its final vtable is installed before
            // requesting a system-only listener. The handle at +424 and global
            // publication are written by the original caller after return;
            // their previous, uninitialized bytes are not an input contract.
            let object = word(machine, 31, target)?;
            if object != word(machine, 28, target)?
                || machine.memory.load_u32(GuestAddr(0x828d_cde8))? != 0x4839_3319
            {
                return Err(unavailable(target));
            }
            machine.memory.validate_range(GuestAddr(object), 448, 4)?;
            if machine.memory.load_u32(GuestAddr(object))? != 0x8200_5c00 {
                return Err(unavailable(target));
            }
            let companion = machine.memory.load_u32(GuestAddr(object + 4))?;
            if companion == 0 {
                return Err(unavailable(target));
            }
            machine
                .memory
                .validate_range(GuestAddr(companion), 440, 4)?;
            if machine.memory.load_u32(GuestAddr(companion + 112))? != object + 8 {
                return Err(unavailable(target));
            }
            (0x828d_cdec, 1)
        }
        _ => return Err(unavailable(target)),
    };
    caller(machine, target, 0x82c7_0104, 0x4809_80f8, return_pc)?;
    machine.require_known_gprs(0b11 << 3)?;
    if machine.ctx.gpr[3] != mask || machine.ctx.gpr[4] != 3 {
        return Err(unavailable(target));
    }
    Ok(mask)
}

struct Poll {
    handle: u32,
    filter: u32,
    id_output: u32,
    parameter_output: u32,
    storage_parameter_dead: bool,
}

fn poll_context(machine: &Machine, target: u32) -> Result<Poll, Fault> {
    let pc = machine.last_pc.ok_or_else(|| unavailable(target))?;
    let (instruction, filter, dead) = match pc {
        0x82c6_19c4 => (0x480a_66a9, 0x0200_0002, false),
        0x82c6_174c => (0x480a_6921, 0x0400_0002, false),
        0x82c6_176c => (0x480a_6901, 0x0400_0003, false),
        0x82c6_178c => (0x480a_68e1, 0x0400_0001, false),
        0x82c6_1a9c => (0x480a_65d1, 0x0200_0001, false),
        0x82c6_1b9c => (0x480a_64d1, 9, false),
        0x82c6_1bf0 => (0x480a_647d, 9, false),
        0x82c6_1da4 => (0x480a_62c9, 10, false),
        0x82c6_1de4 => (0x480a_6289, 14, false),
        0x823b_fe34 => (0x4894_8239, STORAGE, true),
        0x828d_d8b4 => (0x4842_a7b9, 0, true),
        _ => return Err(unavailable(target)),
    };
    if target != POLL {
        return Err(unavailable(target));
    }
    caller(machine, target, pc, instruction, pc + 4)?;
    let stack = word(machine, 1, target)?;
    let id_output = word(machine, 5, target)?;
    let parameter_output = word(machine, 6, target)?;
    // Output layout and storage-parameter consumption are independent source
    // facts. The manager ignores storage11 but still uses the standard layout.
    let (id_offset, param_offset) = match pc {
        0x823b_fe34 => (0x50, 0x54),
        _ => (0x54, 0x50),
    };
    if word(machine, 4, target)? != filter
        || stack.checked_add(id_offset) != Some(id_output)
        || stack.checked_add(param_offset) != Some(parameter_output)
    {
        return Err(unavailable(target));
    }
    // The unused parameter must still be a valid exact pointer, but its old
    // bytes are never read, interpreted, initialized or copied.
    machine.memory.validate_range(GuestAddr(id_output), 4, 4)?;
    machine
        .memory
        .validate_range(GuestAddr(parameter_output), 4, 4)?;
    Ok(Poll {
        handle: word(machine, 3, target)?,
        filter,
        id_output,
        parameter_output,
        storage_parameter_dead: dead,
    })
}

impl NativeNotifications {
    fn bind() -> io::Result<Self> {
        if !cfg!(windows) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows logical-volume notification source only",
            ));
        }
        let mut listeners = Vec::new();
        listeners
            .try_reserve_exact(LISTENER_LIMIT)
            .map_err(io::Error::other)?;
        Ok(Self {
            listeners,
            baseline: None,
            changes: 0,
            observations: 0,
            last_error: None,
        })
    }

    pub(super) fn is_handle_namespace(handle: u32) -> bool {
        (0x6000_0000..0x7000_0000).contains(&handle)
    }

    fn snapshot(&self) -> NativeNotificationsSnapshot {
        NativeNotificationsSnapshot {
            backend: "RustNativeLogicalVolumeNotificationsV1",
            mapped_source_scope: "Only actual Windows assigned-logical-drive membership changes sampled at accepted calls; no initial events, physical/media, sign-in, UI, Live or friends sources",
            guest_parameter_coverage: "Storage parameter unspecified and unwritten; only exact whole-proved parameter-dead consumer supported",
            baseline_assigned_letters: self.baseline,
            observed_change_sequence: self.changes,
            successful_os_observations: self.observations,
            last_query_error: self.last_error.clone(),
            listener_limit: LISTENER_LIMIT,
            queue_limit: QUEUE_LIMIT,
            listeners: self
                .listeners
                .iter()
                .map(|l| NotificationListenerSnapshot {
                    handle: l.handle,
                    mask: l.mask,
                    maximum_version: l.maximum_version,
                    pending_storage_changes: l.queue.len(),
                    queue_not_empty: !l.queue.is_empty(),
                })
                .collect(),
        }
    }

    fn query(
        &mut self,
        query: impl FnOnce() -> io::Result<LogicalDrives>,
        target: u32,
    ) -> Result<u32, Fault> {
        match query() {
            Ok(value)
                if value.assigned_letters != 0 && value.assigned_letters & !0x03ff_ffff == 0 =>
            {
                self.last_error = None;
                Ok(value.assigned_letters)
            }
            other => {
                self.last_error = Some(match other {
                    Err(error) => error.to_string(),
                    Ok(_) => "invalid logical-drive observation".into(),
                });
                Err(unavailable(target))
            }
        }
    }

    fn stage_change(
        &mut self,
        current: u32,
        target: u32,
    ) -> Result<Option<StorageMembershipChange>, Fault> {
        let Some(previous) = self.baseline else {
            return Ok(None);
        };
        if previous == current {
            return Ok(None);
        }
        let sequence = self
            .changes
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?;
        for listener in &mut self.listeners {
            if listener.mask & 1 != 0 {
                if listener.queue.len() >= QUEUE_LIMIT {
                    return Err(unavailable(target));
                }
                listener
                    .queue
                    .try_reserve(1)
                    .map_err(|_| unavailable(target))?;
            }
        }
        Ok(Some(StorageMembershipChange {
            previous_letters: previous,
            current_letters: current,
            sequence,
        }))
    }

    fn commit_observation(&mut self, current: u32, change: Option<StorageMembershipChange>) {
        if let Some(change) = change {
            self.changes = change.sequence;
            for listener in &mut self.listeners {
                // Storage is system area0/version0, accepted by this mask and
                // every supported maximum. No other publisher is implemented.
                if listener.mask & 1 != 0 {
                    listener.queue.push_back(StorageMembershipChange {
                        previous_letters: change.previous_letters,
                        current_letters: change.current_letters,
                        sequence: change.sequence,
                    });
                }
            }
        }
        self.baseline = Some(current);
        self.observations += 1; // Checked before every observation commit.
    }

    fn service_with_query(
        &mut self,
        machine: &mut Machine,
        ordinal: u16,
        target: u32,
        query: impl FnOnce() -> io::Result<LogicalDrives>,
    ) -> Result<(u32, NativeNotificationReceipt), Fault> {
        if ordinal != 207 && self.observations == u64::MAX {
            return Err(unavailable(target));
        }
        match ordinal {
            650 => {
                if target != CREATE {
                    return Err(unavailable(target));
                }
                let mask = create_mask(machine, target)?;
                if self.listeners.len() >= LISTENER_LIMIT {
                    return Err(unavailable(target));
                }
                let mut queue = VecDeque::new();
                queue
                    .try_reserve_exact(QUEUE_LIMIT)
                    .map_err(|_| unavailable(target))?;
                let current = self.query(query, target)?;
                let change = self.stage_change(current, target)?;
                let handle = NEXT_HANDLE
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                        (n < 0x6fff_fffc).then(|| n + 4)
                    })
                    .map_err(|_| unavailable(target))?;
                // Existing subscribers get a real newly observed change. The
                // new listener starts at this observation, with no replay.
                self.commit_observation(current, change);
                self.listeners.push(Listener {
                    handle,
                    mask,
                    maximum_version: 3,
                    queue,
                });
                Ok((
                    handle,
                    NativeNotificationReceipt::Created {
                        handle,
                        mask,
                        maximum_version: 3,
                        baseline_assigned_letters: current,
                        observation_sequence: self.observations,
                        initial_notifications: 0,
                    },
                ))
            }
            651 => {
                let poll = poll_context(machine, target)?;
                let index = self
                    .listeners
                    .iter()
                    .position(|l| l.handle == poll.handle)
                    .ok_or_else(|| unavailable(target))?;
                let current = self.query(query, target)?;
                let previous = self.baseline.ok_or_else(|| unavailable(target))?;
                let change = self.stage_change(current, target)?;
                // All fallible validations/reservations precede source/queue
                // mutation. The exact prevalidated BE32 store cannot allocate.
                let deliver = poll.storage_parameter_dead
                    && (!self.listeners[index].queue.is_empty() || change.is_some());
                if deliver {
                    machine
                        .memory
                        .store_u32(GuestAddr(poll.id_output), STORAGE)?;
                }
                self.commit_observation(current, change);
                let delivered_storage_change = if deliver {
                    Some(
                        self.listeners[index]
                            .queue
                            .pop_front()
                            .expect("staged storage change"),
                    )
                } else {
                    None
                };
                Ok((
                    u32::from(deliver),
                    NativeNotificationReceipt::Polled {
                        handle: poll.handle,
                        match_id: poll.filter,
                        previous_assigned_letters: previous,
                        observed_assigned_letters: current,
                        observed_change_sequence: self.changes,
                        observation_sequence: self.observations,
                        returned_id: deliver.then_some(STORAGE),
                        delivered_storage_change,
                        id_output_address: poll.id_output,
                        parameter_output_address: poll.parameter_output,
                        id_output_bytes: usize::from(deliver) * 4,
                        parameter_output_bytes: 0,
                        parameter_coverage: "Unspecified and unwritten; no parameter-consuming storage route supported",
                        remaining_storage_changes: self.listeners[index].queue.len(),
                    },
                ))
            }
            207 => {
                if target != CLOSE {
                    return Err(unavailable(target));
                }
                caller(machine, target, 0x82c7_00d4, 0x4e80_0421, 0x82c7_00d8)?;
                let sp = word(machine, 1, target)?;
                let outer = sp.checked_add(0x58).ok_or_else(|| unavailable(target))?;
                if machine.memory.load_u32(GuestAddr(outer))? != 0x82c6_2ae0
                    || machine.memory.load_u32(GuestAddr(0x82d2_bdb0))? != 0x82d2_bd84
                    || machine.memory.load_u32(GuestAddr(0x82d2_bd88))? != CLOSE
                {
                    return Err(unavailable(target));
                }
                let handle = word(machine, 3, target)?;
                let found = self.listeners.iter().position(|l| l.handle == handle);
                let removed = found.map(|i| self.listeners.remove(i));
                Ok((
                    if removed.is_some() { 0 } else { 0xc000_0008 },
                    NativeNotificationReceipt::Closed {
                        handle,
                        removed_subscription: removed.is_some(),
                        discarded_storage_changes: removed.map_or(0, |l| l.queue.len()),
                    },
                ))
            }
            _ => Err(unavailable(target)),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use ppc_runtime::Services;

    const STACK: u32 = 0x8000;
    const POLLS: [(u32, u32, u32); 10] = [
        (0x82c6_19c4, 0x480a_66a9, 0x0200_0002),
        (0x82c6_174c, 0x480a_6921, 0x0400_0002),
        (0x82c6_176c, 0x480a_6901, 0x0400_0003),
        (0x82c6_178c, 0x480a_68e1, 0x0400_0001),
        (0x82c6_1a9c, 0x480a_65d1, 0x0200_0001),
        (0x82c6_1b9c, 0x480a_64d1, 9),
        (0x82c6_1bf0, 0x480a_647d, 9),
        (0x82c6_1da4, 0x480a_62c9, 10),
        (0x82c6_1de4, 0x480a_6289, 14),
        (0x823b_fe34, 0x4894_8239, STORAGE),
    ];

    fn fixture() -> (Machine, NativeKernel) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x6000;
        let mut regions = vec![
            (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
            (GuestAddr(0x6150), vec![0; 4]),
            (GuestAddr(0x4073), vec![1]),
            (GuestAddr(STACK), vec![0xa5; 256]),
            (
                GuestAddr(0x82c7_0104),
                0x4809_80f8_u32.to_be_bytes().to_vec(),
            ),
            (
                GuestAddr(0x82c7_00d4),
                0x4e80_0421_u32.to_be_bytes().to_vec(),
            ),
            (
                GuestAddr(0x82d2_bdb0),
                0x82d2_bd84_u32.to_be_bytes().to_vec(),
            ),
            (GuestAddr(0x82d2_bd88), CLOSE.to_be_bytes().to_vec()),
        ];
        regions.extend(
            POLLS.map(|(pc, instruction, _)| (GuestAddr(pc), instruction.to_be_bytes().to_vec())),
        );
        m.memory.map_regions_atomic(regions).unwrap();
        k.imports.insert(CREATE, ("xam.xex".into(), 650));
        k.imports.insert(POLL, ("xam.xex".into(), 651));
        k.imports.insert(CLOSE, ("xboxkrnl.exe".into(), 207));
        create_context(&mut m);
        (m, k)
    }

    fn create_context(m: &mut Machine) {
        m.last_pc = Some(0x82c7_0104);
        m.ctx.lr = 0x82c6_2014;
        m.ctx.gpr[1] = u64::from(STACK);
        m.ctx.gpr[3..5].copy_from_slice(&[0xef, 3]);
        m.mark_gprs_known((1 << 1) | (0b11 << 3));
    }

    const SYSTEM_OBJECT: u32 = 0x10000;
    const SYSTEM_COMPANION: u32 = 0x11000;

    fn system_fixture() -> (Machine, NativeKernel) {
        let (mut m, k) = fixture();
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(SYSTEM_OBJECT), vec![0xa5; 448]),
                (GuestAddr(SYSTEM_COMPANION), vec![0x5a; 440]),
                (
                    GuestAddr(0x828d_cde8),
                    0x4839_3319_u32.to_be_bytes().to_vec(),
                ),
            ])
            .unwrap();
        for (address, value) in [
            (SYSTEM_OBJECT, 0x8200_5c00),
            (SYSTEM_OBJECT + 4, SYSTEM_COMPANION),
            (SYSTEM_COMPANION + 112, SYSTEM_OBJECT + 8),
        ] {
            m.memory.store_u32(GuestAddr(address), value).unwrap();
        }
        (m, k)
    }

    fn system_create_context(m: &mut Machine) {
        create_context(m);
        m.ctx.lr = 0x828d_cdec;
        m.ctx.gpr[3] = 1;
        m.ctx.gpr[28] = u64::from(SYSTEM_OBJECT);
        m.ctx.gpr[31] = u64::from(SYSTEM_OBJECT);
        m.mark_gprs_known((1 << 28) | (1 << 31));
    }

    fn poll(m: &mut Machine, handle: u32, index: usize) {
        let (pc, _, filter) = POLLS[index];
        m.last_pc = Some(pc);
        m.ctx.lr = u64::from(pc + 4);
        m.ctx.gpr[1] = u64::from(STACK);
        let (id, parameter) = if filter == STORAGE {
            (0x50, 0x54)
        } else {
            (0x54, 0x50)
        };
        m.ctx.gpr[3..7].copy_from_slice(&[
            u64::from(handle),
            u64::from(filter),
            u64::from(STACK + id),
            u64::from(STACK + parameter),
        ]);
        m.mark_gprs_known((1 << 1) | (0b1111 << 3));
    }

    fn close(m: &mut Machine, handle: u32) {
        m.last_pc = Some(0x82c7_00d4);
        m.ctx.lr = 0x82c7_00d8;
        m.ctx.gpr[1] = u64::from(STACK);
        m.ctx.gpr[3] = u64::from(handle);
        m.mark_gprs_known((1 << 1) | (1 << 3));
        m.memory
            .store_u32(GuestAddr(STACK + 0x58), 0x82c6_2ae0)
            .unwrap();
    }

    fn observation(mask: u32) -> io::Result<LogicalDrives> {
        Ok(LogicalDrives {
            assigned_letters: mask,
        })
    }

    #[test]
    fn manager_unfiltered_poll_uses_standard_outputs_with_dead_storage_parameter() {
        let (mut m, _) = system_fixture();
        system_create_context(&mut m);
        let mut hub = NativeNotifications::bind().unwrap();
        let (handle, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(4))
            .unwrap();
        m.memory
            .map(
                GuestAddr(0x828d_d8b4),
                0x4842_a7b9u32.to_be_bytes().to_vec(),
            )
            .unwrap();
        m.last_pc = Some(0x828d_d8b4);
        m.ctx.lr = 0x828d_d8b8;
        m.ctx.gpr[3..7].copy_from_slice(&[
            u64::from(handle),
            0,
            u64::from(STACK + 0x54),
            u64::from(STACK + 0x50),
        ]);
        let before = m.memory.read::<256>(GuestAddr(STACK), 1).unwrap();
        let (returned, empty) = hub
            .service_with_query(&mut m, 651, POLL, || observation(4))
            .unwrap();
        assert_eq!(returned, 0);
        assert_eq!(m.memory.read::<256>(GuestAddr(STACK), 1).unwrap(), before);
        assert!(matches!(
            empty,
            NativeNotificationReceipt::Polled {
                match_id: 0,
                returned_id: None,
                id_output_bytes: 0,
                parameter_output_bytes: 0,
                ..
            }
        ));
        let (returned, delivered) = hub
            .service_with_query(&mut m, 651, POLL, || observation(12))
            .unwrap();
        assert_eq!(returned, 1);
        let after = m.memory.read::<256>(GuestAddr(STACK), 1).unwrap();
        assert_eq!(&after[..0x54], &before[..0x54]);
        assert_eq!(&after[0x58..], &before[0x58..]);
        assert_eq!(m.memory.load_u32(GuestAddr(STACK + 0x54)).unwrap(), 11);
        assert!(matches!(delivered, NativeNotificationReceipt::Polled {
            match_id:0, returned_id:Some(11), id_output_address, parameter_output_address,
            id_output_bytes:4, parameter_output_bytes:0, ..
        } if id_output_address==STACK+0x54 && parameter_output_address==STACK+0x50));
        let state = hub.snapshot();
        m.ctx.gpr[5..7].copy_from_slice(&[u64::from(STACK + 0x50), u64::from(STACK + 0x54)]);
        assert!(
            hub.service_with_query(&mut m, 651, POLL, || panic!(
                "swapped manager outputs queried OS"
            ))
            .is_err()
        );
        assert_eq!(hub.snapshot(), state);
        assert_eq!(m.memory.read::<256>(GuestAddr(STACK), 1).unwrap(), after);
    }

    #[test]
    fn actual_windows_baseline_constructor_owns_empty_subscription_and_exact_abi_receipt() {
        let (mut m, mut k) = fixture();
        k.enable_native_storage_notifications().unwrap();
        assert!(k.enable_native_storage_notifications().is_err());
        assert_eq!(
            k.native_notifications_snapshot()
                .unwrap()
                .baseline_assigned_letters,
            None
        );
        for register in 5..13 {
            m.invalidate_gpr(register, 0xdead);
        }
        let bytes = m.memory.read::<256>(GuestAddr(STACK), 1).unwrap();
        k.call(&mut m, CREATE).unwrap();
        let h = m.ctx.gpr[3] as u32;
        let state = k.native_notifications_snapshot().unwrap();
        assert!(NativeNotifications::is_handle_namespace(h));
        assert_ne!(state.baseline_assigned_letters.unwrap(), 0);
        assert_eq!(state.successful_os_observations, 1);
        assert_eq!(state.observed_change_sequence, 0);
        assert_eq!(state.listeners[0].pending_storage_changes, 0);
        assert!(!state.listeners[0].queue_not_empty);
        assert_eq!(m.memory.read::<256>(GuestAddr(STACK), 1).unwrap(), bytes);
        assert_eq!(k.calls[0].arguments, [Some(0xef), Some(3)]);
        assert!(matches!(
            &k.calls[0].outputs[0],
            ServiceOutput::NativeNotification {
                receipt: NativeNotificationReceipt::Created {
                    mask: 0xef,
                    maximum_version: 3,
                    initial_notifications: 0,
                    ..
                }
            }
        ));
        for index in 0..9 {
            poll(&mut m, h, index);
            k.call(&mut m, POLL).unwrap();
            assert_eq!(m.ctx.gpr[3], 0);
            assert_eq!(
                m.memory.read::<8>(GuestAddr(STACK + 0x50), 1).unwrap(),
                [0xa5; 8]
            );
            assert_eq!(k.calls.last().unwrap().arguments.len(), 4);
            assert!(matches!(
                &k.calls.last().unwrap().outputs[0],
                ServiceOutput::NativeNotification {
                    receipt: NativeNotificationReceipt::Polled {
                        returned_id: None,
                        id_output_bytes: 0,
                        parameter_output_bytes: 0,
                        ..
                    }
                }
            ));
        }
        close(&mut m, h);
        k.call(&mut m, CLOSE).unwrap();
        assert_eq!(m.ctx.gpr[3], 0);
        assert_eq!(k.calls.last().unwrap().arguments, [Some(h)]);
        assert!(
            k.native_notifications_snapshot()
                .unwrap()
                .listeners
                .is_empty()
        );
        close(&mut m, h);
        k.call(&mut m, CLOSE).unwrap();
        assert_eq!(m.ctx.gpr[3], 0xc000_0008);
    }

    #[test]
    fn actual_windows_system_constructor_adds_distinct_owned_subscription_without_guest_writes() {
        let (mut m, mut k) = system_fixture();
        k.enable_native_storage_notifications().unwrap();
        k.call(&mut m, CREATE).unwrap();
        let first = m.ctx.gpr[3] as u32;
        system_create_context(&mut m);
        let object = m.memory.read::<448>(GuestAddr(SYSTEM_OBJECT), 4).unwrap();
        let companion = m
            .memory
            .read::<440>(GuestAddr(SYSTEM_COMPANION), 4)
            .unwrap();
        let stack = m.memory.read::<256>(GuestAddr(STACK), 1).unwrap();
        k.call(&mut m, CREATE).unwrap();
        let second = m.ctx.gpr[3] as u32;
        assert_ne!(first, second);
        let state = k.native_notifications_snapshot().unwrap();
        assert_eq!(state.successful_os_observations, 2);
        assert_eq!(state.listeners.len(), 2);
        assert_eq!(state.listeners[0].mask, 0xef);
        assert_eq!(state.listeners[1].handle, second);
        assert_eq!(state.listeners[1].mask, 1);
        assert_eq!(state.listeners[1].maximum_version, 3);
        assert_eq!(state.listeners[1].pending_storage_changes, 0);
        assert_eq!(
            m.memory.read::<448>(GuestAddr(SYSTEM_OBJECT), 4).unwrap(),
            object
        );
        assert_eq!(
            m.memory
                .read::<440>(GuestAddr(SYSTEM_COMPANION), 4)
                .unwrap(),
            companion
        );
        assert_eq!(m.memory.read::<256>(GuestAddr(STACK), 1).unwrap(), stack);
        assert_eq!(k.calls.last().unwrap().arguments, [Some(1), Some(3)]);
        assert!(matches!(
            &k.calls.last().unwrap().outputs[0],
            ServiceOutput::NativeNotification {
                receipt: NativeNotificationReceipt::Created {
                    handle,
                    mask: 1,
                    maximum_version: 3,
                    initial_notifications: 0,
                    ..
                }
            } if *handle == second
        ));
    }

    #[test]
    fn system_subscription_has_independent_source_history_and_retains_other_owner_on_close() {
        let (mut m, _) = system_fixture();
        let mut hub = NativeNotifications::bind().unwrap();
        let (first, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(4))
            .unwrap();
        system_create_context(&mut m);
        let (second, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(12))
            .unwrap();
        assert_eq!(hub.listeners[0].queue.len(), 1);
        assert!(hub.listeners[1].queue.is_empty());
        poll(&mut m, first, 0);
        hub.service_with_query(&mut m, 651, POLL, || observation(20))
            .unwrap();
        assert_eq!(hub.listeners[0].queue.len(), 2);
        assert_eq!(hub.listeners[1].queue.len(), 1);
        poll(&mut m, second, 9);
        let (returned, receipt) = hub
            .service_with_query(&mut m, 651, POLL, || observation(20))
            .unwrap();
        assert_eq!(returned, 1);
        assert!(matches!(
            receipt,
            NativeNotificationReceipt::Polled {
                delivered_storage_change: Some(StorageMembershipChange {
                    previous_letters: 12,
                    current_letters: 20,
                    sequence: 2
                }),
                remaining_storage_changes: 0,
                parameter_output_bytes: 0,
                ..
            }
        ));
        assert_eq!(hub.listeners[0].queue.len(), 2);
        close(&mut m, second);
        hub.service_with_query(&mut m, 207, CLOSE, || panic!("close queried OS"))
            .unwrap();
        assert_eq!(hub.listeners.len(), 1);
        assert_eq!(hub.listeners[0].handle, first);
        assert_eq!(hub.listeners[0].queue.len(), 2);
    }

    #[test]
    fn system_constructor_rejects_unproved_context_before_query_or_publication() {
        for case in 0..17 {
            let (mut m, _) = system_fixture();
            let mut hub = NativeNotifications::bind().unwrap();
            hub.service_with_query(&mut m, 650, CREATE, || observation(4))
                .unwrap();
            system_create_context(&mut m);
            match case {
                0 => m.ctx.lr = 0x82c6_2014,
                1 => m.ctx.gpr[3] = 0xef,
                2 => m.ctx.gpr[3] |= 1 << 40,
                3 => m.ctx.gpr[4] = 4,
                4 => m.invalidate_gpr(28, 0x1234),
                5 => m.invalidate_gpr(31, 0x1234),
                6 => m.ctx.gpr[28] += 4,
                7 => m.ctx.gpr[31] |= 1 << 40,
                8 => m.memory.store_u32(GuestAddr(SYSTEM_OBJECT), 0).unwrap(),
                9 => m.memory.store_u32(GuestAddr(SYSTEM_OBJECT + 4), 0).unwrap(),
                10 => m
                    .memory
                    .store_u32(GuestAddr(SYSTEM_COMPANION + 112), SYSTEM_OBJECT + 4)
                    .unwrap(),
                11 => m.memory.store_u32(GuestAddr(0x828d_cde8), 0).unwrap(),
                12 => {
                    m.ctx.gpr[28] = 0xffff_fff0;
                    m.ctx.gpr[31] = 0xffff_fff0;
                }
                13 => m
                    .memory
                    .store_u32(GuestAddr(SYSTEM_OBJECT + 4), 0xffff_fff0)
                    .unwrap(),
                14 => m.ctx.lr |= 1 << 40,
                15 => m.last_pc = Some(0x82c7_0100),
                _ => m.ctx.gpr[1] += 4,
            }
            let registers = m.ctx.gpr;
            let before = hub.snapshot();
            let object = m.memory.read::<448>(GuestAddr(SYSTEM_OBJECT), 4).unwrap();
            assert!(
                hub.service_with_query(&mut m, 650, CREATE, || panic!(
                    "invalid system constructor queried OS"
                ))
                .is_err(),
                "case{case}"
            );
            assert_eq!(hub.snapshot(), before, "case{case}");
            assert_eq!(m.ctx.gpr, registers, "case{case}");
            assert_eq!(
                m.memory.read::<448>(GuestAddr(SYSTEM_OBJECT), 4).unwrap(),
                object
            );
        }
    }

    #[test]
    fn system_constructor_query_and_queue_failure_preserve_existing_subscription() {
        let (mut m, _) = system_fixture();
        let mut hub = NativeNotifications::bind().unwrap();
        let (first, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(4))
            .unwrap();
        system_create_context(&mut m);
        assert!(
            hub.service_with_query(&mut m, 650, CREATE, || Err(io::Error::from_raw_os_error(5)))
                .is_err()
        );
        assert_eq!(hub.listeners.len(), 1);
        assert_eq!(hub.listeners[0].handle, first);
        assert_eq!(hub.baseline, Some(4));
        assert_eq!(hub.observations, 1);
        for i in 0..QUEUE_LIMIT {
            poll(&mut m, first, 0);
            hub.service_with_query(&mut m, 651, POLL, || {
                observation(if i % 2 == 0 { 12 } else { 4 })
            })
            .unwrap();
        }
        system_create_context(&mut m);
        let before = hub.snapshot();
        assert!(
            hub.service_with_query(&mut m, 650, CREATE, || observation(12))
                .is_err()
        );
        assert_eq!(hub.snapshot(), before);
        assert_eq!(hub.listeners.len(), 1);
        assert_eq!(hub.listeners[0].queue.len(), QUEUE_LIMIT);
        assert_eq!(
            m.memory.load_u32(GuestAddr(SYSTEM_OBJECT + 424)).unwrap(),
            0xa5a5_a5a5
        );
    }

    #[test]
    fn controlled_real_source_differences_publish_once_preserve_filter_and_never_write_parameter() {
        let (mut m, _) = fixture();
        let mut hub = NativeNotifications::bind().unwrap();
        let (h, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(4))
            .unwrap();
        poll(&mut m, h, 9);
        assert_eq!(
            hub.service_with_query(&mut m, 651, POLL, || observation(4))
                .unwrap()
                .0,
            0
        );
        assert_eq!(hub.snapshot().observed_change_sequence, 0);
        poll(&mut m, h, 0);
        assert_eq!(
            hub.service_with_query(&mut m, 651, POLL, || observation(12))
                .unwrap()
                .0,
            0
        );
        assert_eq!(hub.snapshot().listeners[0].pending_storage_changes, 1);
        assert_eq!(
            m.memory.read::<8>(GuestAddr(STACK + 0x50), 1).unwrap(),
            [0xa5; 8]
        );
        poll(&mut m, h, 9);
        let (result, receipt) = hub
            .service_with_query(&mut m, 651, POLL, || observation(12))
            .unwrap();
        assert_eq!(result, 1);
        assert_eq!(m.memory.load_u32(GuestAddr(STACK + 0x50)).unwrap(), STORAGE);
        assert_eq!(
            m.memory.read::<4>(GuestAddr(STACK + 0x54), 1).unwrap(),
            [0xa5; 4]
        );
        assert!(matches!(
            receipt,
            NativeNotificationReceipt::Polled {
                previous_assigned_letters: 12,
                observed_assigned_letters: 12,
                returned_id: Some(STORAGE),
                delivered_storage_change: Some(StorageMembershipChange {
                    previous_letters: 4,
                    current_letters: 12,
                    sequence: 1
                }),
                id_output_bytes: 4,
                parameter_output_bytes: 0,
                remaining_storage_changes: 0,
                ..
            }
        ));
        assert_eq!(hub.snapshot().observed_change_sequence, 1);
        poll(&mut m, h, 9);
        assert_eq!(
            hub.service_with_query(&mut m, 651, POLL, || observation(12))
                .unwrap()
                .0,
            0
        );
        assert_eq!(hub.snapshot().observed_change_sequence, 1);
        for mask in [4, 20] {
            poll(&mut m, h, 0);
            hub.service_with_query(&mut m, 651, POLL, || observation(mask))
                .unwrap();
        }
        // Delivery provenance belongs to the earlier queued change, even when
        // the current OS observation has already advanced to a different mask.
        for (previous_letters, current_letters, sequence) in [(12, 4, 2), (4, 20, 3)] {
            poll(&mut m, h, 9);
            let (_, receipt) = hub
                .service_with_query(&mut m, 651, POLL, || observation(20))
                .unwrap();
            assert!(matches!(receipt, NativeNotificationReceipt::Polled {
                delivered_storage_change: Some(change), ..
            } if change == StorageMembershipChange { previous_letters, current_letters, sequence }));
        }
        assert!(hub.listeners[0].queue.is_empty());
    }

    #[test]
    fn unknown_forms_full_mask_pcr_and_missing_backend_fault_before_publication() {
        for case in 0..10 {
            let (mut m, mut k) = fixture();
            if case != 9 {
                k.enable_native_storage_notifications().unwrap();
            }
            match case {
                0 => m.ctx.gpr[3] |= 1 << 40,
                1 => m.ctx.gpr[4] = 4,
                2 => m.last_pc = Some(0x82c7_0100),
                3 => m.ctx.lr = 0x82c6_2010,
                4 => m.invalidate_gpr(3, 0x1234),
                5 => m.ctx.gpr[13] = 0x6200,
                6 => m.invalidate_gpr(13, 0x1234),
                7 => m.exclusive_single_thread = false,
                8 => m.ctx.gpr[1] = u64::from(STACK + 4),
                _ => {}
            }
            let registers = m.ctx.gpr;
            let before = k.native_notifications_snapshot();
            assert!(k.call(&mut m, CREATE).is_err(), "case{case}");
            assert_eq!(m.ctx.gpr, registers);
            assert_eq!(k.native_notifications_snapshot(), before);
            assert!(!k.calls[0].completed && k.calls[0].result.is_none());
            assert!(k.calls[0].outputs.is_empty());
        }
    }

    #[test]
    fn poll_rejects_unknown_match_zero_bad_outputs_and_foreign_handles_before_os_query() {
        let (mut m, _) = fixture();
        let mut hub = NativeNotifications::bind().unwrap();
        let (h, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(4))
            .unwrap();
        let (mut other_m, _) = fixture();
        let mut other = NativeNotifications::bind().unwrap();
        let (foreign, _) = other
            .service_with_query(&mut other_m, 650, CREATE, || observation(4))
            .unwrap();
        assert_ne!(h, foreign);
        for case in 0..10 {
            poll(&mut m, h, 9);
            match case {
                0 => m.ctx.gpr[4] = 0,
                1 => m.ctx.gpr[4] = 12,
                2 => m.ctx.gpr[5] += 4,
                3 => m.ctx.gpr[6] += 4,
                4 => m.ctx.gpr[3] = u64::from(foreign),
                5 => m.ctx.gpr[3] |= 1 << 40,
                6 => m.last_pc = Some(0x823b_fe38),
                7 => m.ctx.lr += 4,
                8 => m.invalidate_gpr(5, 0x1234),
                _ => m.ctx.gpr[1] = 0xffff_fff0,
            }
            let before = hub.snapshot();
            let bytes = m.memory.read::<8>(GuestAddr(STACK + 0x50), 1).unwrap();
            assert!(
                hub.service_with_query(&mut m, 651, POLL, || panic!("invalid form queried OS"))
                    .is_err()
            );
            assert_eq!(hub.snapshot(), before);
            assert_eq!(
                m.memory.read::<8>(GuestAddr(STACK + 0x50), 1).unwrap(),
                bytes
            );
        }
    }

    #[test]
    fn foreign_close_cannot_unsubscribe_another_kernel_owned_listener() {
        let (mut m, _) = fixture();
        let mut hub = NativeNotifications::bind().unwrap();
        let (_, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(4))
            .unwrap();
        let (mut foreign_m, _) = fixture();
        let mut foreign = NativeNotifications::bind().unwrap();
        let (h, _) = foreign
            .service_with_query(&mut foreign_m, 650, CREATE, || observation(4))
            .unwrap();
        let own_before = hub.snapshot();
        let foreign_before = foreign.snapshot();
        close(&mut m, h);
        assert_eq!(
            hub.service_with_query(&mut m, 207, CLOSE, || panic!("foreign close queried OS"))
                .unwrap()
                .0,
            0xc000_0008
        );
        assert_eq!(hub.snapshot(), own_before);
        assert_eq!(foreign.snapshot(), foreign_before);
    }

    #[test]
    fn query_failure_invalid_mask_and_full_queue_preserve_baseline_and_pending_entries() {
        let (mut m, _) = fixture();
        let mut hub = NativeNotifications::bind().unwrap();
        let (h, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(4))
            .unwrap();
        poll(&mut m, h, 0);
        assert!(
            hub.service_with_query(&mut m, 651, POLL, || Err(io::Error::from_raw_os_error(5)))
                .is_err()
        );
        assert!(hub.snapshot().last_query_error.unwrap().contains('5'));
        assert_eq!(hub.baseline, Some(4));
        for bad in [0, 1 << 26] {
            assert!(
                hub.service_with_query(&mut m, 651, POLL, || observation(bad))
                    .is_err()
            );
            assert_eq!(hub.baseline, Some(4));
        }
        for i in 0..QUEUE_LIMIT {
            let mask = if i % 2 == 0 { 12 } else { 4 };
            assert_eq!(
                hub.service_with_query(&mut m, 651, POLL, || observation(mask))
                    .unwrap()
                    .0,
                0
            );
        }
        let before = hub.snapshot();
        let bytes = m.memory.read::<8>(GuestAddr(STACK + 0x50), 1).unwrap();
        assert!(
            hub.service_with_query(&mut m, 651, POLL, || observation(12))
                .is_err()
        );
        assert_eq!(hub.snapshot(), before);
        assert_eq!(
            m.memory.read::<8>(GuestAddr(STACK + 0x50), 1).unwrap(),
            bytes
        );
        assert_eq!(hub.listeners[0].queue.len(), QUEUE_LIMIT);
        close(&mut m, h);
        let (status, receipt) = hub
            .service_with_query(&mut m, 207, CLOSE, || panic!("close must not query"))
            .unwrap();
        assert_eq!(status, 0);
        assert!(matches!(
            receipt,
            NativeNotificationReceipt::Closed {
                removed_subscription: true,
                discarded_storage_changes: QUEUE_LIMIT,
                ..
            }
        ));
        assert!(hub.listeners.is_empty());
    }

    #[test]
    fn late_subscription_gets_no_replay_capacity_failure_and_close_keep_other_owner() {
        let (mut m, _) = fixture();
        let mut hub = NativeNotifications::bind().unwrap();
        let (first, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(4))
            .unwrap();
        create_context(&mut m);
        let (second, _) = hub
            .service_with_query(&mut m, 650, CREATE, || observation(12))
            .unwrap();
        assert_eq!(hub.listeners[0].queue.len(), 1);
        assert!(hub.listeners[1].queue.is_empty());
        close(&mut m, first);
        hub.service_with_query(&mut m, 207, CLOSE, || panic!("no source query on close"))
            .unwrap();
        assert_eq!(hub.listeners.len(), 1);
        assert_eq!(hub.listeners[0].handle, second);
        for _ in 1..LISTENER_LIMIT {
            create_context(&mut m);
            hub.service_with_query(&mut m, 650, CREATE, || observation(12))
                .unwrap();
        }
        create_context(&mut m);
        let before = hub.snapshot();
        assert!(
            hub.service_with_query(&mut m, 650, CREATE, || panic!(
                "capacity failure queried OS"
            ))
            .is_err()
        );
        assert_eq!(hub.snapshot(), before);
        close(&mut m, first);
        assert_eq!(
            hub.service_with_query(&mut m, 207, CLOSE, || panic!("close queried OS"))
                .unwrap()
                .0,
            0xc000_0008
        );
        assert_eq!(hub.snapshot(), before);
    }
}

impl NativeKernel {
    /// Activate the owned, partial logical-volume publisher. Actual OS baseline
    /// is obtained only after validating the original listener constructor.
    /// Success here is not full platform-notification coverage.
    pub fn enable_native_storage_notifications(&mut self) -> io::Result<()> {
        if self.notifications.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "notification provider already bound",
            ));
        }
        self.notifications = Some(NativeNotifications::bind()?);
        Ok(())
    }

    pub fn native_notifications_snapshot(&self) -> Option<NativeNotificationsSnapshot> {
        self.notifications
            .as_ref()
            .map(NativeNotifications::snapshot)
    }

    pub(super) fn notification_service(
        &mut self,
        machine: &mut Machine,
        ordinal: u16,
        target: u32,
    ) -> Result<u32, Fault> {
        self.thread_objects.validate_current(machine, target)?;
        self.calls
            .last_mut()
            .expect("call recorded")
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let hub = self
            .notifications
            .as_mut()
            .ok_or_else(|| unavailable(target))?;
        let (result, receipt) =
            hub.service_with_query(machine, ordinal, target, query_logical_drives)?;
        self.calls
            .last_mut()
            .expect("call recorded")
            .outputs
            .push(ServiceOutput::NativeNotification { receipt });
        Ok(result)
    }
}
