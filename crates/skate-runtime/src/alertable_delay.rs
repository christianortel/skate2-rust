//! Source-reached UserMode/alertable 1ms delay. Native observation is outside
//! the process lease; only a revalidated one-use request can publish its status.
use crate::{NativeKernel, ServiceCall, ServiceOutput};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};
const TARGET: u32 = 0x82d07f8c;
const PC: u32 = 0x8233c0d8;
const RETURN: u64 = 0x8233c0dc;
const WORD: u32 = 0x489cbeb5;
const INTERVAL: i64 = -10_000;
const PERIOD: Duration = Duration::from_millis(1);
const PENDING: u8 = 0;
const OBSERVING: u8 = 1;
const OBSERVED: u8 = 2;
const COMPLETED: u8 = 3;
const CANCELLED: u8 = 4;
fn unavailable() -> Fault {
    Fault::ServiceUnavailable { target: TARGET }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeAlertableDelayReceipt {
    pub request_id: u64,
    pub caller_thread: u32,
    pub processor_control: u32,
    pub stack_pointer: u32,
    pub interval_address: u32,
    pub interval_100ns: i64,
    pub requested_nanoseconds: u128,
    pub clock: &'static str,
    pub elapsed_nanoseconds: Option<u128>,
    pub native_wait_result: Option<u32>,
    pub native_wait_calls: Option<u32>,
    pub status: Option<u32>,
}
struct Operation {
    cancelled: AtomicBool,
    phase: AtomicU8,
    thread: ThreadId,
}
pub struct AlertableDelayRequest {
    owner: Arc<()>,
    operation: Arc<Operation>,
    sequence: u64,
    caller: u32,
    deadline: Instant,
}
pub struct AlertableDelayObservation {
    operation: Arc<Operation>,
    outcome: Option<native_platform::delay::AlertableWaitOutcome>,
    returned: Instant,
    error: Option<std::io::Error>,
}
impl AlertableDelayObservation {
    pub fn native_error(&self) -> Option<i32> {
        self.error.as_ref().and_then(std::io::Error::raw_os_error)
    }
    pub fn native_wait_result(&self) -> Option<u32> {
        self.outcome.map(|o| o.native_result)
    }
}
impl AlertableDelayRequest {
    pub fn cancel(&self) {
        let mut phase = self.operation.phase.load(Ordering::Acquire);
        loop {
            if matches!(phase, COMPLETED | CANCELLED) {
                return;
            }
            match self.operation.phase.compare_exchange_weak(
                phase,
                CANCELLED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.operation.cancelled.store(true, Ordering::Release);
                    return;
                }
                Err(current) => phase = current,
            }
        }
    }
    /// Call only after releasing the process/RAM lease, on its original native
    /// title thread. The observation owns no Machine or guest references.
    pub fn observe(&self) -> Result<AlertableDelayObservation, Fault> {
        let error = if self.operation.thread != thread::current().id()
            || self.operation.cancelled.load(Ordering::Acquire)
            || self
                .operation
                .phase
                .compare_exchange(PENDING, OBSERVING, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            Some(std::io::Error::other(
                "foreign, cancelled or consumed alertable delay",
            ))
        } else {
            None
        };
        let result = if let Some(error) = error {
            Err(error)
        } else {
            native_platform::delay::wait_current_alertable_until(
                self.deadline,
                &self.operation.cancelled,
            )
        };
        let returned = Instant::now();
        let (outcome, error) = match result {
            Ok(outcome) => (Some(outcome), None),
            Err(error) => (None, Some(error)),
        };
        if outcome.is_some() {
            let _ = self.operation.phase.compare_exchange(
                OBSERVING,
                OBSERVED,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        Ok(AlertableDelayObservation {
            operation: Arc::clone(&self.operation),
            outcome,
            returned,
            error,
        })
    }
}
impl Drop for AlertableDelayRequest {
    fn drop(&mut self) {
        if self.operation.phase.load(Ordering::Acquire) != COMPLETED {
            self.cancel();
        }
    }
}
pub(super) struct NativeAlertableDelays {
    owner: Arc<()>,
    next: u64,
    active: Vec<Retained>,
}
impl Default for NativeAlertableDelays {
    fn default() -> Self {
        Self {
            owner: Arc::new(()),
            next: 1,
            active: Vec::new(),
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
struct Source {
    stack: u32,
    pcr: u32,
    arguments: [u32; 3],
    defined_frame: [u64; 4],
}
struct Retained {
    sequence: u64,
    caller: u32,
    source: Source,
    operation: Arc<Operation>,
    began: Instant,
    deadline: Instant,
    call_index: usize,
}
impl NativeAlertableDelays {
    pub(super) fn has_pending(&self, caller: u32) -> bool {
        self.active.iter().any(|r| r.caller == caller)
    }
}
impl Retained {
    fn receipt(&self) -> NativeAlertableDelayReceipt {
        NativeAlertableDelayReceipt {
            request_id: self.sequence,
            caller_thread: self.caller,
            processor_control: self.source.pcr,
            stack_pointer: self.source.stack,
            interval_address: self.source.arguments[2],
            interval_100ns: INTERVAL,
            requested_nanoseconds: PERIOD.as_nanos(),
            clock: "Windows SleepEx(TRUE); std::time::Instant relative deadline",
            elapsed_nanoseconds: None,
            native_wait_result: None,
            native_wait_calls: None,
            status: None,
        }
    }
}
impl NativeKernel {
    fn alertable_delay_source(&self, m: &Machine) -> Result<(u32, Source), Fault> {
        m.require_known_gprs((1 << 1) | (0b111 << 3) | (1 << 13))?;
        if !m.exclusive_single_thread
            || m.last_pc != Some(PC)
            || m.ctx.lr != RETURN
            || m.ctx.gpr[3] != 1
            || m.ctx.gpr[4] != 1
            || m.memory.load_u32(GuestAddr(PC))? != WORD
        {
            return Err(unavailable());
        }
        let stack = u32::try_from(m.ctx.gpr[1]).map_err(|_| unavailable())?;
        let pcr = u32::try_from(m.ctx.gpr[13]).map_err(|_| unavailable())?;
        let pointer = stack.checked_add(80).ok_or_else(unavailable)?;
        if m.ctx.gpr[5] != u64::from(pointer)
            || m.memory.load_u64(GuestAddr(pointer))? != INTERVAL as u64
        {
            return Err(unavailable());
        }
        let caller = self.thread_objects.validate_current(m, TARGET)?;
        self.validate_owned_title_frame(m, caller, stack, 112, TARGET)?;
        let defined_frame = [
            u64::from(m.memory.load_u32(GuestAddr(stack))?),
            m.memory.load_u64(GuestAddr(stack + 88))?,
            m.memory.load_u64(GuestAddr(stack + 96))?,
            u64::from(m.memory.load_u32(GuestAddr(stack + 104))?),
        ];
        Ok((
            caller,
            Source {
                stack,
                pcr,
                arguments: [1, 1, pointer],
                defined_frame,
            },
        ))
    }
    pub fn begin_alertable_delay_wait(
        &mut self,
        m: &Machine,
        target: u32,
    ) -> Result<Option<AlertableDelayRequest>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xboxkrnl.exe" || *ordinal != 90 {
            return Ok(None);
        }
        if target != TARGET {
            return Err(unavailable());
        }
        m.require_known_gprs(1 << 4)?;
        // Delegate unchanged nonalertable forms to the existing deadline path.
        if m.ctx.gpr[4] == 0 {
            return Ok(None);
        }
        let (caller, source) = self.alertable_delay_source(m)?;
        if self.alertable_delays.has_pending(caller) || self.delays.has_pending(caller) {
            return Err(unavailable());
        }
        let sequence = self.alertable_delays.next;
        let next = sequence.checked_add(1).ok_or_else(unavailable)?;
        self.calls.try_reserve(1).map_err(|_| unavailable())?;
        self.alertable_delays
            .active
            .try_reserve(1)
            .map_err(|_| unavailable())?;
        let mut outputs = Vec::new();
        outputs.try_reserve(1).map_err(|_| unavailable())?;
        let began = Instant::now();
        let deadline = began.checked_add(PERIOD).ok_or_else(unavailable)?;
        let operation = Arc::new(Operation {
            cancelled: AtomicBool::new(false),
            phase: AtomicU8::new(PENDING),
            thread: thread::current().id(),
        });
        let retained = Retained {
            sequence,
            caller,
            source,
            operation: Arc::clone(&operation),
            began,
            deadline,
            call_index: self.calls.len(),
        };
        outputs.push(ServiceOutput::NativeAlertableDelay {
            receipt: retained.receipt(),
        });
        self.calls.push(ServiceCall {
            library: "xboxkrnl.exe".into(),
            ordinal: 90,
            target,
            arguments: retained.source.arguments.map(Some).to_vec(),
            result: None,
            completed: false,
            outputs,
        });
        self.alertable_delays.active.push(retained);
        self.alertable_delays.next = next;
        Ok(Some(AlertableDelayRequest {
            owner: Arc::clone(&self.alertable_delays.owner),
            operation,
            sequence,
            caller,
            deadline,
        }))
    }
    pub fn complete_alertable_delay_wait(
        &mut self,
        m: &mut Machine,
        request: &AlertableDelayRequest,
        observation: AlertableDelayObservation,
    ) -> Result<(), Fault> {
        if !Arc::ptr_eq(&self.alertable_delays.owner, &request.owner)
            || !Arc::ptr_eq(&request.operation, &observation.operation)
            || request.operation.cancelled.load(Ordering::Acquire)
            || request.operation.thread != thread::current().id()
            || request.operation.phase.load(Ordering::Acquire) != OBSERVED
            || observation.error.is_some()
        {
            return Err(unavailable());
        }
        let position = self
            .alertable_delays
            .active
            .iter()
            .position(|r| {
                r.sequence == request.sequence
                    && r.caller == request.caller
                    && Arc::ptr_eq(&r.operation, &request.operation)
            })
            .ok_or_else(unavailable)?;
        let retained = &self.alertable_delays.active[position];
        let (caller, source) = self.alertable_delay_source(m)?;
        let call = self
            .calls
            .get(retained.call_index)
            .ok_or_else(unavailable)?;
        if caller != retained.caller
            || source != retained.source
            || request.deadline != retained.deadline
            || call.library != "xboxkrnl.exe"
            || call.ordinal != 90
            || call.target != TARGET
            || call.completed
            || call.result.is_some()
            || call.arguments != source.arguments.map(Some)
            || call.outputs.len() != 1
            || !matches!(&call.outputs[0],ServiceOutput::NativeAlertableDelay{receipt} if *receipt==retained.receipt())
        {
            return Err(unavailable());
        }
        let outcome = observation.outcome.ok_or_else(unavailable)?;
        let status = match outcome.native_result {
            0 if observation.returned >= retained.deadline => 0,
            0xc0 => 0xc0,
            _ => return Err(unavailable()),
        };
        let elapsed = observation
            .returned
            .checked_duration_since(retained.began)
            .ok_or_else(unavailable)?;
        let mut receipt = retained.receipt();
        receipt.elapsed_nanoseconds = Some(elapsed.as_nanos());
        receipt.native_wait_result = Some(outcome.native_result);
        receipt.native_wait_calls = Some(outcome.native_calls);
        receipt.status = Some(status);
        let index = retained.call_index;
        request
            .operation
            .phase
            .compare_exchange(OBSERVED, COMPLETED, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| unavailable())?;
        if request.operation.cancelled.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        self.alertable_delays.active.remove(position);
        m.ctx.gpr[3] = u64::from(status);
        m.mark_gprs_known(1 << 3);
        self.calls[index].outputs[0] = ServiceOutput::NativeAlertableDelay { receipt };
        self.calls[index].result = Some(u64::from(status));
        self.calls[index].completed = true;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use ppc_runtime::process::ProcessCoordinator;
    use std::sync::mpsc;
    fn fixture() -> (Machine, NativeKernel) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[1] = 0x7000;
        m.ctx.gpr[13] = 0x6000;
        m.ctx.gpr[3..6].copy_from_slice(&[1, 1, 0x7050]);
        m.ctx.lr = RETURN;
        m.last_pc = Some(PC);
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(0x7000), vec![0; 256]),
                (GuestAddr(PC), WORD.to_be_bytes().to_vec()),
            ])
            .unwrap();
        m.memory.store_u32(GuestAddr(0x7000), 0x7070).unwrap();
        m.memory
            .store_u64(GuestAddr(0x7050), INTERVAL as u64)
            .unwrap();
        k.virtual_memory =
            crate::virtual_memory::NativeVirtualMemory::for_title(0x82000000, 4096, 0x7000, 256);
        k.imports.insert(TARGET, ("xboxkrnl.exe".into(), 90));
        (m, k)
    }
    #[test]
    fn real_alertable_timeout_releases_ram_and_process_stop_never_publishes_success() {
        for stop in [false, true] {
            let (ready, started) = mpsc::channel();
            let (permit, allowed) = mpsc::channel();
            let child = thread::spawn(move || {
                let (mut m, k) = fixture();
                let process = ProcessCoordinator::new(std::mem::take(&mut m.memory), k);
                let result = process.lease(&mut m).unwrap().run(|m, s| {
                    let request = s
                        .kernel_mut()?
                        .begin_alertable_delay_wait(m, TARGET)?
                        .unwrap();
                    let observation = s.with_released(m, || {
                        ready.send(process.clone()).unwrap();
                        allowed.recv().unwrap();
                        request.observe()
                    })?;
                    s.kernel_mut()?
                        .complete_alertable_delay_wait(m, &request, observation)?;
                    assert_eq!(m.ctx.gpr[3], 0);
                    assert_eq!(m.memory.load_u32(GuestAddr(0x7080))?, 73);
                    Ok(())
                });
                (process, result)
            });
            let process = started.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut other = Machine::default();
            process
                .lease(&mut other)
                .unwrap()
                .run(|m, _| m.memory.store_u32(GuestAddr(0x7080), 73))
                .unwrap();
            let fault = Fault::UntranslatedCode(0x1234);
            if stop {
                process.stop(fault.clone());
            }
            permit.send(()).unwrap();
            let (process, result) = child.join().unwrap();
            assert_eq!(result, if stop { Err(fault) } else { Ok(()) });
            process.stop(Fault::NativeProcessUnavailable);
            let (_, k) = process.take_stopped_state().unwrap();
            assert_eq!(k.calls[0].completed, !stop);
            assert_eq!(k.calls[0].result, if stop { None } else { Some(0) });
            if stop {
                assert!(
                    k.alertable_delays.active[0]
                        .operation
                        .cancelled
                        .load(Ordering::Acquire)
                );
            } else {
                assert!(
                    matches!(&k.calls[0].outputs[0],ServiceOutput::NativeAlertableDelay{receipt} if receipt.native_wait_result==Some(0)&&receipt.elapsed_nanoseconds.unwrap()>=1_000_000)
                );
            }
        }
    }
    #[test]
    fn malformed_source_owned_frame_foreign_cancel_and_stale_completion_are_atomic() {
        for case in 0..9 {
            let (mut m, mut k) = fixture();
            match case {
                0 => m.ctx.lr += 4,
                1 => m.ctx.gpr[4] = 2,
                2 => m.ctx.gpr[3] = 0,
                3 => m.invalidate_gpr(4, 0x1234),
                4 => m
                    .memory
                    .store_u64(GuestAddr(0x7050), (-500000_i64) as u64)
                    .unwrap(),
                5 => m.ctx.gpr[5] += 8,
                6 => m.memory.store_u32(GuestAddr(0x7000), 0).unwrap(),
                7 => k.virtual_memory = crate::virtual_memory::NativeVirtualMemory::default(),
                _ => m.last_pc = Some(PC + 4),
            }
            let before = m.ctx.gpr;
            assert!(k.begin_alertable_delay_wait(&m, TARGET).is_err());
            assert_eq!(m.ctx.gpr, before);
            assert!(k.calls.is_empty());
        }
        for case in 0..5 {
            let (mut m, mut k) = fixture();
            let request = k.begin_alertable_delay_wait(&m, TARGET).unwrap().unwrap();
            let observation = request.observe().unwrap();
            let before = m.ctx.gpr;
            match case {
                0 => request.cancel(),
                1 => m.memory.store_u64(GuestAddr(0x7050), 0).unwrap(),
                2 => m.memory.store_u32(GuestAddr(0x7068), 1).unwrap(),
                3 => k.calls[0].arguments[0] = Some(0),
                _ => {
                    let (_, mut other) = fixture();
                    assert!(
                        other
                            .complete_alertable_delay_wait(&mut m, &request, observation)
                            .is_err()
                    );
                    assert_eq!(m.ctx.gpr, before);
                    assert!(!k.calls[0].completed);
                    continue;
                }
            }
            assert!(
                k.complete_alertable_delay_wait(&mut m, &request, observation)
                    .is_err()
            );
            assert_eq!(m.ctx.gpr, before);
            assert!(!k.calls[0].completed);
            assert_eq!(k.calls[0].result, None);
        }
        let (mut m, mut k) = fixture();
        m.ctx.gpr[4] = 0;
        m.memory
            .store_u64(GuestAddr(0x7050), (-500000_i64) as u64)
            .unwrap();
        assert!(k.begin_alertable_delay_wait(&m, TARGET).unwrap().is_none());
        let old = k.begin_delay_wait(&m, TARGET).unwrap().unwrap();
        assert!(!k.poll_delay_wait(&mut m, &old).unwrap());
    }
}
