//! Owned references to the existing native title thread, separate from handles.
//! Object type identities are opaque. No unobserved object-type layout is mapped.
use super::host_thread::HostThreadControl;
use native_platform::thread::CurrentThread;
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "operation")]
pub enum ThreadTransition {
    Reference {
        handle: u32,
        address: u32,
        references: u32,
    },
    Dereference {
        address: u32,
        references: u32,
    },
    Priority {
        previous_increment: i32,
        current_increment: i32,
    },
    Affinity {
        previous_mask: u32,
        current_mask: u32,
        process_mask: u32,
        processor_group: u16,
    },
    Description {
        address: u32,
        previous: String,
        current: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ThreadObjectsSnapshot {
    pub address: u32,
    pub type_identity: u32,
    pub references: u32,
    pub bound_to_current_rust_thread: bool,
    pub scheduling_policy: &'static str,
    pub transitions: Vec<ThreadTransition>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildThreadObjectSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChildThreadObjectSnapshot {
    pub address: u32,
    pub references: u32,
    pub host_thread_id: String,
    pub bound_to_current_rust_thread: bool,
}

pub(super) struct NativeThreadObjects {
    native: CurrentThread,
    address: u32,
    type_identity: u32,
    references: u32,
    transitions: Vec<ThreadTransition>,
    children: Vec<ChildThreadObject>,
}

struct ChildThreadObject {
    address: u32,
    native: CurrentThread,
    control: HostThreadControl,
    references: u32,
}

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

impl NativeThreadObjects {
    pub(super) fn new(address: u32, type_identity: u32) -> Self {
        Self {
            native: CurrentThread::bind(),
            address,
            type_identity,
            references: 0,
            transitions: Vec::new(),
            children: Vec::new(),
        }
    }

    pub(super) fn snapshot(&self) -> ThreadObjectsSnapshot {
        ThreadObjectsSnapshot {
            address: self.address,
            type_identity: self.type_identity,
            references: self.references,
            bound_to_current_rust_thread: self.native.ensure_current().is_ok(),
            scheduling_policy: if self.children.is_empty() {
                "Windows current bound Rust thread only; normal process class; priority increments zero or two; affinity bit n = CPU n in sole group0; masks must fit u32; no new threads or scheduling simulation"
            } else {
                "Registered actual Rust threads; current-thread operations, parked-child commands and owned Windows priority handles for running children; affinity/description commands require parked children; normal process class; priority increments zero or two; affinity bit n = CPU n in sole group0; masks fit u32"
            },
            transitions: self.transitions.clone(),
            children: self
                .children
                .iter()
                .map(|entry| ChildThreadObjectSnapshot {
                    address: entry.address,
                    references: entry.references,
                    host_thread_id: format!("{:?}", entry.control.id()),
                    bound_to_current_rust_thread: entry.native.ensure_current().is_ok(),
                })
                .collect(),
        }
    }

    pub(super) fn validate_current(&self, machine: &Machine, target: u32) -> Result<u32, Fault> {
        machine.require_known_gprs(1 << 13)?;
        let address = super::synchronization::current_thread(machine, target)?;
        let native = if address == self.address {
            &self.native
        } else {
            &self
                .children
                .iter()
                .find(|entry| entry.address == address)
                .ok_or_else(|| unavailable(target))?
                .native
        };
        if !machine.exclusive_single_thread
            || self.address == 0
            || self.type_identity == 0
            || native.ensure_current().is_err()
        {
            return Err(unavailable(target));
        }
        Ok(address)
    }

    pub(super) fn is_initial_thread(&self, address: u32) -> bool {
        address != 0 && address == self.address
    }

    pub(super) fn register(
        &mut self,
        address: u32,
        control: HostThreadControl,
        target: u32,
    ) -> Result<(), Fault> {
        if address == self.address
            || self.children.iter().any(|entry| entry.address == address)
            || self.children.len() >= 255
        {
            return Err(unavailable(target));
        }
        self.children
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        self.children.push(ChildThreadObject {
            address,
            native: control.binding(),
            control,
            references: 0,
        });
        Ok(())
    }

    pub(super) fn rollback_registration(&mut self, address: u32) {
        self.children.retain(|entry| entry.address != address);
    }

    pub(super) fn control(&self, address: u32) -> Option<&HostThreadControl> {
        self.children
            .iter()
            .find(|entry| entry.address == address)
            .map(|entry| &entry.control)
    }

    fn references_mut(&mut self, address: u32, target: u32) -> Result<&mut u32, Fault> {
        if address == self.address {
            return Ok(&mut self.references);
        }
        self.children
            .iter_mut()
            .find(|entry| entry.address == address)
            .map(|entry| &mut entry.references)
            .ok_or_else(|| unavailable(target))
    }

    fn reserve_transition(&mut self, target: u32) -> Result<(), Fault> {
        if self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))
    }

    pub(super) fn describe_suspended_child(
        &mut self,
        machine: &Machine,
        address: u32,
        name: String,
        target: u32,
    ) -> Result<(), Fault> {
        self.validate_current(machine, target)?;
        let control = self
            .control(address)
            .ok_or_else(|| unavailable(target))?
            .clone();
        self.reserve_transition(target)?;
        let change = control
            .set_description(name)
            .map_err(|_| unavailable(target))?;
        self.transitions.push(ThreadTransition::Description {
            address,
            previous: change.previous,
            current: change.current,
        });
        Ok(())
    }

    pub(super) fn service(
        &mut self,
        machine: &mut Machine,
        objects: &super::named_objects::NativeNamedObjects,
        ordinal: u16,
        args: [u32; 5],
        target: u32,
    ) -> Result<Option<u32>, Fault> {
        let count = match ordinal {
            272 | 151 => 3,
            153 => 2,
            261 => 1,
            _ => return Err(unavailable(target)),
        };
        machine.require_known_gprs(((1 << count) - 1) << 3)?;
        let current = self.validate_current(machine, target)?;
        if ordinal == 272 {
            if args[1] != self.type_identity || args[2] == 0 {
                return Err(unavailable(target));
            }
            machine.memory.validate_range(GuestAddr(args[2]), 4, 4)?;
            let address = if args[0] == 0xffff_fffe {
                Some(current)
            } else {
                objects.thread_address(args[0])
            };
            let Some(address) = address else {
                // A live object of another kind is not an invalid handle. Its
                // typed-reference contract is outside this reached subset.
                if objects.contains_handle(args[0])
                    || super::content_files::NativeContentFiles::is_file_handle_namespace(args[0])
                {
                    return Err(unavailable(target));
                }
                return Ok(Some(0xc000_0008));
            };
            let next = self
                .references_mut(address, target)?
                .checked_add(1)
                .ok_or_else(|| unavailable(target))?;
            self.reserve_transition(target)?;
            machine.memory.store_u32(GuestAddr(args[2]), address)?;
            *self.references_mut(address, target)? = next;
            self.transitions.push(ThreadTransition::Reference {
                handle: args[0],
                address,
                references: next,
            });
            return Ok(Some(0));
        }
        // Only pointers obtained from a currently owned reference are admitted.
        if *self.references_mut(args[0], target)? == 0 {
            return Err(unavailable(target));
        }
        match ordinal {
            261 => {
                self.reserve_transition(target)?;
                let count = self.references_mut(args[0], target)?;
                *count -= 1;
                let references = *count;
                self.transitions.push(ThreadTransition::Dereference {
                    address: args[0],
                    references,
                });
                // This original service has no established return value.
                machine.invalidate_gpr(3, target);
                Ok(None)
            }
            153 => {
                if !matches!(args[1], 0 | 2) {
                    return Err(unavailable(target));
                }
                self.reserve_transition(target)?;
                let change = if args[0] == current {
                    CurrentThread::bind().set_priority_increment(args[1] as i32)
                } else {
                    self.control(args[0])
                        .ok_or_else(|| unavailable(target))?
                        .set_priority_increment(args[1] as i32)
                }
                .map_err(|_| unavailable(target))?;
                self.transitions.push(ThreadTransition::Priority {
                    previous_increment: change.previous,
                    current_increment: change.current,
                });
                Ok(Some(change.previous as u32))
            }
            151 => {
                if args[2] == 0 {
                    return Err(unavailable(target));
                }
                machine.memory.validate_range(GuestAddr(args[2]), 4, 4)?;
                self.reserve_transition(target)?;
                let change = if args[0] == current {
                    CurrentThread::bind().set_affinity_mask(args[1])
                } else {
                    self.control(args[0])
                        .ok_or_else(|| unavailable(target))?
                        .set_affinity_mask(args[1])
                }
                .map_err(|_| unavailable(target))?;
                // Exclusive ownership retains this prevalidated mapping across
                // the OS call. No fallible allocation remains after the effect.
                machine
                    .memory
                    .store_u32(GuestAddr(args[2]), change.previous)?;
                self.transitions.push(ThreadTransition::Affinity {
                    previous_mask: change.previous,
                    current_mask: change.current,
                    process_mask: change.process_mask,
                    processor_group: change.processor_group,
                });
                Ok(Some(0))
            }
            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::named_objects::NativeNamedObjects;
    use super::*;
    const THREAD: u32 = 0x4000;
    const TYPE: u32 = 0x9000;
    const TARGET: u32 = 0x2000;
    fn fixture() -> (Machine, NativeNamedObjects, NativeThreadObjects) {
        let mut machine = Machine::default();
        machine.exclusive_single_thread = true;
        machine.ctx.gpr[13] = 0x6000;
        machine
            .memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), THREAD.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(THREAD + 0x73), vec![1]),
                (GuestAddr(0x3000), vec![0xa5; 16]),
            ])
            .unwrap();
        (
            machine,
            NativeNamedObjects::new(THREAD),
            NativeThreadObjects::new(THREAD, TYPE),
        )
    }
    fn call(
        thread: &mut NativeThreadObjects,
        m: &mut Machine,
        objects: &NativeNamedObjects,
        ordinal: u16,
        args: [u32; 3],
    ) -> Result<Option<u32>, Fault> {
        for (i, arg) in args.into_iter().enumerate() {
            m.ctx.gpr[3 + i] = u64::from(arg);
            m.mark_gprs_known(1 << (3 + i));
        }
        thread.service(
            m,
            objects,
            ordinal,
            [args[0], args[1], args[2], 0, 0],
            TARGET,
        )
    }

    #[test]
    fn real_thread_references_balance_independently_of_opaque_handle_lifetime() {
        let (mut m, mut objects, mut thread) = fixture();
        assert_eq!(
            call(
                &mut thread,
                &mut m,
                &objects,
                272,
                [0xffff_fffe, TYPE, 0x3000]
            ),
            Ok(Some(0))
        );
        assert_eq!(m.memory.load_u32(GuestAddr(0x3000)).unwrap(), THREAD);
        objects
            .service(&mut m, 218, [0xffff_fffe, 0x3004, 2, 0, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(0x3004)).unwrap();
        assert_eq!(
            call(&mut thread, &mut m, &objects, 272, [handle, TYPE, 0x3008]),
            Ok(Some(0))
        );
        objects
            .service(&mut m, 207, [handle, 0, 0, 0, 0], TARGET)
            .unwrap();
        assert_eq!(thread.references, 2);
        assert_eq!(
            call(&mut thread, &mut m, &objects, 272, [handle, TYPE, 0x300c]),
            Ok(Some(0xc000_0008))
        );
        assert_eq!(m.memory.load_u32(GuestAddr(0x300c)).unwrap(), 0xa5a5_a5a5);
        assert_eq!(
            call(&mut thread, &mut m, &objects, 261, [THREAD, 0, 0]),
            Ok(None)
        );
        assert_eq!(m.gpr_unknown_origin(3), Some(TARGET));
        assert_eq!(
            call(&mut thread, &mut m, &objects, 261, [THREAD, 0, 0]),
            Ok(None)
        );
        let before = thread.snapshot();
        assert!(call(&mut thread, &mut m, &objects, 261, [THREAD, 0, 0]).is_err());
        assert_eq!(thread.snapshot(), before);
        assert!(objects.snapshot().objects.iter().any(|o| matches!(
            o.state,
            super::super::named_objects::ObjectState::Thread { address: THREAD }
        )));
    }

    #[test]
    fn reference_validation_preserves_state_and_memory_on_every_rejected_input() {
        let (mut m, objects, mut thread) = fixture();
        let initial = thread.snapshot();
        let bytes = m.memory.read::<16>(GuestAddr(0x3000), 4).unwrap();
        for args in [
            [0xffff_fffe, 0x1001b, 0x3000],
            [0xffff_fffe, TYPE, 0],
            [0xffff_fffe, TYPE, 0x3001],
            [0xffff_fffe, TYPE, 0x9990],
        ] {
            assert!(call(&mut thread, &mut m, &objects, 272, args).is_err());
            assert_eq!(thread.snapshot(), initial);
            assert_eq!(m.memory.read::<16>(GuestAddr(0x3000), 4).unwrap(), bytes);
        }
        for register in [3, 4, 5, 13] {
            m.invalidate_gpr(register, 0x8888);
            assert!(
                thread
                    .service(
                        &mut m,
                        &objects,
                        272,
                        [0xffff_fffe, TYPE, 0x3000, 0, 0],
                        TARGET
                    )
                    .is_err()
            );
            m.mark_gprs_known(1 << register);
            assert_eq!(thread.snapshot(), initial);
        }
        m.exclusive_single_thread = false;
        assert!(
            call(
                &mut thread,
                &mut m,
                &objects,
                272,
                [0xffff_fffe, TYPE, 0x3000]
            )
            .is_err()
        );
        m.exclusive_single_thread = true;
        m.memory.store_u32(GuestAddr(0x6150), 1).unwrap();
        assert!(
            call(
                &mut thread,
                &mut m,
                &objects,
                272,
                [0xffff_fffe, TYPE, 0x3000]
            )
            .is_err()
        );
        m.memory.store_u32(GuestAddr(0x6150), 0).unwrap();
        thread.references = u32::MAX;
        let saturated = thread.snapshot();
        assert!(
            call(
                &mut thread,
                &mut m,
                &objects,
                272,
                [0xffff_fffe, TYPE, 0x3000]
            )
            .is_err()
        );
        assert_eq!(thread.snapshot(), saturated);
        assert_eq!(m.memory.read::<16>(GuestAddr(0x3000), 4).unwrap(), bytes);
    }

    #[test]
    fn other_live_object_types_are_unavailable_not_misreported_as_invalid_handles() {
        let (mut m, mut objects, mut thread) = fixture();
        objects
            .service(&mut m, 212, [0x3004, 0, 0, 0, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(0x3004)).unwrap();
        let before = thread.snapshot();
        assert!(call(&mut thread, &mut m, &objects, 272, [handle, TYPE, 0x3000]).is_err());
        assert_eq!(thread.snapshot(), before);
        assert_eq!(m.memory.load_u32(GuestAddr(0x3000)).unwrap(), 0xa5a5_a5a5);
    }

    #[test]
    fn references_cannot_be_used_on_another_host_thread() {
        let (mut m, objects, mut thread) = fixture();
        std::thread::spawn(move || {
            assert!(
                call(
                    &mut thread,
                    &mut m,
                    &objects,
                    272,
                    [0xffff_fffe, TYPE, 0x3000]
                )
                .is_err()
            );
            assert_eq!(thread.references, 0);
        })
        .join()
        .unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn priority_two_requires_owned_known_inputs_and_preserves_audit_on_rejection() {
        std::thread::spawn(|| {
            let (mut m, objects, mut thread) = fixture();
            let before = thread.native.scheduling_state().unwrap();
            let mut guard = thread.native.scheduling_guard().unwrap();
            assert!(call(&mut thread, &mut m, &objects, 153, [THREAD, 2, 0]).is_err());
            call(&mut thread, &mut m, &objects, 272, [0xffff_fffe, TYPE, 0x3000]).unwrap();
            let referenced = thread.snapshot();
            for args in [[THREAD, 1, 0], [THREAD, 3, 0], [THREAD, 16, 0], [THREAD, (-16i32) as u32, 0], [0x5555, 2, 0]] {
                assert!(call(&mut thread, &mut m, &objects, 153, args).is_err());
                assert_eq!(thread.snapshot(), referenced);
                assert_eq!(thread.native.scheduling_state().unwrap(), before);
            }
            for register in [3, 4, 13] {
                m.invalidate_gpr(register, 0x8888);
                assert!(thread.service(&mut m, &objects, 153, [THREAD, 2, 0, 0, 0], TARGET).is_err());
                m.mark_gprs_known(1 << register);
                assert_eq!(thread.snapshot(), referenced);
                assert_eq!(thread.native.scheduling_state().unwrap(), before);
            }
            assert_eq!(call(&mut thread, &mut m, &objects, 153, [THREAD, 2, 0]), Ok(Some(before.priority_increment as u32)));
            assert_eq!(thread.native.scheduling_state().unwrap().priority_increment, 2);
            assert!(matches!(thread.transitions.last(), Some(ThreadTransition::Priority { previous_increment, current_increment: 2 }) if *previous_increment == before.priority_increment));
            assert_eq!(thread.references, 1);
            assert_eq!(call(&mut thread, &mut m, &objects, 153, [THREAD, 0, 0]), Ok(Some(2)));
            call(&mut thread, &mut m, &objects, 261, [THREAD, 0, 0]).unwrap();
            guard.restore().unwrap();
            assert_eq!(thread.native.scheduling_state().unwrap(), before);
        }).join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn scheduling_requires_owned_reference_and_validated_output_then_applies_real_os_effects() {
        std::thread::spawn(|| {
            let (mut m, objects, mut thread) = fixture();
            let before = thread.native.scheduling_state().unwrap();
            let mut guard = thread.native.scheduling_guard().unwrap();
            assert!(call(&mut thread, &mut m, &objects, 153, [THREAD, 0, 0]).is_err());
            call(
                &mut thread,
                &mut m,
                &objects,
                272,
                [0xffff_fffe, TYPE, 0x3000],
            )
            .unwrap();
            assert!(call(&mut thread, &mut m, &objects, 153, [THREAD, 1, 0]).is_err());
            assert!(call(&mut thread, &mut m, &objects, 151, [THREAD, 1, 0x3001]).is_err());
            assert_eq!(thread.native.scheduling_state().unwrap(), before);
            assert_eq!(
                call(&mut thread, &mut m, &objects, 153, [THREAD, 0, 0]),
                Ok(Some(before.priority_increment as u32))
            );
            let mask = before.process_affinity_mask & before.process_affinity_mask.wrapping_neg();
            assert_eq!(
                call(&mut thread, &mut m, &objects, 151, [THREAD, mask, 0x3004]),
                Ok(Some(0))
            );
            assert_eq!(
                m.memory.load_u32(GuestAddr(0x3004)).unwrap(),
                before.affinity_mask
            );
            assert_eq!(
                thread.native.scheduling_state().unwrap().affinity_mask,
                mask
            );
            call(&mut thread, &mut m, &objects, 261, [THREAD, 0, 0]).unwrap();
            guard.restore().unwrap();
            assert_eq!(thread.native.scheduling_state().unwrap(), before);
        })
        .join()
        .unwrap();
    }
}
