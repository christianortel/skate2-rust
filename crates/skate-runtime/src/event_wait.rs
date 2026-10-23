//! Event waits owned by a native process frontend. The caller must release its
//! process lease while pending, recheck after notifications, and stop on faults.
//! Original event signals are handled separately. Timeout and alert delivery
//! remain unsupported here; timer waits have their own retained request type.
use crate::{NativeKernel, ServiceCall};
use ppc_runtime::{Fault, Machine};

pub struct EventWaitRequest {
    retained: crate::named_objects::RetainedEventWait,
    call_index: usize,
    target: u32,
    caller: u32,
    arguments: [u32; 4],
}

impl NativeKernel {
    /// Intercept the reached four-argument wait only for owned events. Other
    /// object types retain the existing immediate service implementation.
    pub fn begin_event_wait(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<EventWaitRequest>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xboxkrnl.exe"
            || *ordinal != 253
            || !machine.gpr_known(3)
            || !self
                .named_objects
                .is_event_handle(machine.ctx.gpr[3] as u32)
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
            .retain_event_wait(machine, arguments, target)?;
        Ok(Some(EventWaitRequest {
            retained,
            call_index,
            target,
            caller,
            arguments,
        }))
    }

    /// Pending never changes r3, its provenance, or the incomplete service
    /// record. Completion consumes the real signal before publishing success.
    pub fn poll_event_wait(
        &mut self,
        machine: &mut Machine,
        request: &EventWaitRequest,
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
        if !self
            .named_objects
            .poll_event_wait(machine, &request.retained, request.target)?
        {
            return Ok(false);
        }
        machine.ctx.gpr[3] = 0;
        machine.mark_gprs_known(1 << 3);
        let call = &mut self.calls[request.call_index];
        call.result = Some(0);
        call.completed = true;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ppc_runtime::{GuestAddr, Services, process::ProcessCoordinator};
    use std::{sync::mpsc, thread, time::Duration};

    const WAIT: u32 = 0x2100;
    const CREATE: u32 = 0x2110;
    const OUT: u32 = 0x3000;

    fn fixture() -> (Machine, NativeKernel, u32) {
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
        for (target, ordinal) in [(WAIT, 253), (CREATE, 209)] {
            k.imports.insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        m.ctx.gpr[3..7].copy_from_slice(&[u64::from(OUT), 0, 1, 0]);
        k.call(&mut m, CREATE).unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
        m.invalidate_gpr(7, 0x1234); // The old fifth audit slot is not an argument.
        (m, k, handle)
    }

    #[test]
    fn pending_preserves_registers_and_completes_the_original_audit_once() {
        let (mut m, mut k, handle) = fixture();
        let request = k.begin_event_wait(&m, WAIT).unwrap().unwrap();
        let regs = m.ctx.gpr;
        for _ in 0..3 {
            assert!(!k.poll_event_wait(&mut m, &request).unwrap());
            assert_eq!(m.ctx.gpr, regs);
            assert!(!k.calls.last().unwrap().completed);
            assert_eq!(
                k.calls.last().unwrap().arguments,
                vec![Some(handle), Some(1), Some(0), Some(0)]
            );
        }
        k.named_objects.signal_event_for_test(handle);
        assert!(k.poll_event_wait(&mut m, &request).unwrap());
        assert_eq!(m.ctx.gpr[3], 0);
        assert!(m.gpr_known(3));
        assert_eq!(m.gpr_unknown_origin(7), Some(0x1234));
        assert_eq!(k.calls.last().unwrap().result, Some(0));
        assert!(k.calls.last().unwrap().completed);
        let before = k.named_objects.snapshot();
        assert!(k.poll_event_wait(&mut m, &request).is_err());
        assert_eq!(k.named_objects.snapshot(), before);
    }

    #[test]
    fn invalid_wait_inputs_and_audit_do_not_consume_or_register() {
        for case in 0..5 {
            let (mut m, mut k, handle) = fixture();
            match case {
                0 => m.invalidate_gpr(6, 0x1234),
                1 => m.ctx.gpr[3] |= 1_u64 << 40,
                2 => m.ctx.gpr[4] = 0,
                3 => m.ctx.gpr[5] = 1,
                _ => m.exclusive_single_thread = false,
            }
            let before = k.named_objects.snapshot();
            assert!(k.begin_event_wait(&m, WAIT).is_err());
            assert_eq!(k.named_objects.snapshot(), before);
            assert!(!k.calls.last().unwrap().completed);
            assert_eq!(before.handles[0].handle, handle);
        }
        let (mut m, mut k, handle) = fixture();
        let request = k.begin_event_wait(&m, WAIT).unwrap().unwrap();
        k.named_objects.signal_event_for_test(handle);
        k.calls.last_mut().unwrap().target += 4;
        let before = k.named_objects.snapshot();
        assert!(k.poll_event_wait(&mut m, &request).is_err());
        assert_eq!(k.named_objects.snapshot(), before);
    }

    #[test]
    fn actual_host_wait_releases_ram_and_requires_a_real_signal_or_process_stop() {
        for signal in [true, false] {
            let (started, ready) = mpsc::channel();
            let (finished, done) = mpsc::channel();
            let worker = thread::spawn(move || {
                let (mut m, k, handle) = fixture(); // Bind kernel on its actual owner.
                let process = ProcessCoordinator::new(std::mem::take(&mut m.memory), k);
                let result = process.lease(&mut m).unwrap().run(|m, s| {
                    let request = s.kernel_mut()?.begin_event_wait(m, WAIT)?.unwrap();
                    let mut first = true;
                    loop {
                        let observation = process.notification()?;
                        if s.kernel_mut()?.poll_event_wait(m, &request)? {
                            break;
                        }
                        if first {
                            started.send((process.clone(), handle)).unwrap();
                            first = false;
                        }
                        s.with_released(m, || process.wait_for_notification(observation))?;
                    }
                    assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4))?, 73);
                    Ok(())
                });
                finished.send(result).unwrap();
                assert!(m.memory.regions().next().is_none());
            });
            let (p, handle) = ready.recv_timeout(Duration::from_secs(5)).unwrap();
            // The worker has observed the false predicate. This lease can only
            // arrive after it releases RAM; the notification must survive even
            // if it arrives before the worker's condition-variable wait.
            let mut parent = Machine::default();
            p.lease(&mut parent)
                .unwrap()
                .run(|m, s| {
                    m.memory.store_u32(GuestAddr(OUT + 4), 73)?;
                    if signal {
                        s.kernel_mut()?.named_objects.signal_event_for_test(handle);
                        p.notify_waiters()?;
                    }
                    Ok(())
                })
                .unwrap();
            if !signal {
                p.notify_waiters().unwrap(); // Unrelated wake is not event success.
                let early = done.recv_timeout(Duration::from_millis(50));
                p.stop(Fault::UntranslatedCode(0x1234));
                assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
            }
            let result = done.recv_timeout(Duration::from_secs(5));
            if result.is_err() {
                p.stop(Fault::NativeProcessUnavailable);
            }
            worker.join().unwrap();
            assert_eq!(
                result.unwrap(),
                if signal {
                    Ok(())
                } else {
                    Err(Fault::UntranslatedCode(0x1234))
                }
            );
            p.stop(Fault::NativeProcessUnavailable);
            let (_, k) = p.take_stopped_state().unwrap();
            assert_eq!(k.calls.last().unwrap().completed, signal);
            assert_eq!(
                k.named_objects.snapshot().pending_event_waits.len(),
                usize::from(!signal)
            );
        }
    }
}
