//! Retained semaphore waits under an exclusive native process lease.
//! The frontend releases RAM while parked and rechecks the ticket after every
//! notification; a successful release owns the permit before the waiter wakes.
use crate::{NativeKernel, ServiceCall, ServiceOutput};
use ppc_runtime::{Fault, Machine};
use std::time::Instant;

pub struct SemaphoreWaitRequest {
    retained: crate::named_objects::RetainedSemaphoreWait,
    call_index: usize,
    target: u32,
    caller: u32,
    arguments: [u32; 4],
}

impl SemaphoreWaitRequest {
    /// Wake the native frontend at this real monotonic deadline, then reacquire
    /// the process lease and poll. A deadline wake never grants a permit.
    pub fn deadline(&self) -> Option<Instant> {
        self.retained.deadline()
    }
}

impl NativeKernel {
    /// Intercept the reached four-argument wait only for owned semaphores. Other
    /// object types retain the existing immediate service implementation.
    pub fn begin_semaphore_wait(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<SemaphoreWaitRequest>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xboxkrnl.exe"
            || *ordinal != 253
            || !machine.gpr_known(3)
            || !self
                .named_objects
                .is_semaphore_handle(machine.ctx.gpr[3] as u32)
        {
            return Ok(None);
        }
        let call_index = self.calls.len();
        self.calls
            .try_reserve(1)
            .map_err(|_| Fault::ServiceUnavailable { target })?;
        self.calls.push(ServiceCall {
            library: library.clone(),
            ordinal: 253,
            target,
            arguments: (3..7)
                .map(|i| machine.gpr_known(i).then_some(machine.ctx.gpr[i] as u32))
                .collect(),
            result: None,
            completed: false,
            outputs: Vec::new(),
        });
        machine.require_known_gprs((0b1111 << 3) | (1 << 13))?;
        let caller = self.thread_objects.validate_current(machine, target)?;
        for value in &machine.ctx.gpr[3..7] {
            if *value != u64::from(*value as u32) && *value != *value as u32 as i32 as i64 as u64 {
                return Err(Fault::ServiceUnavailable { target });
            }
        }
        let arguments = std::array::from_fn(|i| machine.ctx.gpr[3 + i] as u32);
        let retained = self
            .named_objects
            .retain_semaphore_wait(machine, arguments, target)?;
        Ok(Some(SemaphoreWaitRequest {
            retained,
            call_index,
            target,
            caller,
            arguments,
        }))
    }

    /// Pending never changes r3, its provenance, or the incomplete service
    /// record. Completion consumes the reserved permit before publishing success.
    pub fn poll_semaphore_wait(
        &mut self,
        machine: &mut Machine,
        request: &SemaphoreWaitRequest,
    ) -> Result<bool, Fault> {
        let unavailable = || Fault::ServiceUnavailable {
            target: request.target,
        };
        let call = self.calls.get(request.call_index).ok_or_else(unavailable)?;
        if call.completed
            || call.target != request.target
            || call.library != "xboxkrnl.exe"
            || call.ordinal != 253
            || call.result.is_some()
            || call.arguments != request.arguments.map(Some)
            || self
                .thread_objects
                .validate_current(machine, request.target)?
                != request.caller
        {
            return Err(unavailable());
        }
        let Some(status) = self.named_objects.poll_semaphore_wait_status(
            machine,
            &request.retained,
            request.target,
        )?
        else {
            return Ok(false);
        };
        machine.ctx.gpr[3] = u64::from(status);
        machine.mark_gprs_known(1 << 3);
        let call = &mut self.calls[request.call_index];
        call.result = Some(u64::from(status));
        call.completed = true;
        Ok(true)
    }
}

impl NativeKernel {
    pub(super) fn release_semaphore(
        &mut self,
        machine: &mut Machine,
        target: u32,
    ) -> Result<u32, Fault> {
        let unavailable = || Fault::ServiceUnavailable { target };
        self.thread_objects.validate_current(machine, target)?;
        let next = self
            .wait_notification_generation
            .checked_add(1)
            .ok_or_else(unavailable)?;
        // The console release count is the signed word in r4. Original callers
        // can leave unrelated upper bits after full-width arithmetic; only the
        // handle and optional output pointer need canonical address extension.
        for register in [3, 5] {
            let value = machine.ctx.gpr[register];
            if value != u64::from(value as u32) && value != value as u32 as i32 as i64 as u64 {
                return Err(unavailable());
            }
        }
        self.calls
            .last_mut()
            .ok_or_else(unavailable)?
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable())?;
        let (status, receipt) = self.named_objects.release_semaphore(
            machine,
            machine.ctx.gpr[3] as u32,
            machine.ctx.gpr[4] as u32,
            machine.ctx.gpr[5] as u32,
            target,
        )?;
        if let Some(receipt) = receipt {
            self.wait_notification_generation = next;
            self.calls
                .last_mut()
                .expect("release call reserved before commit")
                .outputs
                .push(ServiceOutput::SemaphoreReleased { receipt });
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::named_objects::ObjectState;
    use ppc_runtime::{GuestAddr, Services};

    const WAIT: u32 = 0x2100;
    const CREATE: u32 = 0x2110;
    const RELEASE: u32 = 0x2120;
    const CLOSE: u32 = 0x2130;
    const OUT: u32 = 0x3000;

    fn fixture(count: u32) -> (Machine, NativeKernel, u32) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x6000;
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(OUT), vec![0xa5; 16]),
            ])
            .unwrap();
        for (target, ordinal) in [(WAIT, 253), (CREATE, 213), (RELEASE, 243), (CLOSE, 207)] {
            k.imports.insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        m.ctx.gpr[3..7].copy_from_slice(&[u64::from(OUT), 0, u64::from(count), 3]);
        k.call(&mut m, CREATE).unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
        (m, k, handle)
    }

    fn finite_request(
        machine: &mut Machine,
        kernel: &mut NativeKernel,
        handle: u32,
        interval: i64,
    ) -> SemaphoreWaitRequest {
        machine
            .memory
            .store_u64(GuestAddr(OUT + 8), interval as u64)
            .unwrap();
        machine.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, u64::from(OUT + 8)]);
        machine.mark_gprs_known(0b1111 << 3);
        kernel.begin_semaphore_wait(machine, WAIT).unwrap().unwrap()
    }

    fn expire(request: &SemaphoreWaitRequest) {
        let deadline = request.deadline().unwrap();
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        assert!(Instant::now() >= deadline);
    }

    #[test]
    fn finite_zero_timeout_never_invents_a_permit_and_available_count_wins() {
        for count in [0, 1] {
            let (mut m, mut k, handle) = fixture(count);
            let request = finite_request(&mut m, &mut k, handle, 0);
            assert!(request.deadline().unwrap() <= Instant::now());
            assert!(k.poll_semaphore_wait(&mut m, &request).unwrap());
            let status = if count == 0 { 0x102 } else { 0 };
            assert_eq!(m.ctx.gpr[3], status);
            assert!(m.gpr_known(3));
            let call = k.calls.last().unwrap();
            assert!(call.completed);
            assert_eq!(call.result, Some(status));
            assert!(call.outputs.is_empty());
            let snapshot = k.named_objects.snapshot();
            assert!(snapshot.pending_semaphore_waits.is_empty());
            assert_eq!(
                snapshot.objects[0].state,
                ObjectState::Semaphore {
                    count: 0,
                    maximum: 3
                }
            );
            assert_eq!(
                snapshot.transitions.last().unwrap().operation,
                if count == 0 {
                    "semaphore_wait_timeout"
                } else {
                    "semaphore_wait_acquire"
                }
            );
        }
    }

    #[test]
    fn finite_release_after_deadline_before_poll_keeps_the_later_permit_available() {
        for next_infinite_wait in [false, true] {
            let (mut m, mut k, handle) = fixture(0);
            let timed = finite_request(&mut m, &mut k, handle, -100_000); // 10 ms.
            let timed_call = k.calls.len() - 1;
            let infinite = next_infinite_wait.then(|| {
                m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
                k.begin_semaphore_wait(&m, WAIT).unwrap().unwrap()
            });
            expire(&timed);
            // No waiter poll occurs before this release. The registry must
            // independently exclude expired tickets from permit assignment.
            m.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 1, 0]);
            k.call(&mut m, RELEASE).unwrap();
            let ServiceOutput::SemaphoreReleased { receipt } = &k.calls.last().unwrap().outputs[0]
            else {
                panic!("release receipt")
            };
            assert_eq!(
                receipt.granted_wait_ids.len(),
                usize::from(next_infinite_wait)
            );
            assert_eq!(receipt.resulting_count, u32::from(!next_infinite_wait));
            assert!(k.poll_semaphore_wait(&mut m, &timed).unwrap());
            assert_eq!(m.ctx.gpr[3], 0x102);
            assert_eq!(k.calls[timed_call].result, Some(0x102));
            if let Some(infinite) = infinite {
                assert!(infinite.deadline().is_none());
                assert!(k.poll_semaphore_wait(&mut m, &infinite).unwrap());
                assert_eq!(m.ctx.gpr[3], 0);
            }
            assert_eq!(
                k.named_objects.snapshot().objects[0].state,
                ObjectState::Semaphore {
                    count: u32::from(!next_infinite_wait),
                    maximum: 3
                }
            );
        }
    }

    #[test]
    fn finite_release_before_deadline_remains_owned_when_poll_occurs_after_expiry() {
        let (mut m, mut k, handle) = fixture(0);
        let request = finite_request(&mut m, &mut k, handle, -2_500_000); // 250 ms.
        let call_index = k.calls.len() - 1;
        m.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 1, 0]);
        k.call(&mut m, RELEASE).unwrap();
        let ServiceOutput::SemaphoreReleased { receipt } = &k.calls.last().unwrap().outputs[0]
        else {
            panic!("release receipt")
        };
        assert_eq!(receipt.granted_wait_ids.len(), 1);
        // The granted ticket retains its object after the only handle closes.
        m.ctx.gpr[3] = u64::from(handle);
        k.call(&mut m, CLOSE).unwrap();
        assert!(k.named_objects.snapshot().handles.is_empty());
        assert_eq!(k.named_objects.snapshot().objects.len(), 1);
        expire(&request);
        assert!(k.poll_semaphore_wait(&mut m, &request).unwrap());
        assert_eq!(m.ctx.gpr[3], 0);
        assert_eq!(k.calls[call_index].result, Some(0));
        assert!(k.named_objects.snapshot().objects.is_empty());
        assert!(
            k.named_objects
                .snapshot()
                .transitions
                .last()
                .unwrap()
                .destroyed
        );
    }

    #[test]
    fn finite_timeout_retires_the_last_closed_handle_reference_without_success() {
        let (mut m, mut k, handle) = fixture(0);
        let request = finite_request(&mut m, &mut k, handle, -100_000);
        let call_index = k.calls.len() - 1;
        m.ctx.gpr[3] = u64::from(handle);
        k.call(&mut m, CLOSE).unwrap();
        assert!(k.named_objects.snapshot().handles.is_empty());
        assert_eq!(k.named_objects.snapshot().objects.len(), 1);
        expire(&request);
        assert!(k.poll_semaphore_wait(&mut m, &request).unwrap());
        assert_eq!(m.ctx.gpr[3], 0x102);
        assert!(m.gpr_known(3));
        assert_eq!(k.calls[call_index].result, Some(0x102));
        let snapshot = k.named_objects.snapshot();
        assert!(snapshot.objects.is_empty() && snapshot.pending_semaphore_waits.is_empty());
        let transition = snapshot.transitions.last().unwrap();
        assert_eq!(transition.operation, "semaphore_wait_timeout");
        assert!(transition.destroyed);
    }

    #[test]
    fn finite_invalid_controls_timeout_ranges_clock_and_unknown_inputs_are_transactional() {
        for case in 0..12 {
            let (mut m, mut k, handle) = fixture(1);
            m.memory
                .store_u64(GuestAddr(OUT + 8), (-10_000_000_i64) as u64)
                .unwrap();
            m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, u64::from(OUT + 8)]);
            match case {
                0 => m.memory.store_u64(GuestAddr(OUT + 8), 1).unwrap(),
                1 => m
                    .memory
                    .store_u64(GuestAddr(OUT + 8), i64::MIN as u64)
                    .unwrap(),
                2 => m.ctx.gpr[6] = u64::from(OUT + 9),
                3 => m.ctx.gpr[6] = 0x8000,
                4 => m.ctx.gpr[6] |= 1_u64 << 40,
                5 => m.ctx.gpr[4] = 0,
                6 => m.ctx.gpr[5] = 1,
                7 => m.invalidate_gpr(6, 0x1234),
                8 => m.invalidate_gpr(4, 0x1234),
                9 => m.invalidate_gpr(5, 0x1234),
                10 => m.invalidate_gpr(13, 0x1234),
                _ => m.exclusive_single_thread = false,
            }
            let snapshot = k.named_objects.snapshot();
            let registers = m.ctx.gpr;
            let known: [Option<u32>; 32] = std::array::from_fn(|i| m.gpr_unknown_origin(i));
            let bytes = m.memory.read::<16>(GuestAddr(OUT), 8).unwrap();
            assert!(k.begin_semaphore_wait(&m, WAIT).is_err());
            assert_eq!(k.named_objects.snapshot(), snapshot);
            assert_eq!(m.ctx.gpr, registers);
            assert_eq!(
                std::array::from_fn::<_, 32, _>(|i| m.gpr_unknown_origin(i)),
                known
            );
            assert_eq!(m.memory.read::<16>(GuestAddr(OUT), 8).unwrap(), bytes);
            let call = k.calls.last().unwrap();
            assert!(!call.completed && call.result.is_none() && call.outputs.is_empty());
        }
    }

    #[test]
    fn finite_pending_and_tampered_audit_do_not_publish_or_retire_a_ticket() {
        let (mut m, mut k, handle) = fixture(0);
        let request = finite_request(&mut m, &mut k, handle, -10_000_000);
        let deadline = request.deadline();
        let call_index = k.calls.len() - 1;
        // The checked timeout is copied; future guest edits cannot rearm it.
        m.memory.store_u64(GuestAddr(OUT + 8), 0).unwrap();
        let snapshot = k.named_objects.snapshot();
        let registers = m.ctx.gpr;
        assert!(!k.poll_semaphore_wait(&mut m, &request).unwrap());
        assert_eq!(request.deadline(), deadline);
        assert_eq!(k.named_objects.snapshot(), snapshot);
        assert_eq!(m.ctx.gpr, registers);
        assert!(!k.calls[call_index].completed);
        k.calls[call_index].arguments[3] = Some(0);
        assert!(k.poll_semaphore_wait(&mut m, &request).is_err());
        assert_eq!(k.named_objects.snapshot(), snapshot);
        assert_eq!(m.ctx.gpr, registers);
    }

    #[test]
    fn finite_native_frontend_deadline_wakes_without_a_notification_or_fake_permit() {
        use ppc_runtime::process::ProcessCoordinator;
        let (mut m, k, handle) = fixture(0);
        m.memory
            .store_u64(GuestAddr(OUT + 8), (-200_000_i64) as u64)
            .unwrap();
        m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, u64::from(OUT + 8)]);
        let process = ProcessCoordinator::new(std::mem::take(&mut m.memory), k);
        process
            .lease(&mut m)
            .unwrap()
            .run(|m, s| {
                let request = s.kernel_mut()?.begin_semaphore_wait(m, WAIT)?.unwrap();
                let deadline = request.deadline().unwrap();
                loop {
                    let observed = process.notification()?;
                    if s.kernel_mut()?.poll_semaphore_wait(m, &request)? {
                        break;
                    }
                    s.with_released(m, || {
                        process.wait_for_notification_until(observed, deadline)
                    })?;
                }
                assert!(Instant::now() >= deadline);
                assert!(m.exclusive_single_thread);
                assert_eq!(m.ctx.gpr[3], 0x102);
                assert_eq!(s.kernel_mut()?.wait_notification_generation(), 0);
                assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4))?, 0xa5a5_a5a5);
                Ok(())
            })
            .unwrap();
        process.stop(Fault::NativeProcessUnavailable);
        let (_, kernel) = process.take_stopped_state().unwrap();
        assert!(
            kernel
                .named_objects
                .snapshot()
                .pending_semaphore_waits
                .is_empty()
        );
        assert_eq!(kernel.calls.last().unwrap().result, Some(0x102));
        assert_eq!(
            kernel.named_objects.snapshot().objects[0].state,
            ObjectState::Semaphore {
                count: 0,
                maximum: 3
            }
        );
    }

    #[test]
    fn pending_wait_preserves_provenance_and_commits_only_its_own_permit() {
        let (mut m, mut k, handle) = fixture(0);
        m.invalidate_gpr(7, 0x1234);
        let request = k.begin_semaphore_wait(&m, WAIT).unwrap().unwrap();
        let index = k.calls.len() - 1;
        let regs = m.ctx.gpr;
        let before = k.named_objects.snapshot();
        for _ in 0..3 {
            assert!(!k.poll_semaphore_wait(&mut m, &request).unwrap());
            assert_eq!(m.ctx.gpr, regs);
            assert_eq!(k.named_objects.snapshot(), before);
        }
        assert_eq!(
            k.calls[index].arguments,
            [Some(handle), Some(1), Some(0), Some(0)]
        );
        m.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 2, u64::from(OUT + 4)]);
        m.invalidate_gpr(6, 0x1238); // Not a release parameter.
        k.call(&mut m, RELEASE).unwrap();
        assert_eq!(
            k.calls.last().unwrap().arguments,
            [Some(handle), Some(2), Some(OUT + 4)]
        );
        assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4)).unwrap(), 0);
        assert_eq!(k.wait_notification_generation(), 1);
        let ServiceOutput::SemaphoreReleased { receipt } = &k.calls.last().unwrap().outputs[0]
        else {
            panic!("release receipt")
        };
        assert_eq!(
            (
                receipt.previous_count,
                receipt.resulting_count,
                receipt.granted_wait_ids.len()
            ),
            (0, 1, 1)
        );
        assert!(k.poll_semaphore_wait(&mut m, &request).unwrap());
        assert_eq!(m.ctx.gpr[3], 0);
        assert!(m.gpr_known(3));
        assert_eq!(m.gpr_unknown_origin(6), Some(0x1238));
        assert_eq!(m.gpr_unknown_origin(7), Some(0x1234));
        assert!(k.calls[index].completed);
        assert_eq!(k.calls[index].result, Some(0));
        assert_eq!(
            k.named_objects.snapshot().objects[0].state,
            ObjectState::Semaphore {
                count: 1,
                maximum: 3
            }
        );
        let before = k.named_objects.snapshot();
        assert!(k.poll_semaphore_wait(&mut m, &request).is_err());
        assert_eq!(k.named_objects.snapshot(), before);
    }

    #[test]
    fn release_count_uses_its_console_word_and_preserves_real_permit_handoff() {
        for count_register in [1, 0xffff_ffff_0000_0001, 0x1234_5678_0000_0001] {
            let (mut m, mut k, handle) = fixture(0);
            let request = k.begin_semaphore_wait(&m, WAIT).unwrap().unwrap();
            m.ctx.gpr[3..6].copy_from_slice(&[
                u64::from(handle),
                count_register,
                u64::from(OUT + 4),
            ]);
            k.call(&mut m, RELEASE).unwrap();
            assert_eq!(m.ctx.gpr[3], 0);
            assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4)).unwrap(), 0);
            let call = k.calls.last().unwrap();
            assert!(call.completed);
            assert_eq!(call.arguments[1], Some(1));
            let ServiceOutput::SemaphoreReleased { receipt } = &call.outputs[0] else {
                panic!("release receipt")
            };
            assert_eq!((receipt.released, receipt.resulting_count), (1, 0));
            assert_eq!(receipt.granted_wait_ids.len(), 1);
            assert!(k.poll_semaphore_wait(&mut m, &request).unwrap());
            assert_eq!(m.ctx.gpr[3], 0);
        }

        for (register, value) in [
            (4, 0xffff_ffff_0000_0000),
            (4, 0x0000_0000_8000_0001),
            (3, 0x1234_5678_4000_0004),
            (5, 0x1234_5678_0000_3004),
        ] {
            let (mut m, mut k, handle) = fixture(0);
            let _request = k.begin_semaphore_wait(&m, WAIT).unwrap().unwrap();
            m.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 1, u64::from(OUT + 4)]);
            m.ctx.gpr[register] = value;
            let before = k.named_objects.snapshot();
            let generation = k.wait_notification_generation();
            assert!(k.call(&mut m, RELEASE).is_err());
            assert_eq!(k.named_objects.snapshot(), before);
            assert_eq!(k.wait_notification_generation(), generation);
            assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4)).unwrap(), 0xa5a5_a5a5);
            assert!(!k.calls.last().unwrap().completed);
        }
    }

    #[test]
    fn invalid_wait_controls_identity_and_audit_never_consume_a_permit() {
        for case in 0..7 {
            let (mut m, mut k, _) = fixture(1);
            match case {
                0 => m.invalidate_gpr(6, 0x1234),
                1 => m.ctx.gpr[3] |= 1_u64 << 40,
                2 => m.ctx.gpr[4] = 0,
                3 => m.ctx.gpr[5] = 1,
                4 => m.ctx.gpr[6] = OUT as u64,
                5 => m.exclusive_single_thread = false,
                _ => m.ctx.gpr[13] = 0,
            }
            let before = k.named_objects.snapshot();
            assert!(k.begin_semaphore_wait(&m, WAIT).is_err());
            assert_eq!(k.named_objects.snapshot(), before);
            assert!(!k.calls.last().unwrap().completed);
        }
        let (mut m, mut k, _) = fixture(1);
        let request = k.begin_semaphore_wait(&m, WAIT).unwrap().unwrap();
        let (mut other_m, mut other, _) = fixture(1);
        let _other_request = other.begin_semaphore_wait(&other_m, WAIT).unwrap().unwrap();
        let before = other.named_objects.snapshot();
        assert!(other.poll_semaphore_wait(&mut other_m, &request).is_err());
        assert_eq!(other.named_objects.snapshot(), before);
        k.calls.last_mut().unwrap().target += 4;
        let before = k.named_objects.snapshot();
        assert!(k.poll_semaphore_wait(&mut m, &request).is_err());
        assert_eq!(k.named_objects.snapshot(), before);
    }

    #[test]
    fn release_validation_and_generation_overflow_roll_back_outputs_and_grants() {
        for case in 0..8 {
            let (mut m, mut k, handle) = fixture(0);
            let _request = k.begin_semaphore_wait(&m, WAIT).unwrap().unwrap();
            m.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 1, u64::from(OUT + 4)]);
            match case {
                0 => k.wait_notification_generation = u64::MAX,
                1 => m.ctx.gpr[4] = 0,
                2 => m.ctx.gpr[4] = 4,
                3 => m.ctx.gpr[5] = u64::from(OUT + 1),
                4 => m.ctx.gpr[3] |= 1_u64 << 40,
                5 => m.invalidate_gpr(5, 0x1234),
                6 => m.exclusive_single_thread = false,
                _ => m.ctx.gpr[13] = 0,
            }
            let before = k.named_objects.snapshot();
            let generation = k.wait_notification_generation();
            let regs = m.ctx.gpr;
            assert!(k.call(&mut m, RELEASE).is_err());
            assert_eq!(k.named_objects.snapshot(), before);
            assert_eq!(k.wait_notification_generation(), generation);
            assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4)).unwrap(), 0xa5a5_a5a5);
            assert_eq!(m.ctx.gpr, regs);
            let call = k.calls.last().unwrap();
            assert!(!call.completed && call.result.is_none() && call.outputs.is_empty());
        }
    }

    #[test]
    fn ordinary_service_never_succeeds_a_zero_count_wait_and_invalid_release_does_not_notify() {
        let (mut m, mut k, handle) = fixture(0);
        let before = k.named_objects.snapshot();
        assert_eq!(
            k.call(&mut m, WAIT),
            Err(Fault::ServiceUnavailable { target: WAIT })
        );
        assert_eq!(k.named_objects.snapshot(), before);
        assert!(!k.calls.last().unwrap().completed);
        m.ctx.gpr[3] = u64::from(handle);
        k.call(&mut m, CLOSE).unwrap();
        m.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 1, 0]);
        k.call(&mut m, RELEASE).unwrap();
        assert_eq!(m.ctx.gpr[3], 0xc000_0008);
        assert_eq!(k.wait_notification_generation(), 0);
        assert!(k.calls.last().unwrap().outputs.is_empty());
        let json = serde_json::to_value(k.named_objects_snapshot()).unwrap();
        assert!(json.get("pending_semaphore_waits").is_none());
    }

    #[test]
    fn registered_child_releases_process_lease_and_observes_pre_wait_permit() {
        registered_child_wait(true, 1, None);
    }

    #[test]
    fn registered_child_ignores_unrelated_notification_and_stops_without_success() {
        registered_child_wait(false, 1, None);
    }

    #[test]
    fn registered_child_quantum_policies_wake_a_finite_wait_with_its_real_permit() {
        for quantum in [1, 64] {
            registered_child_wait(true, quantum, Some(-50_000_000));
        }
    }

    fn registered_child_wait(release_permit: bool, quantum: usize, interval: Option<i64>) {
        use crate::ThreadServiceRequest;
        use crate::host_thread::{HostThread, HostThreadExit};
        use ppc_runtime::process::ProcessCoordinator;
        use std::{sync::mpsc, time::Duration};
        const THREAD_CREATE: u32 = 0x2140;
        const THREAD_RESUME: u32 = 0x2150;
        const THREAD_EXIT: u32 = 0x2160;
        const SHARED: u32 = 0x7000;
        let (mut parent, mut kernel, handle) = fixture(0);
        parent
            .memory
            .map_regions_atomic(vec![
                (GuestAddr(0x4004), 0_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x4140), 259_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x4068), 0x5000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x5000), vec![0; 256]),
                (GuestAddr(SHARED), vec![0; 16]),
                (GuestAddr(0x82c80090), vec![0; 4]),
                (GuestAddr(0x82c8bae0), vec![0; 4]),
            ])
            .unwrap();
        if let Some(interval) = interval {
            parent
                .memory
                .store_u64(GuestAddr(SHARED + 8), interval as u64)
                .unwrap();
        }
        for (target, ordinal) in [(THREAD_CREATE, 13), (THREAD_RESUME, 245), (THREAD_EXIT, 25)] {
            kernel
                .imports
                .insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        let process = ProcessCoordinator::new(std::mem::take(&mut parent.memory), kernel);
        struct Cleanup {
            process: ProcessCoordinator<NativeKernel>,
            host: Option<HostThread>,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                // No active lease here: wake before cancelling/joining a worker.
                self.process.stop(Fault::NativeProcessUnavailable);
                drop(self.host.take());
            }
        }
        let mut cleanup = Cleanup {
            process: process.clone(),
            host: None,
        };
        let (ready, observed) = mpsc::sync_channel(1);
        let (release_host_wait, may_wait) = mpsc::sync_channel(1);
        let (still_pending, pending) = mpsc::sync_channel(1);
        let (finished, done) = mpsc::sync_channel(1);
        let stop = Fault::UntranslatedCode(0x1234);
        let result = process.lease(&mut parent).unwrap().run(|m, s| {
            s.set_quantum(quantum)?;
            m.ctx.gpr[3..10].copy_from_slice(&[
                u64::from(OUT + 4),
                0,
                u64::from(OUT + 8),
                0xffff_ffff_82c8_0090,
                0xffff_ffff_82c8_bae0,
                u64::from(SHARED + 8),
                1,
            ]);
            let Some(ThreadServiceRequest::Create(request)) =
                s.kernel_mut()?.thread_service_request(m, THREAD_CREATE)?
            else {
                panic!("create request")
            };
            let prepared = s.kernel_mut()?.prepare_spawn(m, request)?;
            let layout = prepared.layout();
            let child_process = s.coordinator();
            let worker =
                HostThread::spawn_suspended("registered-semaphore-waiter".into(), move || {
                    let mut child = layout.make_machine();
                    let result = child_process.lease(&mut child)?.run(|m, s| {
                        s.set_quantum(quantum)?;
                        for pc in 0..quantum {
                            s.checkpoint(m, pc as u32)?;
                        }
                        m.ctx.gpr[3..7].copy_from_slice(&[
                            u64::from(handle),
                            1,
                            0,
                            if interval.is_some() {
                                u64::from(SHARED + 8)
                            } else {
                                0
                            },
                        ]);
                        let request = s.kernel_mut()?.begin_semaphore_wait(m, WAIT)?.unwrap();
                        assert_eq!(request.deadline().is_some(), interval.is_some());
                        let mut first = true;
                        loop {
                            let observation = child_process.notification()?;
                            if s.kernel_mut()?.poll_semaphore_wait(m, &request)? {
                                break;
                            }
                            s.with_released(m, || {
                                if first {
                                    ready
                                        .send(())
                                        .map_err(|_| Fault::NativeProcessUnavailable)?;
                                    may_wait
                                        .recv_timeout(Duration::from_secs(5))
                                        .map_err(|_| Fault::NativeProcessUnavailable)?;
                                    first = false;
                                } else {
                                    still_pending
                                        .send(())
                                        .map_err(|_| Fault::NativeProcessUnavailable)?;
                                }
                                // Parent notification intentionally precedes the first
                                // host wait. The observed revision prevents lost wakes.
                                match request.deadline() {
                                    Some(deadline) => child_process
                                        .wait_for_notification_until(observation, deadline),
                                    None => child_process.wait_for_notification(observation),
                                }
                            })?;
                        }
                        assert_eq!(m.ctx.gpr[3], 0);
                        assert_eq!(m.memory.load_u32(GuestAddr(SHARED))?, 0x12345678);
                        m.memory.store_u32(GuestAddr(SHARED + 4), 73)?;
                        m.ctx.gpr[3] = 77;
                        let Some(ThreadServiceRequest::Exit(exit)) =
                            s.kernel_mut()?.thread_service_request(m, THREAD_EXIT)?
                        else {
                            panic!("exit request")
                        };
                        let code = s.kernel_mut()?.complete_thread_exit(m, exit)?;
                        Err(Fault::ThreadExited { code })
                    });
                    assert_eq!(child.memory.regions().count(), 0);
                    finished
                        .send(result.clone())
                        .map_err(|_| Fault::NativeProcessUnavailable)?;
                    match result {
                        Err(Fault::ThreadExited { code }) => Ok(code),
                        Err(error) => Err(error),
                        Ok(()) => Err(Fault::NativeProcessUnavailable),
                    }
                })
                .map_err(|_| Fault::NativeProcessUnavailable)?;
            let committed = s.kernel_mut()?.commit_spawn(m, prepared, &worker)?;
            cleanup.host = Some(worker);
            m.ctx.gpr[3..5].copy_from_slice(&[u64::from(committed.handle), u64::from(OUT + 8)]);
            let Some(ThreadServiceRequest::Resume(resume)) =
                s.kernel_mut()?.thread_service_request(m, THREAD_RESUME)?
            else {
                panic!("resume request")
            };
            s.kernel_mut()?.resume_thread(m, resume)?;
            s.with_released(m, || {
                observed
                    .recv_timeout(Duration::from_secs(5))
                    .map_err(|_| Fault::NativeProcessUnavailable)
            })?;
            // Getting this lease proves the child has returned the shared RAM.
            m.memory.store_u32(GuestAddr(SHARED), 0x12345678)?;
            for pc in 0..quantum {
                s.checkpoint(m, pc as u32)?;
            }
            let before = s.kernel_mut()?.wait_notification_generation();
            if release_permit {
                m.ctx.gpr[3..6].copy_from_slice(&[u64::from(handle), 1, 0]);
                s.call(m, RELEASE)?;
                assert_eq!(s.kernel_mut()?.wait_notification_generation(), before + 1);
            }
            process.notify_waiters()?;
            release_host_wait.send(()).unwrap();
            if release_permit {
                let outcome = s.with_released(m, || {
                    done.recv_timeout(Duration::from_secs(5))
                        .map_err(|_| Fault::NativeProcessUnavailable)
                })?;
                assert_eq!(outcome, Err(Fault::ThreadExited { code: 77 }));
                assert_eq!(m.memory.load_u32(GuestAddr(SHARED + 4))?, 73);
                Ok(())
            } else {
                s.with_released(m, || {
                    pending
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(|_| Fault::NativeProcessUnavailable)?;
                    assert!(matches!(done.try_recv(), Err(mpsc::TryRecvError::Empty)));
                    process.stop(stop.clone());
                    Ok(())
                })?;
                panic!("stopped process cannot reacquire a successful lease")
            }
        });
        assert_eq!(
            result,
            if release_permit {
                Ok(())
            } else {
                Err(stop.clone())
            }
        );
        if !release_permit {
            assert_eq!(
                done.recv_timeout(Duration::from_secs(5)).unwrap(),
                Err(stop.clone())
            );
        }
        let exit = cleanup.host.take().unwrap().join().unwrap();
        assert_eq!(
            exit,
            HostThreadExit::Returned(if release_permit { Ok(77) } else { Err(stop) })
        );
        process.stop(Fault::NativeProcessUnavailable);
        let (memory, kernel) = process.take_stopped_state().unwrap();
        assert_eq!(
            memory.load_u32(GuestAddr(SHARED + 4)).unwrap(),
            if release_permit { 73 } else { 0 }
        );
        let wait = kernel
            .calls
            .iter()
            .find(|call| call.ordinal == 253)
            .unwrap();
        assert_eq!(wait.completed, release_permit);
        assert_eq!(wait.result, release_permit.then_some(0));
        let snapshot = kernel.named_objects_snapshot();
        assert_eq!(
            snapshot.pending_semaphore_waits.len(),
            usize::from(!release_permit)
        );
        assert!(matches!(
            snapshot.objects[0].state,
            ObjectState::Semaphore {
                count: 0,
                maximum: 3
            }
        ));
        if release_permit {
            assert_eq!(kernel.child_threads_snapshot()[0].exit_code, Some(77));
            let release = kernel
                .calls
                .iter()
                .find(|call| call.ordinal == 243)
                .unwrap();
            assert!(release.completed);
        }
    }
}
