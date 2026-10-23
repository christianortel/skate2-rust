//! Original two-input event signal, connected to retained native waits.
//! The process frontend observes the notification revision and wakes its
//! condition variable after the owned predicate has committed under its lease.
use crate::{NativeKernel, ServiceOutput};
use ppc_runtime::{Fault, Machine};

impl NativeKernel {
    pub(super) fn signal_event(&mut self, machine: &Machine, target: u32) -> Result<(), Fault> {
        let unavailable = || Fault::ServiceUnavailable { target };
        self.thread_objects.validate_current(machine, target)?;
        let next = self
            .wait_notification_generation
            .checked_add(1)
            .ok_or_else(unavailable)?;
        for value in &machine.ctx.gpr[3..5] {
            if *value != u64::from(*value as u32) && *value != *value as u32 as i32 as i64 as u64 {
                return Err(unavailable());
            }
        }
        self.calls
            .last_mut()
            .ok_or_else(unavailable)?
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable())?;
        let receipt = self.named_objects.signal_event(
            machine,
            [machine.ctx.gpr[3] as u32, machine.ctx.gpr[4] as u32],
            target,
        )?;
        self.wait_notification_generation = next;
        self.calls
            .last_mut()
            .expect("signal call recorded before commit")
            .outputs
            .push(ServiceOutput::EventSignaled { receipt });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::named_objects::ObjectState;
    use ppc_runtime::{GuestAddr, Services};

    const SIGNAL: u32 = 0x2100;
    const CREATE: u32 = 0x2110;
    const WAIT: u32 = 0x2120;
    const CLOSE: u32 = 0x2130;
    const OUT: u32 = 0x3000;

    fn fixture(manual: bool) -> (Machine, NativeKernel, u32) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x6000;
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(OUT), vec![0; 16]),
            ])
            .unwrap();
        for (target, ordinal) in [(SIGNAL, 246), (CREATE, 209), (WAIT, 253), (CLOSE, 207)] {
            k.imports.insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        m.ctx.gpr[3..7].copy_from_slice(&[u64::from(OUT), 0, u64::from(!manual), 0]);
        k.call(&mut m, CREATE).unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        (m, k, handle)
    }

    fn signal(m: &mut Machine, k: &mut NativeKernel, handle: u32) {
        m.ctx.gpr[3..5].copy_from_slice(&[u64::from(handle), 0]);
        k.call(m, SIGNAL).unwrap();
        assert_eq!(m.ctx.gpr[3], 0);
        let call = k.calls.last().unwrap();
        assert_eq!(call.arguments, [Some(handle), Some(0)]);
        assert!(call.completed && call.result == Some(0));
    }

    #[test]
    fn actual_signal_service_grants_existing_waiters_and_retains_identity() {
        for manual in [false, true] {
            let (mut m, mut k, handle) = fixture(manual);
            m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
            let first = k.begin_event_wait(&m, WAIT).unwrap().unwrap();
            let second = k.begin_event_wait(&m, WAIT).unwrap().unwrap();
            assert!(!k.poll_event_wait(&mut m, &first).unwrap());
            for register in 5..11 {
                m.invalidate_gpr(register, 0x1234);
            }
            signal(&mut m, &mut k, handle);
            let first_receipt = &k.calls.last().unwrap().outputs[0];
            assert!(
                matches!(first_receipt, ServiceOutput::EventSignaled { receipt } if receipt.handle == handle && receipt.manual_reset == manual && !receipt.previously_signaled)
            );
            signal(&mut m, &mut k, handle);
            assert!(
                matches!(&k.calls.last().unwrap().outputs[0], ServiceOutput::EventSignaled { receipt } if receipt.previously_signaled == manual && receipt.granted_wait_id.is_some() != manual)
            );
            assert_eq!(k.wait_notification_generation(), 2);
            assert!(k.poll_event_wait(&mut m, &first).unwrap());
            assert!(k.poll_event_wait(&mut m, &first).is_err());
            assert!(k.poll_event_wait(&mut m, &second).unwrap());
            m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
            m.mark_gprs_known(0b1111 << 3);
            let third = k.begin_event_wait(&m, WAIT).unwrap().unwrap();
            if !manual {
                signal(&mut m, &mut k, handle);
            }
            // Closing the only handle preserves an already-retained identity.
            m.ctx.gpr[3] = u64::from(handle);
            k.call(&mut m, CLOSE).unwrap();
            let before = k.named_objects_snapshot();
            let revision = k.wait_notification_generation();
            m.ctx.gpr[3..5].copy_from_slice(&[u64::from(handle), 0]);
            assert!(k.call(&mut m, SIGNAL).is_err());
            assert_eq!(k.named_objects_snapshot(), before);
            assert_eq!(k.wait_notification_generation(), revision);
            assert!(k.poll_event_wait(&mut m, &third).unwrap());
            assert!(k.named_objects_snapshot().objects.is_empty());
        }
    }

    #[test]
    fn invalid_signal_inputs_leave_state_revision_and_success_audit_unchanged() {
        let (mut m, mut k, handle) = fixture(false);
        let before = k.named_objects_snapshot();
        for (event, output, exclusive) in [
            (0, 0, true),
            (u64::from(handle) + 4, 0, true),
            (u64::from(handle), u64::from(OUT), true),
            (u64::from(handle) | (1 << 32), 0, true),
            (u64::from(handle), 1 << 32, true),
            (u64::from(handle), 0, false),
        ] {
            m.exclusive_single_thread = exclusive;
            m.ctx.gpr[3..5].copy_from_slice(&[event, output]);
            assert!(k.call(&mut m, SIGNAL).is_err());
            assert_eq!(k.named_objects_snapshot(), before);
            assert_eq!(k.wait_notification_generation(), 0);
            let call = k.calls.last().unwrap();
            assert!(!call.completed && call.result.is_none() && call.outputs.is_empty());
        }
        m.exclusive_single_thread = true;
        m.ctx.gpr[3..5].copy_from_slice(&[u64::from(handle), 0]);
        for register in [3, 4, 13] {
            m.invalidate_gpr(register, 0x5678);
            assert!(k.call(&mut m, SIGNAL).is_err());
            assert_eq!(k.named_objects_snapshot(), before);
            assert_eq!(k.wait_notification_generation(), 0);
            m.mark_gprs_known(1 << register);
        }
        k.wait_notification_generation = u64::MAX;
        assert!(k.call(&mut m, SIGNAL).is_err());
        assert_eq!(k.named_objects_snapshot(), before);
        assert_eq!(k.wait_notification_generation(), u64::MAX);
        k.wait_notification_generation = 0;
        // A kernel moved to a different real Rust thread is not its binding.
        std::thread::spawn(move || {
            assert!(k.call(&mut m, SIGNAL).is_err());
            assert_eq!(k.named_objects_snapshot(), before);
            assert_eq!(k.wait_notification_generation(), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn signal_retains_state_until_a_later_auto_reset_wait() {
        let (mut m, mut k, handle) = fixture(false);
        signal(&mut m, &mut k, handle);
        signal(&mut m, &mut k, handle);
        assert!(
            matches!(&k.calls.last().unwrap().outputs[0], ServiceOutput::EventSignaled { receipt } if receipt.previously_signaled && receipt.granted_wait_id.is_none())
        );
        assert!(matches!(
            k.named_objects_snapshot().objects[0].state,
            ObjectState::Event {
                signaled: true,
                manual_reset: false
            }
        ));
        m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
        let wait = k.begin_event_wait(&m, WAIT).unwrap().unwrap();
        assert!(k.poll_event_wait(&mut m, &wait).unwrap());
        assert!(matches!(
            k.named_objects_snapshot().objects[0].state,
            ObjectState::Event {
                signaled: false,
                manual_reset: false
            }
        ));
        m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
        let second = k.begin_event_wait(&m, WAIT).unwrap().unwrap();
        assert!(!k.poll_event_wait(&mut m, &second).unwrap());
    }

    #[test]
    fn registered_native_waiter_observes_signal_sent_before_its_host_wait() {
        use crate::host_thread::{HostThread, HostThreadExit};
        use crate::thread_runtime::ThreadServiceRequest;
        use ppc_runtime::process::ProcessCoordinator;
        use std::{sync::mpsc, time::Duration};
        const THREAD_CREATE: u32 = 0x2140;
        const THREAD_RESUME: u32 = 0x2150;
        const THREAD_EXIT: u32 = 0x2160;
        const SHARED: u32 = 0x7000;
        let (mut parent, mut kernel, handle) = fixture(false);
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
        for (target, ordinal) in [(THREAD_CREATE, 13), (THREAD_RESUME, 245), (THREAD_EXIT, 25)] {
            kernel
                .imports
                .insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        parent.ctx.gpr[3..7].copy_from_slice(&[u64::from(OUT + 12), 0, 1, 0]);
        kernel.call(&mut parent, CREATE).unwrap();
        let unrelated = parent.memory.load_u32(GuestAddr(OUT + 12)).unwrap();
        let unrelated_id = kernel
            .named_objects_snapshot()
            .handles
            .iter()
            .find(|entry| entry.handle == unrelated)
            .unwrap()
            .object_id;
        let process = ProcessCoordinator::new(std::mem::take(&mut parent.memory), kernel);
        struct Cleanup {
            process: ProcessCoordinator<NativeKernel>,
            host: Option<HostThread>,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                // Outside every lease: wake a parked worker before joining.
                self.process.stop(Fault::NativeProcessUnavailable);
                drop(self.host.take());
            }
        }
        let mut cleanup = Cleanup {
            process: process.clone(),
            host: None,
        };
        let (ready, observed) = mpsc::sync_channel(1);
        let (release_wait, may_wait) = mpsc::sync_channel(1);
        let (finished, done) = mpsc::sync_channel(1);
        {
            let mut lease = process.lease(&mut parent).unwrap();
            lease
                .run(|machine, services| {
                    machine.ctx.gpr[3..10].copy_from_slice(&[
                        u64::from(OUT + 4),
                        0,
                        u64::from(OUT + 8),
                        0xffff_ffff_82c8_0090,
                        0xffff_ffff_82c8_bae0,
                        u64::from(SHARED + 8),
                        1,
                    ]);
                    let Some(ThreadServiceRequest::Create(request)) = services
                        .kernel_mut()?
                        .thread_service_request(machine, THREAD_CREATE)?
                    else {
                        panic!("create request")
                    };
                    let prepared = services.kernel_mut()?.prepare_spawn(machine, request)?;
                    let layout = prepared.layout();
                    let child_process = services.coordinator();
                    let worker =
                        HostThread::spawn_suspended("registered-event-waiter".into(), move || {
                            let mut child = layout.make_machine();
                            let result =
                                child_process.lease(&mut child)?.run(|machine, services| {
                                    machine.ctx.gpr[3..7].copy_from_slice(&[
                                        u64::from(handle),
                                        1,
                                        0,
                                        0,
                                    ]);
                                    let request = services
                                        .kernel_mut()?
                                        .begin_event_wait(machine, WAIT)?
                                        .unwrap();
                                    let observation = child_process.notification()?;
                                    assert!(
                                        !services
                                            .kernel_mut()?
                                            .poll_event_wait(machine, &request)?
                                    );
                                    services.with_released(machine, || {
                                        ready
                                            .send(())
                                            .map_err(|_| Fault::NativeProcessUnavailable)?;
                                        may_wait
                                            .recv_timeout(Duration::from_secs(5))
                                            .map_err(|_| Fault::NativeProcessUnavailable)?;
                                        // Notification deliberately precedes the host wait.
                                        child_process.wait_for_notification(observation)
                                    })?;
                                    assert!(
                                        services
                                            .kernel_mut()?
                                            .poll_event_wait(machine, &request)?
                                    );
                                    assert_eq!(
                                        machine.memory.load_u32(GuestAddr(SHARED))?,
                                        0x12345678
                                    );
                                    machine.memory.store_u32(GuestAddr(SHARED + 4), 73)?;
                                    machine.ctx.gpr[3] = 77;
                                    let Some(ThreadServiceRequest::Exit(exit)) = services
                                        .kernel_mut()?
                                        .thread_service_request(machine, THREAD_EXIT)?
                                    else {
                                        panic!("exit request")
                                    };
                                    let code = services
                                        .kernel_mut()?
                                        .complete_thread_exit(machine, exit)?;
                                    Err(Fault::ThreadExited { code })
                                });
                            assert_eq!(child.memory.regions().count(), 0);
                            finished
                                .send(())
                                .map_err(|_| Fault::NativeProcessUnavailable)?;
                            match result {
                                Err(Fault::ThreadExited { code }) => Ok(code),
                                Err(error) => Err(error),
                                Ok(()) => Err(Fault::NativeProcessUnavailable),
                            }
                        })
                        .map_err(|_| Fault::NativeProcessUnavailable)?;
                    let committed = services
                        .kernel_mut()?
                        .commit_spawn(machine, prepared, &worker)?;
                    cleanup.host = Some(worker);
                    machine.ctx.gpr[3..5]
                        .copy_from_slice(&[u64::from(committed.handle), u64::from(OUT + 8)]);
                    let Some(ThreadServiceRequest::Resume(resume)) = services
                        .kernel_mut()?
                        .thread_service_request(machine, THREAD_RESUME)?
                    else {
                        panic!("resume request")
                    };
                    services.kernel_mut()?.resume_thread(machine, resume)?;
                    services.with_released(machine, || {
                        observed
                            .recv_timeout(Duration::from_secs(5))
                            .map_err(|_| Fault::NativeProcessUnavailable)
                    })?;
                    machine.memory.store_u32(GuestAddr(SHARED), 0x12345678)?;
                    let before = services.kernel_mut()?.wait_notification_generation();
                    machine.ctx.gpr[3..5].copy_from_slice(&[u64::from(handle), 0]);
                    services.call(machine, SIGNAL)?;
                    assert_eq!(
                        services.kernel_mut()?.wait_notification_generation(),
                        before + 1
                    );
                    process.notify_waiters()?;
                    release_wait.send(()).unwrap();
                    services.with_released(machine, || {
                        done.recv_timeout(Duration::from_secs(5))
                            .map_err(|_| Fault::NativeProcessUnavailable)
                    })?;
                    assert_eq!(machine.memory.load_u32(GuestAddr(SHARED + 4))?, 73);
                    let kernel = services.kernel_mut()?;
                    assert_eq!(kernel.child_threads_snapshot()[0].exit_code, Some(77));
                    assert!(
                        kernel
                            .named_objects_snapshot()
                            .pending_event_waits
                            .is_empty()
                    );
                    assert!(
                        kernel
                            .named_objects_snapshot()
                            .objects
                            .iter()
                            .any(|entry| entry.id == unrelated_id
                                && matches!(
                                    entry.state,
                                    ObjectState::Event {
                                        manual_reset: false,
                                        signaled: false
                                    }
                                ))
                    );
                    let signal = kernel
                        .calls
                        .iter()
                        .find(|call| call.ordinal == 246)
                        .unwrap();
                    let wait = kernel
                        .calls
                        .iter()
                        .find(|call| call.ordinal == 253)
                        .unwrap();
                    assert!(signal.completed && wait.completed);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(
            cleanup.host.take().unwrap().join().unwrap(),
            HostThreadExit::Returned(Ok(77))
        );
        process.stop(Fault::NativeProcessUnavailable);
        let (memory, kernel) = process.take_stopped_state().unwrap();
        assert_eq!(memory.load_u32(GuestAddr(SHARED + 4)).unwrap(), 73);
        assert_eq!(kernel.child_threads_snapshot()[0].exit_code, Some(77));
    }
}
