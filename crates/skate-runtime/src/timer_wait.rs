//! Native one-shot timer wait frontend. A deadline wake is only a request to
//! recheck the retained object's current generation and real monotonic clock.
use crate::{NativeKernel, ServiceCall, TimerWaitPoll};
use ppc_runtime::{Fault, Machine};

pub struct TimerWaitRequest {
    retained: crate::named_objects::RetainedTimerWait,
    call_index: usize,
    target: u32,
    caller: u32,
    arguments: [u32; 4],
}

impl NativeKernel {
    pub fn begin_timer_wait(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<TimerWaitRequest>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xboxkrnl.exe"
            || *ordinal != 253
            || !machine.gpr_known(3)
            || !self
                .named_objects
                .is_timer_handle(machine.ctx.gpr[3] as u32)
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
            .retain_timer_wait(machine, arguments, target)?;
        Ok(Some(TimerWaitRequest {
            retained,
            call_index,
            target,
            caller,
            arguments,
        }))
    }

    pub fn poll_timer_wait(
        &mut self,
        machine: &mut Machine,
        request: &TimerWaitRequest,
    ) -> Result<TimerWaitPoll, Fault> {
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
        let state =
            self.named_objects
                .poll_timer_wait(machine, &request.retained, request.target)?;
        if state == TimerWaitPoll::Completed {
            machine.ctx.gpr[3] = 0;
            machine.mark_gprs_known(1 << 3);
            let call = &mut self.calls[request.call_index];
            call.result = Some(0);
            call.completed = true;
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServiceOutput;
    use ppc_runtime::{GuestAddr, Services, process::ProcessCoordinator};
    use std::{sync::mpsc, thread, time::Duration};
    const CREATE: u32 = 0x2100;
    const ARM: u32 = 0x2110;
    const WAIT: u32 = 0x2120;
    const OUT: u32 = 0x3000;
    const DUE: u32 = 0x3010;

    fn fixture() -> (Machine, NativeKernel, u32) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x6000;
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(OUT), vec![0; 64]),
            ])
            .unwrap();
        for (target, ordinal) in [(CREATE, 215), (ARM, 250), (WAIT, 253)] {
            k.imports.insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        m.ctx.gpr[3..6].copy_from_slice(&[u64::from(OUT), 0, 0]);
        k.call(&mut m, CREATE).unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        arm_inputs(&mut m, handle, -166666);
        (m, k, handle)
    }

    fn arm_inputs(m: &mut Machine, handle: u32, due: i64) {
        m.memory.store_u64(GuestAddr(DUE), due as u64).unwrap();
        m.ctx.gpr[3..11].copy_from_slice(&[u64::from(handle), u64::from(DUE), 0, 1, 0, 0, 0, 0]);
        m.mark_gprs_known(0xff << 3);
    }

    #[test]
    fn eight_arg_arm_records_real_deadline_and_notification_revision() {
        let (mut m, mut k, handle) = fixture();
        m.invalidate_gpr(11, 0x1234);
        k.call(&mut m, ARM).unwrap();
        assert_eq!(k.wait_notification_generation(), 1);
        assert_eq!(m.ctx.gpr[3], 0);
        assert_eq!(m.gpr_unknown_origin(11), Some(0x1234));
        let call = k.calls.last().unwrap();
        assert_eq!(
            call.arguments,
            vec![
                Some(handle),
                Some(DUE),
                Some(0),
                Some(1),
                Some(0),
                Some(0),
                Some(0),
                Some(0)
            ]
        );
        assert!(call.completed);
        let [ServiceOutput::TimerArmed { receipt }] = call.outputs.as_slice() else {
            panic!("timer receipt")
        };
        assert_eq!(receipt.generation, 1);
        assert_eq!(receipt.due_time_100ns, -166666);
        assert_eq!(receipt.delay_nanoseconds, 16666600);
        arm_inputs(&mut m, handle, -333333);
        k.call(&mut m, ARM).unwrap();
        assert_eq!(k.wait_notification_generation(), 2);
    }

    #[test]
    fn unknown_eighth_arg_unsupported_controls_and_revision_overflow_are_transactional() {
        for case in 0..5 {
            let (mut m, mut k, _) = fixture();
            match case {
                0 => m.invalidate_gpr(10, 0x9876),
                1 => m.ctx.gpr[6] = 2,
                2 => m.ctx.gpr[9] = 60,
                3 => m.ctx.gpr[4] |= 1_u64 << 40,
                _ => k.wait_notification_generation = u64::MAX,
            }
            let before = k.named_objects.snapshot();
            let revision = k.wait_notification_generation();
            let gprs = m.ctx.gpr;
            assert!(k.call(&mut m, ARM).is_err());
            assert_eq!(k.named_objects.snapshot(), before);
            assert_eq!(k.wait_notification_generation(), revision);
            assert_eq!(m.ctx.gpr, gprs);
            assert!(!k.calls.last().unwrap().completed);
            assert!(k.calls.last().unwrap().outputs.is_empty());
            if case == 0 {
                assert_eq!(k.calls.last().unwrap().arguments[7], None);
            }
        }
    }

    #[test]
    fn actual_timer_wait_releases_process_and_expires_or_stops_without_fake_success() {
        for stop in [false, true] {
            let (started, ready) = mpsc::channel();
            let (allow, allowed) = mpsc::channel();
            let (finished, done) = mpsc::channel();
            let worker = thread::spawn(move || {
                let (mut m, mut k, handle) = fixture();
                arm_inputs(&mut m, handle, if stop { -100_000_000 } else { -200_000 });
                k.call(&mut m, ARM).unwrap();
                m.ctx.gpr[3..7].copy_from_slice(&[u64::from(handle), 1, 0, 0]);
                let p = ProcessCoordinator::new(std::mem::take(&mut m.memory), k);
                let result = p.lease(&mut m).unwrap().run(|m, s| {
                    let request = s.kernel_mut()?.begin_timer_wait(m, WAIT)?.unwrap();
                    s.with_released(m, || {
                        started.send(p.clone()).unwrap();
                        allowed
                            .recv_timeout(Duration::from_secs(5))
                            .map_err(|_| Fault::NativeProcessUnavailable)
                    })?;
                    loop {
                        let observation = p.notification()?;
                        match s.kernel_mut()?.poll_timer_wait(m, &request)? {
                            TimerWaitPoll::Completed => break,
                            TimerWaitPoll::Pending { deadline, .. } => {
                                s.with_released(m, || match deadline {
                                    Some(deadline) => {
                                        p.wait_for_notification_until(observation, deadline)
                                    }
                                    None => p.wait_for_notification(observation),
                                })?;
                            }
                        }
                    }
                    assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4))?, 73);
                    Ok(())
                });
                finished.send(result).unwrap();
                assert!(m.memory.regions().next().is_none());
            });
            let p = ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut parent = Machine::default();
            p.lease(&mut parent)
                .unwrap()
                .run(|m, _| m.memory.store_u32(GuestAddr(OUT + 4), 73))
                .unwrap();
            if stop {
                p.stop(Fault::UntranslatedCode(0x1234));
            }
            allow.send(()).unwrap();
            let result = done.recv_timeout(Duration::from_secs(5));
            if result.is_err() {
                p.stop(Fault::NativeProcessUnavailable);
            }
            worker.join().unwrap();
            assert_eq!(
                result.unwrap(),
                if stop {
                    Err(Fault::UntranslatedCode(0x1234))
                } else {
                    Ok(())
                }
            );
            p.stop(Fault::NativeProcessUnavailable);
            let (_, k) = p.take_stopped_state().unwrap();
            assert_eq!(k.calls.last().unwrap().completed, !stop);
        }
    }
}
