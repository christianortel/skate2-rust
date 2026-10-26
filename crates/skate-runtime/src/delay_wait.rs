//! The original idle worker's nonalertable 50 ms relative delay. A native
//! frontend retains this request and releases its process lease while parked.
use crate::{NativeKernel, ServiceCall, ServiceOutput};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const TARGET: u32 = 0x82d0_7f8c;
const CALL_PC: u32 = 0x8233_c0d8;
const CALL_WORD: u32 = 0x489c_beb5;
const INTERVAL: i64 = -500_000;
const DELAY: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeDelayReceipt {
    pub request_id: u64,
    pub caller_thread: u32,
    pub processor_control: u32,
    pub stack_pointer: u32,
    pub interval_address: u32,
    pub interval_100ns: i64,
    pub requested_nanoseconds: u128,
    pub clock: &'static str,
    pub elapsed_nanoseconds: Option<u128>,
}

pub struct DelayWaitRequest {
    owner: Arc<()>,
    sequence: u64,
    caller: u32,
    deadline: Instant,
}

impl DelayWaitRequest {
    /// Pass this native deadline to ProcessCoordinator's timed wait after
    /// releasing the process lease. A wake only requests another poll.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

pub(super) struct NativeDelays {
    owner: Arc<()>,
    next_sequence: u64,
    active: Vec<RetainedDelay>,
}

impl Default for NativeDelays {
    fn default() -> Self {
        Self {
            owner: Arc::new(()),
            next_sequence: 1,
            active: Vec::new(),
        }
    }
}
impl NativeDelays {
    pub(super) fn has_pending(&self, caller: u32) -> bool {
        self.active.iter().any(|delay| delay.caller == caller)
    }
}

struct RetainedDelay {
    sequence: u64,
    caller: u32,
    processor_control: u32,
    stack: u32,
    arguments: [u32; 3],
    call_index: usize,
    began: Instant,
    deadline: Instant,
}

impl RetainedDelay {
    fn pending_receipt(&self) -> NativeDelayReceipt {
        NativeDelayReceipt {
            request_id: self.sequence,
            caller_thread: self.caller,
            processor_control: self.processor_control,
            stack_pointer: self.stack,
            interval_address: self.arguments[2],
            interval_100ns: INTERVAL,
            requested_nanoseconds: DELAY.as_nanos(),
            clock: "std::time::Instant; native relative deadline",
            elapsed_nanoseconds: None,
        }
    }
}

fn unavailable() -> Fault {
    Fault::ServiceUnavailable { target: TARGET }
}

fn guest_word(machine: &Machine, register: usize) -> Result<u32, Fault> {
    let raw = machine.ctx.gpr[register];
    let value = raw as u32;
    if raw != u64::from(value) && raw != value as i32 as i64 as u64 {
        return Err(unavailable());
    }
    Ok(value)
}

fn inputs(machine: &Machine) -> Result<(u32, [u32; 3]), Fault> {
    machine.require_known_gprs((1 << 1) | (0b111 << 3) | (1 << 13))?;
    if !machine.exclusive_single_thread
        || machine.last_pc != Some(CALL_PC)
        || machine.memory.load_u32(GuestAddr(CALL_PC))? != CALL_WORD
        || machine.ctx.gpr[3] != 1
        || machine.ctx.gpr[4] != 0
    {
        return Err(unavailable());
    }
    let stack = guest_word(machine, 1)?;
    let pointer = guest_word(machine, 5)?;
    if !stack.is_multiple_of(16)
        || stack.checked_add(0x50) != Some(pointer)
        || machine.memory.load_u64(GuestAddr(pointer))? != INTERVAL as u64
    {
        return Err(unavailable());
    }
    Ok((stack, [1, 0, pointer]))
}

impl NativeKernel {
    /// Only this original 50 ms idle form is supported. Other targets return None;
    /// a malformed delay faults before publishing a request or service audit.
    pub fn begin_delay_wait(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<DelayWaitRequest>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xboxkrnl.exe" || *ordinal != 90 {
            return Ok(None);
        }
        if target != TARGET {
            return Err(Fault::ServiceUnavailable { target });
        }
        let (stack, arguments) = inputs(machine)?;
        let caller = self.thread_objects.validate_current(machine, target)?;
        if self.alertable_delays.has_pending(caller)
            || self
                .delays
                .active
                .iter()
                .any(|delay| delay.caller == caller)
        {
            return Err(unavailable());
        }
        let sequence = self.delays.next_sequence;
        let next_sequence = sequence.checked_add(1).ok_or_else(unavailable)?;
        self.calls.try_reserve(1).map_err(|_| unavailable())?;
        self.delays
            .active
            .try_reserve(1)
            .map_err(|_| unavailable())?;
        let mut outputs = Vec::new();
        outputs.try_reserve(1).map_err(|_| unavailable())?;
        let began = Instant::now();
        let deadline = began.checked_add(DELAY).ok_or_else(unavailable)?;
        let retained = RetainedDelay {
            sequence,
            caller,
            processor_control: machine.ctx.gpr[13] as u32,
            stack,
            arguments,
            call_index: self.calls.len(),
            began,
            deadline,
        };
        outputs.push(ServiceOutput::NativeDelay {
            receipt: retained.pending_receipt(),
        });
        self.calls.push(ServiceCall {
            library: "xboxkrnl.exe".into(),
            ordinal: 90,
            target,
            arguments: arguments.map(Some).to_vec(),
            result: None,
            completed: false,
            outputs,
        });
        self.delays.active.push(retained);
        self.delays.next_sequence = next_sequence;
        Ok(Some(DelayWaitRequest {
            owner: Arc::clone(&self.delays.owner),
            sequence,
            caller,
            deadline,
        }))
    }

    /// Pending preserves the machine and incomplete audit. Genuine elapsed time
    /// completes once. Process stop must quarantine the request without polling
    /// it into success, and join the original native worker outside the lease.
    pub fn poll_delay_wait(
        &mut self,
        machine: &mut Machine,
        request: &DelayWaitRequest,
    ) -> Result<bool, Fault> {
        self.poll_delay_wait_at(machine, request, Instant::now())
    }

    fn poll_delay_wait_at(
        &mut self,
        machine: &mut Machine,
        request: &DelayWaitRequest,
        now: Instant,
    ) -> Result<bool, Fault> {
        if !Arc::ptr_eq(&self.delays.owner, &request.owner) {
            return Err(unavailable());
        }
        let position = self
            .delays
            .active
            .iter()
            .position(|delay| delay.sequence == request.sequence && delay.caller == request.caller)
            .ok_or_else(unavailable)?;
        let retained = &self.delays.active[position];
        let (stack, arguments) = inputs(machine)?;
        let call = self
            .calls
            .get(retained.call_index)
            .ok_or_else(unavailable)?;
        if stack != retained.stack
            || arguments != retained.arguments
            || machine.ctx.gpr[13] != u64::from(retained.processor_control)
            || self.thread_objects.validate_current(machine, TARGET)? != request.caller
            || request.deadline != retained.deadline
            || call.library != "xboxkrnl.exe"
            || call.ordinal != 90
            || call.target != TARGET
            || call.completed
            || call.result.is_some()
            || call.arguments != arguments.map(Some)
            || call.outputs.len() != 1
            || !matches!(&call.outputs[0], ServiceOutput::NativeDelay { receipt }
                if *receipt == retained.pending_receipt())
        {
            return Err(unavailable());
        }
        let elapsed = now
            .checked_duration_since(retained.began)
            .ok_or_else(unavailable)?;
        if now < retained.deadline {
            return Ok(false);
        }
        let call_index = retained.call_index;
        let mut receipt = retained.pending_receipt();
        receipt.elapsed_nanoseconds = Some(elapsed.as_nanos());
        self.delays.active.remove(position);
        machine.ctx.gpr[3] = 0;
        machine.mark_gprs_known(1 << 3);
        let call = &mut self.calls[call_index];
        call.outputs[0] = ServiceOutput::NativeDelay { receipt };
        call.result = Some(0);
        call.completed = true;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ppc_runtime::{Services, process::ProcessCoordinator};
    use std::{sync::mpsc, thread};

    fn fixture() -> (Machine, NativeKernel) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[1] = 0x7000;
        m.ctx.gpr[13] = 0x6000;
        m.ctx.gpr[3..6].copy_from_slice(&[1, 0, 0x7050]);
        m.last_pc = Some(CALL_PC);
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(0x7000), vec![0; 256]),
                (GuestAddr(CALL_PC), CALL_WORD.to_be_bytes().to_vec()),
            ])
            .unwrap();
        m.memory
            .store_u64(GuestAddr(0x7050), INTERVAL as u64)
            .unwrap();
        k.imports.insert(TARGET, ("xboxkrnl.exe".into(), 90));
        (m, k)
    }

    #[test]
    fn pending_deadline_and_one_use_completion_preserve_unrelated_provenance() {
        let (mut m, mut k) = fixture();
        m.invalidate_gpr(6, 0x1234);
        let request = k.begin_delay_wait(&m, TARGET).unwrap().unwrap();
        let began = k.delays.active[0].began;
        let regs = m.ctx.gpr;
        assert!(!k.poll_delay_wait_at(&mut m, &request, began).unwrap());
        assert!(
            !k.poll_delay_wait_at(
                &mut m,
                &request,
                request.deadline() - Duration::from_nanos(1)
            )
            .unwrap()
        );
        assert_eq!(m.ctx.gpr, regs);
        assert_eq!(m.gpr_unknown_origin(6), Some(0x1234));
        assert!(!k.calls[0].completed);
        assert_eq!(k.calls[0].arguments, vec![Some(1), Some(0), Some(0x7050)]);
        assert!(k.begin_delay_wait(&m, TARGET).is_err());
        assert!(
            k.poll_delay_wait_at(&mut m, &request, request.deadline())
                .unwrap()
        );
        assert_eq!(m.ctx.gpr[3], 0);
        assert!(m.gpr_known(3));
        assert_eq!(m.gpr_unknown_origin(6), Some(0x1234));
        assert!(k.calls[0].completed);
        assert_eq!(k.calls[0].result, Some(0));
        assert!(
            matches!(&k.calls[0].outputs[0],ServiceOutput::NativeDelay{receipt}
            if receipt.elapsed_nanoseconds == Some(50_000_000))
        );
        assert!(k.poll_delay_wait(&mut m, &request).is_err());
    }

    #[test]
    fn malformed_forms_fail_before_request_audit_or_guest_writes() {
        for case in 0..17 {
            let (mut m, mut k) = fixture();
            match case {
                0 => m.last_pc = Some(CALL_PC + 4),
                1 => m.memory.store_u32(GuestAddr(CALL_PC), 0).unwrap(),
                2 => m.invalidate_gpr(13, 0x1234),
                3 => m.invalidate_gpr(1, 0x1234),
                4 => m.invalidate_gpr(3, 0x1234),
                5 => m.invalidate_gpr(4, 0x1234),
                6 => m.invalidate_gpr(5, 0x1234),
                7 => m.ctx.gpr[3] = 0,
                8 => m.ctx.gpr[4] = 1,
                9 => m.memory.store_u64(GuestAddr(0x7050), 500000).unwrap(),
                10 => m
                    .memory
                    .store_u64(GuestAddr(0x7050), (-10000_i64) as u64)
                    .unwrap(),
                11 => m.ctx.gpr[1] += 8,
                12 => m.ctx.gpr[5] += 8,
                13 => m.ctx.gpr[5] |= 1_u64 << 40,
                14 => m.exclusive_single_thread = false,
                15 => m.ctx.gpr[13] = 0x6200,
                _ => m.ctx.gpr[1] = u64::from(!15_u32),
            }
            let regs = m.ctx.gpr;
            let bytes = m.memory.read::<256>(GuestAddr(0x7000), 1).unwrap();
            assert!(k.begin_delay_wait(&m, TARGET).is_err(), "case{case}");
            assert_eq!(m.ctx.gpr, regs);
            assert_eq!(m.memory.read::<256>(GuestAddr(0x7000), 1).unwrap(), bytes);
            assert!(k.calls.is_empty());
            assert!(k.delays.active.is_empty());
            assert_eq!(k.delays.next_sequence, 1);
        }
        let (mut m, mut k) = fixture();
        assert!(k.call(&mut m, TARGET).is_err()); // No synchronous sleep under a RAM lease.
        assert!(!k.calls[0].completed);
    }

    #[test]
    fn foreign_owner_changed_caller_interval_and_audit_cannot_complete() {
        for case in 0..5 {
            let (mut m, mut k) = fixture();
            let request = k.begin_delay_wait(&m, TARGET).unwrap().unwrap();
            match case {
                0 => {
                    let (_, mut other) = fixture();
                    assert!(other.poll_delay_wait(&mut m, &request).is_err());
                }
                1 => {
                    m.ctx.gpr[13] = 0x6200;
                    assert!(k.poll_delay_wait(&mut m, &request).is_err());
                }
                2 => {
                    m.memory.store_u64(GuestAddr(0x7050), 0).unwrap();
                    assert!(k.poll_delay_wait(&mut m, &request).is_err());
                }
                3 => {
                    k.calls[0].arguments[0] = Some(0);
                    assert!(k.poll_delay_wait(&mut m, &request).is_err());
                }
                _ => {
                    k.calls[0].outputs.clear();
                    assert!(k.poll_delay_wait(&mut m, &request).is_err());
                }
            }
            assert_eq!(m.ctx.gpr[3], 1);
            assert!(!k.calls[0].completed);
            assert_eq!(k.delays.active.len(), 1);
        }
    }

    #[test]
    fn actual_host_deadline_releases_ram_and_stop_joins_without_success() {
        for stop in [false, true] {
            let (started, ready) = mpsc::channel();
            let (permit, allowed) = mpsc::channel();
            let (finished, done) = mpsc::channel();
            let worker = thread::spawn(move || {
                let (mut m, k) = fixture(); // Bind kernel on its actual native owner.
                let process = ProcessCoordinator::new(std::mem::take(&mut m.memory), k);
                let result = process.lease(&mut m).unwrap().run(|m, s| {
                    let request = s.kernel_mut()?.begin_delay_wait(m, TARGET)?.unwrap();
                    let observation = process.notification()?;
                    started.send(process.clone()).unwrap();
                    s.with_released(m, || {
                        allowed
                            .recv()
                            .map_err(|_| Fault::NativeProcessUnavailable)?;
                        process.wait_for_notification_until(observation, request.deadline())
                    })?;
                    loop {
                        let observation = process.notification()?;
                        if s.kernel_mut()?.poll_delay_wait(m, &request)? {
                            break;
                        }
                        s.with_released(m, || {
                            process.wait_for_notification_until(observation, request.deadline())
                        })?;
                    }
                    assert_eq!(m.memory.load_u32(GuestAddr(0x7080))?, 73);
                    Ok(())
                });
                finished.send(result).unwrap();
            });
            let process = ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut parent = Machine::default();
            process
                .lease(&mut parent)
                .unwrap()
                .run(|m, _| {
                    m.memory.store_u32(GuestAddr(0x7080), 73)?;
                    Ok(())
                })
                .unwrap();
            process.notify_waiters().unwrap(); // An unrelated wake cannot complete the delay.
            let fault = Fault::UntranslatedCode(0x1234);
            if stop {
                process.stop(fault.clone());
            }
            permit.send(()).unwrap();
            let result = done.recv_timeout(Duration::from_secs(5));
            if result.is_err() {
                process.stop(Fault::NativeProcessUnavailable);
            }
            worker.join().unwrap();
            assert_eq!(result.unwrap(), if stop { Err(fault) } else { Ok(()) });
            process.stop(Fault::NativeProcessUnavailable);
            let (_, kernel) = process.take_stopped_state().unwrap();
            let call = &kernel.calls[0];
            assert_eq!(call.completed, !stop);
            assert_eq!(call.result, if stop { None } else { Some(0) });
            assert!(
                matches!(&call.outputs[0],ServiceOutput::NativeDelay{receipt}
                if if stop {receipt.elapsed_nanoseconds.is_none()} else {receipt.elapsed_nanoseconds.unwrap()>=50_000_000})
            );
        }
    }
}
