//! Native FIFO contention for the established 28-byte title critical section.
//! Only LockCount, RecursionCount and OwningThread change. Its dispatcher
//! event/list bytes are preserved; a process notification supplies no ownership.
use crate::{NativeKernel, ServiceCall, ServiceOutput, synchronization};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CriticalSectionReceipt {
    pub backend: &'static str,
    pub section: u32,
    pub caller_thread: u32,
    pub processor_control: u32,
    pub ticket: Option<u64>,
    pub phase: &'static str,
    pub lock_count_before: i32,
    pub lock_count_after: i32,
    pub recursion_before: u32,
    pub recursion_after: u32,
    pub owner_before: u32,
    pub owner_after: u32,
    pub queued_after: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct CriticalSectionQueueSnapshot {
    pub section: u32,
    pub lock_count: i32,
    pub recursion: u32,
    pub owner: u32,
    pub waiting_threads: Vec<u32>,
    pub tickets: Vec<u64>,
    pub cancellation_pending: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct CriticalSectionsSnapshot {
    pub policy: &'static str,
    pub next_ticket: u64,
    pub queues: Vec<CriticalSectionQueueSnapshot>,
}

pub enum CriticalSectionStep {
    Completed,
    Wait(CriticalSectionWaitRequest),
}

/// Carries values and an opaque kernel/ticket identity, never borrowed RAM.
/// Drop only requests cancellation. A subsequent owned service or explicit
/// retirement updates the counter; drop cannot access released title memory.
pub struct CriticalSectionWaitRequest {
    identity: Arc<()>,
    ticket: u64,
    section: u32,
    context: Context,
    target: u32,
    call_index: usize,
    retained: Arc<AtomicBool>,
}
impl Drop for CriticalSectionWaitRequest {
    fn drop(&mut self) {
        self.retained.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Context {
    thread: u32,
    pcr: u64,
    argument: u64,
    stack: u64,
    pc: Option<u32>,
    lr: u64,
}
struct Waiter {
    ticket: u64,
    context: Context,
    target: u32,
    call_index: usize,
    retained: Arc<AtomicBool>,
    audit_receipt: CriticalSectionReceipt,
}
struct Section {
    address: u32,
    expected: [u8; 28],
    queue: Vec<Waiter>,
}
pub(crate) struct NativeCriticalSections {
    identity: Arc<()>,
    next_ticket: u64,
    sections: Vec<Section>,
}
impl Default for NativeCriticalSections {
    fn default() -> Self {
        Self {
            identity: Arc::new(()),
            next_ticket: 1,
            sections: Vec::new(),
        }
    }
}
fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}
fn canonical(value: u64, target: u32) -> Result<u32, Fault> {
    let low = value as u32;
    if value == u64::from(low) || value == low as i32 as i64 as u64 {
        Ok(low)
    } else {
        Err(unavailable(target))
    }
}
fn fields(bytes: &[u8; 28]) -> (i32, u32, u32) {
    (
        synchronization::word(bytes, 16) as i32,
        synchronization::word(bytes, 20),
        synchronization::word(bytes, 24),
    )
}
fn changed(mut bytes: [u8; 28], lock: i32, recursion: u32, owner: u32) -> [u8; 28] {
    bytes[16..20].copy_from_slice(&lock.to_be_bytes());
    bytes[20..24].copy_from_slice(&recursion.to_be_bytes());
    bytes[24..28].copy_from_slice(&owner.to_be_bytes());
    bytes
}
fn receipt(
    address: u32,
    context: Context,
    ticket: Option<u64>,
    phase: &'static str,
    before: &[u8; 28],
    after: &[u8; 28],
    queued: usize,
) -> CriticalSectionReceipt {
    let (lb, rb, ob) = fields(before);
    let (la, ra, oa) = fields(after);
    CriticalSectionReceipt {
        backend: "RustNativeCriticalSectionFIFOv1; registered native threads and exclusive process RAM; no synthetic dispatcher signal",
        section: address,
        caller_thread: context.thread,
        processor_control: context.pcr as u32,
        ticket,
        phase,
        lock_count_before: lb,
        lock_count_after: la,
        recursion_before: rb,
        recursion_after: ra,
        owner_before: ob,
        owner_after: oa,
        queued_after: queued,
    }
}

impl NativeKernel {
    pub fn critical_sections_snapshot(&self) -> CriticalSectionsSnapshot {
        CriticalSectionsSnapshot {
            policy: "FIFO retained native wait tickets; LockCount=recursion-1+queued; free handoff LockCount=queued-1; notifications never grant ownership",
            next_ticket: self.critical_sections.next_ticket,
            queues: self
                .critical_sections
                .sections
                .iter()
                .map(|s| {
                    let (lock, recursion, owner) = fields(&s.expected);
                    CriticalSectionQueueSnapshot {
                        section: s.address,
                        lock_count: lock,
                        recursion,
                        owner,
                        waiting_threads: s.queue.iter().map(|q| q.context.thread).collect(),
                        tickets: s.queue.iter().map(|q| q.ticket).collect(),
                        cancellation_pending: s
                            .queue
                            .iter()
                            .filter(|q| !q.retained.load(Ordering::Acquire))
                            .count(),
                    }
                })
                .collect(),
        }
    }
    fn critical_context(&self, machine: &Machine, target: u32) -> Result<Context, Fault> {
        if !machine.exclusive_single_thread {
            return Err(unavailable(target));
        }
        machine.require_known_gprs((1 << 1) | (1 << 3) | (1 << 13))?;
        let thread = self.thread_objects.validate_current(machine, target)?;
        let argument = canonical(machine.ctx.gpr[3], target)?;
        canonical(machine.ctx.gpr[13], target)?;
        if argument == 0 || !argument.is_multiple_of(4) {
            return Err(unavailable(target));
        }
        machine.memory.validate_range(GuestAddr(argument), 28, 4)?;
        Ok(Context {
            thread,
            pcr: machine.ctx.gpr[13],
            argument: machine.ctx.gpr[3],
            stack: machine.ctx.gpr[1],
            pc: machine.last_pc,
            lr: machine.ctx.lr,
        })
    }
    fn checked_section(
        &self,
        machine: &Machine,
        address: u32,
        target: u32,
    ) -> Result<([u8; 28], Option<usize>), Fault> {
        let bytes = synchronization::section(machine, address, target)?;
        let index = self
            .critical_sections
            .sections
            .iter()
            .position(|s| s.address == address);
        let queued = index.map_or(0, |i| self.critical_sections.sections[i].queue.len());
        if index.is_some_and(|i| self.critical_sections.sections[i].expected != bytes) {
            return Err(unavailable(target));
        }
        let (lock, recursion, owner) = fields(&bytes);
        let expected = i64::from(recursion) - 1 + queued as i64;
        if expected != i64::from(lock)
            || recursion > i32::MAX as u32
            || (owner == 0) != (recursion == 0)
            || (owner == 0 && queued == 0 && lock != -1)
        {
            return Err(unavailable(target));
        }
        if owner != 0 {
            let known = self.thread_objects.snapshot();
            if owner != known.address && !known.children.iter().any(|x| x.address == owner) {
                return Err(unavailable(target));
            }
        }
        Ok((bytes, index))
    }
    fn check_critical_audit(&self, waiter: &Waiter, address: u32) -> Result<(), Fault> {
        let call = self
            .calls
            .get(waiter.call_index)
            .ok_or_else(|| unavailable(waiter.target))?;
        if call.library != "xboxkrnl.exe"
            || call.ordinal != 293
            || call.target != waiter.target
            || call.arguments != [Some(address)]
            || call.completed
            || call.result.is_some()
            || !matches!(call.outputs.as_slice(),[ServiceOutput::NativeCriticalSection {receipt}] if receipt==&waiter.audit_receipt)
        {
            return Err(unavailable(waiter.target));
        }
        Ok(())
    }
    /// Retire dropped requests under owned RAM, including after native process
    /// stop/join. This withdraws waiting counts and never completes an ENTER.
    pub fn retire_cancelled_critical_waits(
        &mut self,
        machine: &mut Machine,
    ) -> Result<usize, Fault> {
        self.retire_cancelled_critical_at(machine, None)
    }
    fn retire_cancelled_critical_at(
        &mut self,
        machine: &mut Machine,
        only: Option<u32>,
    ) -> Result<usize, Fault> {
        self.thread_objects.validate_current(machine, 0)?;
        let mut total = 0;
        let mut i = 0;
        while i < self.critical_sections.sections.len() {
            let address = self.critical_sections.sections[i].address;
            if only.is_some_and(|a| a != address) {
                i += 1;
                continue;
            }
            let (before, _) = self.checked_section(machine, address, 0)?;
            // Drop may run on another actual host while this lease is held.
            // Snapshot IDs once: a later cancellation belongs to the next
            // transaction, never to a differently sized counter decrement.
            let cancelled_ids: Vec<_> = self.critical_sections.sections[i]
                .queue
                .iter()
                .filter(|q| !q.retained.load(Ordering::Acquire))
                .map(|q| q.ticket)
                .collect();
            let cancelled = cancelled_ids.len();
            if cancelled == 0 {
                i += 1;
                continue;
            }
            for q in &self.critical_sections.sections[i].queue {
                self.check_critical_audit(q, address)?;
            }
            let (lock, recursion, owner) = fields(&before);
            let remaining = self.critical_sections.sections[i].queue.len() - cancelled;
            let after = changed(
                before,
                lock.checked_sub(cancelled as i32)
                    .ok_or_else(|| unavailable(0))?,
                recursion,
                owner,
            );
            let next = if owner == 0 && remaining != 0 {
                Some(
                    self.wait_notification_generation
                        .checked_add(1)
                        .ok_or_else(|| unavailable(0))?,
                )
            } else {
                None
            };
            machine.memory.write(GuestAddr(address), after, 4)?;
            let section = &mut self.critical_sections.sections[i];
            section.queue.retain(|q| {
                if !cancelled_ids.contains(&q.ticket) {
                    return true;
                }
                self.calls[q.call_index].outputs[0] = ServiceOutput::NativeCriticalSection {
                    receipt: receipt(
                        address,
                        q.context,
                        Some(q.ticket),
                        "Cancelled",
                        &before,
                        &after,
                        remaining,
                    ),
                };
                false
            });
            section.expected = after;
            if let Some(next) = next {
                self.wait_notification_generation = next;
            }
            total += cancelled;
            if section.queue.is_empty() {
                self.critical_sections.sections.remove(i);
            } else {
                i += 1;
            }
        }
        Ok(total)
    }
    /// Intercept both void APIs before generic dispatch. Wait means ownership
    /// has NOT been granted; release the process lease and poll its real state.
    pub fn begin_critical_section(
        &mut self,
        machine: &mut Machine,
        target: u32,
    ) -> Result<Option<CriticalSectionStep>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xboxkrnl.exe" || !matches!(ordinal, 293 | 304) {
            return Ok(None);
        }
        let ordinal = *ordinal;
        let context = self.critical_context(machine, target)?;
        self.retire_cancelled_critical_at(machine, Some(context.argument as u32))?;
        self.checked_section(machine, context.argument as u32, target)?;
        self.calls.try_reserve(1).map_err(|_| unavailable(target))?;
        let mut outputs = Vec::new();
        outputs.try_reserve(1).map_err(|_| unavailable(target))?;
        let call_index = self.calls.len();
        self.calls.push(ServiceCall {
            library: "xboxkrnl.exe".into(),
            ordinal,
            target,
            arguments: vec![Some(context.argument as u32)],
            result: None,
            completed: false,
            outputs,
        });
        Ok(Some(self.critical_section_recorded(
            machine, target, ordinal, call_index, true,
        )?))
    }
    pub(crate) fn critical_section_recorded(
        &mut self,
        machine: &mut Machine,
        target: u32,
        ordinal: u16,
        call_index: usize,
        allow_wait: bool,
    ) -> Result<CriticalSectionStep, Fault> {
        let context = self.critical_context(machine, target)?;
        let address = context.argument as u32;
        let (before, index) = self.checked_section(machine, address, target)?;
        let (lock, recursion, owner) = fields(&before);
        self.calls[call_index]
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let queued = index.map_or(0, |i| self.critical_sections.sections[i].queue.len());
        if self
            .critical_sections
            .sections
            .iter()
            .any(|s| s.queue.iter().any(|q| q.context.thread == context.thread))
        {
            return Err(unavailable(target));
        }
        if ordinal == 293 && owner != context.thread && (owner != 0 || queued != 0) {
            if !allow_wait {
                return Err(unavailable(target));
            }
            let next_ticket = self
                .critical_sections
                .next_ticket
                .checked_add(1)
                .ok_or_else(|| unavailable(target))?;
            let ticket = self.critical_sections.next_ticket;
            let mut fresh = Vec::new();
            if let Some(i) = index {
                self.critical_sections.sections[i]
                    .queue
                    .try_reserve(1)
                    .map_err(|_| unavailable(target))?;
            } else {
                self.critical_sections
                    .sections
                    .try_reserve(1)
                    .map_err(|_| unavailable(target))?;
                fresh.try_reserve(1).map_err(|_| unavailable(target))?;
            }
            let retained = Arc::new(AtomicBool::new(true));
            let after = changed(
                before,
                lock.checked_add(1).ok_or_else(|| unavailable(target))?,
                recursion,
                owner,
            );
            let audit_receipt = receipt(
                address,
                context,
                Some(ticket),
                "Waiting",
                &before,
                &after,
                queued + 1,
            );
            let waiter = Waiter {
                ticket,
                context,
                target,
                call_index,
                retained: Arc::clone(&retained),
                audit_receipt: audit_receipt.clone(),
            };
            machine.memory.write(GuestAddr(address), after, 4)?;
            if let Some(i) = index {
                let s = &mut self.critical_sections.sections[i];
                s.queue.push(waiter);
                s.expected = after;
            } else {
                fresh.push(waiter);
                self.critical_sections.sections.push(Section {
                    address,
                    expected: after,
                    queue: fresh,
                });
            }
            self.critical_sections.next_ticket = next_ticket;
            self.calls[call_index]
                .outputs
                .push(ServiceOutput::NativeCriticalSection {
                    receipt: audit_receipt,
                });
            return Ok(CriticalSectionStep::Wait(CriticalSectionWaitRequest {
                identity: Arc::clone(&self.critical_sections.identity),
                ticket,
                section: address,
                context,
                target,
                call_index,
                retained,
            }));
        }
        let (after, phase) = if ordinal == 293 {
            if owner == 0 && recursion == 0 && queued == 0 {
                (changed(before, 0, 1, context.thread), "Acquired")
            } else if owner == context.thread && recursion > 0 {
                let next = recursion
                    .checked_add(1)
                    .filter(|x| *x <= i32::MAX as u32)
                    .ok_or_else(|| unavailable(target))?;
                (
                    changed(
                        before,
                        lock.checked_add(1).ok_or_else(|| unavailable(target))?,
                        next,
                        owner,
                    ),
                    "RecursiveEnter",
                )
            } else {
                return Err(unavailable(target));
            }
        } else {
            if owner != context.thread || recursion == 0 {
                return Err(unavailable(target));
            }
            let next = recursion - 1;
            (
                changed(
                    before,
                    lock.checked_sub(1).ok_or_else(|| unavailable(target))?,
                    next,
                    if next == 0 { 0 } else { owner },
                ),
                "Leave",
            )
        };
        let next_generation = if ordinal == 304 && fields(&after).2 == 0 && queued != 0 {
            Some(
                self.wait_notification_generation
                    .checked_add(1)
                    .ok_or_else(|| unavailable(target))?,
            )
        } else {
            None
        };
        machine.memory.write(GuestAddr(address), after, 4)?;
        if let Some(i) = index {
            self.critical_sections.sections[i].expected = after;
        }
        if let Some(next) = next_generation {
            self.wait_notification_generation = next;
        }
        let call = &mut self.calls[call_index];
        call.outputs.push(ServiceOutput::NativeCriticalSection {
            receipt: receipt(address, context, None, phase, &before, &after, queued),
        });
        call.completed = true;
        Ok(CriticalSectionStep::Completed)
    }
    /// Spurious notifications and a non-head waiter produce false without any
    /// register/memory/audit completion. Only a released owner plus FIFO head wins.
    pub fn poll_critical_section_wait(
        &mut self,
        machine: &mut Machine,
        request: &CriticalSectionWaitRequest,
    ) -> Result<bool, Fault> {
        if !Arc::ptr_eq(&request.identity, &self.critical_sections.identity)
            || !request.retained.load(Ordering::Acquire)
            || self.critical_context(machine, request.target)? != request.context
        {
            return Err(unavailable(request.target));
        }
        self.retire_cancelled_critical_at(machine, Some(request.section))?;
        let (before, index) = self.checked_section(machine, request.section, request.target)?;
        let index = index.ok_or_else(|| unavailable(request.target))?;
        let section = &self.critical_sections.sections[index];
        let position = section
            .queue
            .iter()
            .position(|q| {
                q.ticket == request.ticket
                    && q.call_index == request.call_index
                    && Arc::ptr_eq(&q.retained, &request.retained)
            })
            .ok_or_else(|| unavailable(request.target))?;
        self.check_critical_audit(&section.queue[position], request.section)?;
        if fields(&before).2 != 0 || position != 0 {
            return Ok(false);
        }
        let queued = section.queue.len() - 1;
        let after = changed(before, fields(&before).0, 1, request.context.thread);
        machine.memory.write(GuestAddr(request.section), after, 4)?;
        let section = &mut self.critical_sections.sections[index];
        section.queue.remove(0);
        section.expected = after;
        if section.queue.is_empty() {
            self.critical_sections.sections.remove(index);
        }
        request.retained.store(false, Ordering::Release);
        let call = &mut self.calls[request.call_index];
        call.completed = true;
        call.outputs[0] = ServiceOutput::NativeCriticalSection {
            receipt: receipt(
                request.section,
                request.context,
                Some(request.ticket),
                "AcquiredAfterWait",
                &before,
                &after,
                queued,
            ),
        };
        Ok(true)
    }
    /// Withdraw only this kernel's current native caller's still-pending ticket.
    /// Context may already have faulted; no changed PC/argument is used to write.
    pub fn cancel_critical_section_wait(
        &mut self,
        machine: &mut Machine,
        request: &CriticalSectionWaitRequest,
    ) -> Result<(), Fault> {
        if !machine.exclusive_single_thread
            || !Arc::ptr_eq(&request.identity, &self.critical_sections.identity)
            || !request.retained.load(Ordering::Acquire)
            || self
                .thread_objects
                .validate_current(machine, request.target)?
                != request.context.thread
            || machine.ctx.gpr[13] != request.context.pcr
        {
            return Err(unavailable(request.target));
        }
        let (_, index) = self.checked_section(machine, request.section, request.target)?;
        let section =
            &self.critical_sections.sections[index.ok_or_else(|| unavailable(request.target))?];
        let waiter = section
            .queue
            .iter()
            .find(|q| {
                q.ticket == request.ticket
                    && q.call_index == request.call_index
                    && Arc::ptr_eq(&q.retained, &request.retained)
            })
            .ok_or_else(|| unavailable(request.target))?;
        self.check_critical_audit(waiter, request.section)?;
        request.retained.store(false, Ordering::Release);
        let result = self.retire_cancelled_critical_at(machine, Some(request.section));
        if result.is_err() {
            request.retained.store(true, Ordering::Release);
        }
        result.map(|_| ())
    }
    pub(crate) fn has_critical_waiters(&self, address: u32) -> bool {
        self.critical_sections
            .sections
            .iter()
            .any(|s| s.address == address)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::host_thread::{HostThread, HostThreadExit};
    use ppc_runtime::{
        Services,
        process::{ProcessCoordinator, ProcessServices},
    };
    use std::{sync::mpsc, time::Duration};
    const CS: u32 = 0x9000;
    const ENTER: u32 = 0x2100;
    const LEAVE: u32 = 0x2110;
    fn fixture(recursion: usize) -> (Machine, NativeKernel) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x6000;
        m.ctx.gpr[3] = u64::from(CS);
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(CS), vec![0x5a; 28]),
            ])
            .unwrap();
        for (target, ordinal) in [(ENTER, 293), (LEAVE, 304)] {
            k.imports.insert(target, ("xboxkrnl.exe".into(), ordinal));
        }
        synchronization::initialize_critical_section(&mut m, CS).unwrap();
        for _ in 0..recursion {
            assert!(matches!(
                k.begin_critical_section(&mut m, ENTER).unwrap(),
                Some(CriticalSectionStep::Completed)
            ));
        }
        (m, k)
    }
    fn route(
        s: &mut ProcessServices<NativeKernel>,
        m: &mut Machine,
        target: u32,
    ) -> Result<(), Fault> {
        let before = s.kernel_mut()?.wait_notification_generation();
        let step = s.kernel_mut()?.begin_critical_section(m, target)?;
        match step {
            Some(CriticalSectionStep::Completed) => {}
            Some(CriticalSectionStep::Wait(request)) => wait(s, m, &request)?,
            None => s.kernel_mut()?.call(m, target)?,
        }
        if s.kernel_mut()?.wait_notification_generation() != before {
            s.coordinator().notify_waiters()?;
        }
        Ok(())
    }
    fn wait(
        s: &mut ProcessServices<NativeKernel>,
        m: &mut Machine,
        request: &CriticalSectionWaitRequest,
    ) -> Result<(), Fault> {
        let process = s.coordinator();
        loop {
            let observed = process.notification()?;
            if s.kernel_mut()?.poll_critical_section_wait(m, request)? {
                return Ok(());
            }
            s.with_released(m, || process.wait_for_notification(observed))?;
        }
    }
    fn spawn<F>(
        p: &ProcessCoordinator<NativeKernel>,
        parent: &mut Machine,
        index: u32,
        action: F,
    ) -> HostThread
    where
        F: FnOnce(&mut Machine, &mut ProcessServices<NativeKernel>) -> Result<(), Fault>
            + Send
            + 'static,
    {
        let pcr = 0x10000 + index * 0x1000;
        let thread = 0x20000 + index * 0x1000;
        let child_process = p.clone();
        let host = HostThread::spawn_suspended("native-critical-wait-test".into(), move || {
            let mut m = Machine::default();
            m.ctx.gpr[13] = u64::from(pcr);
            m.ctx.gpr[3] = u64::from(CS);
            m.ctx.gpr[1] = 0x30000;
            m.invalidate_gpr(8, 0x1234);
            child_process.lease(&mut m)?.run(action)?;
            Ok(0)
        })
        .unwrap();
        p.lease(parent)
            .unwrap()
            .run(|m, s| {
                m.memory.map_regions_atomic(vec![
                    (GuestAddr(pcr + 0x100), thread.to_be_bytes().to_vec()),
                    (GuestAddr(pcr + 0x150), vec![0; 4]),
                    (GuestAddr(thread + 0x73), vec![1]),
                ])?;
                s.kernel_mut()?
                    .thread_objects
                    .register(thread, host.control(), ENTER)?;
                Ok(())
            })
            .unwrap();
        host.control().commit().unwrap();
        host.control().resume().unwrap();
        host
    }
    fn enter_wait(k: &mut NativeKernel, m: &mut Machine) -> CriticalSectionWaitRequest {
        let Some(CriticalSectionStep::Wait(r)) = k.begin_critical_section(m, ENTER).unwrap() else {
            panic!("real contention required")
        };
        r
    }
    #[test]
    fn critical_native_contention_waits_for_final_owner_leave_and_preserves_void() {
        let (mut parent, k) = fixture(2);
        let process = ProcessCoordinator::with_router(std::mem::take(&mut parent.memory), k, route);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (done_tx, done_rx) = mpsc::channel();
        let host = spawn(&process, &mut parent, 1, move |m, s| {
            let before = m.ctx.gpr;
            let r = enter_wait(s.kernel_mut()?, m);
            ready_tx.send(()).unwrap();
            wait(s, m, &r)?;
            assert_eq!(m.ctx.gpr, before);
            assert_eq!(m.gpr_unknown_origin(8), Some(0x1234));
            assert!(s.kernel_mut()?.poll_critical_section_wait(m, &r).is_err());
            s.call(m, LEAVE)?;
            done_tx.send(()).unwrap();
            Ok(())
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        process
            .lease(&mut parent)
            .unwrap()
            .run(|m, s| {
                assert_eq!(
                    fields(&m.memory.read::<28>(GuestAddr(CS), 4)?),
                    (2, 2, 0x4000)
                );
                s.call(m, LEAVE)?;
                assert_eq!(
                    fields(&m.memory.read::<28>(GuestAddr(CS), 4)?),
                    (1, 1, 0x4000)
                );
                s.coordinator().notify_waiters()?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(20)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        process
            .lease(&mut parent)
            .unwrap()
            .run(|m, s| s.call(m, LEAVE))
            .unwrap();
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(host.join().unwrap(), HostThreadExit::Returned(Ok(0)));
        process.stop(Fault::ExecutionBudgetExhausted);
        let (memory, k) = process.take_stopped_state().unwrap();
        assert_eq!(
            fields(&memory.read::<28>(GuestAddr(CS), 4).unwrap()),
            (-1, 0, 0)
        );
        assert!(k.critical_sections_snapshot().queues.is_empty());
        let waiter=k.calls.iter().find(|call|matches!(call.outputs.as_slice(),[ServiceOutput::NativeCriticalSection {receipt}] if receipt.phase=="AcquiredAfterWait")).unwrap();
        assert!(waiter.completed);
        assert_eq!(waiter.result, None);
        assert_eq!(waiter.arguments, [Some(CS)]);
        assert_eq!(
            &memory.read::<28>(GuestAddr(CS), 4).unwrap()[8..16],
            &[0x5a; 8]
        );
    }
    #[test]
    fn critical_native_fifo_head_cancellation_wakes_next_without_barging() {
        let (mut parent, k) = fixture(1);
        let process = ProcessCoordinator::with_router(std::mem::take(&mut parent.memory), k, route);
        let (a_tx, a_rx) = mpsc::sync_channel(1);
        let (cancel_tx, cancel_rx) = mpsc::sync_channel(1);
        let (cancel_done_tx, cancel_done_rx) = mpsc::channel();
        let first = spawn(&process, &mut parent, 1, move |m, s| {
            let request = enter_wait(s.kernel_mut()?, m);
            a_tx.send(()).unwrap();
            s.with_released(m, || {
                cancel_rx.recv().unwrap();
                Ok(())
            })?;
            let before = s.kernel_mut()?.wait_notification_generation();
            s.kernel_mut()?.cancel_critical_section_wait(m, &request)?;
            assert!(
                s.kernel_mut()?
                    .poll_critical_section_wait(m, &request)
                    .is_err()
            );
            if s.kernel_mut()?.wait_notification_generation() != before {
                s.coordinator().notify_waiters()?;
            }
            cancel_done_tx.send(()).unwrap();
            Ok(())
        });
        a_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (b_tx, b_rx) = mpsc::sync_channel(1);
        let (done_tx, done_rx) = mpsc::channel();
        let second = spawn(&process, &mut parent, 2, move |m, s| {
            let request = enter_wait(s.kernel_mut()?, m);
            b_tx.send(()).unwrap();
            wait(s, m, &request)?;
            s.call(m, LEAVE)?;
            done_tx.send(()).unwrap();
            Ok(())
        });
        b_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        process
            .lease(&mut parent)
            .unwrap()
            .run(|m, s| {
                assert_eq!(
                    fields(&m.memory.read::<28>(GuestAddr(CS), 4)?),
                    (2, 1, 0x4000)
                );
                s.call(m, LEAVE)?;
                assert_eq!(fields(&m.memory.read::<28>(GuestAddr(CS), 4)?), (1, 0, 0));
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(20)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        cancel_tx.send(()).unwrap();
        cancel_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first.join().unwrap(), HostThreadExit::Returned(Ok(0)));
        assert_eq!(second.join().unwrap(), HostThreadExit::Returned(Ok(0)));
        process.stop(Fault::ExecutionBudgetExhausted);
        let (memory, k) = process.take_stopped_state().unwrap();
        assert_eq!(
            fields(&memory.read::<28>(GuestAddr(CS), 4).unwrap()),
            (-1, 0, 0)
        );
        let cancelled=k.calls.iter().find(|c|matches!(c.outputs.as_slice(),[ServiceOutput::NativeCriticalSection {receipt}] if receipt.phase=="Cancelled")).unwrap();
        assert!(!cancelled.completed);
        assert_eq!(cancelled.result, None);
        assert!(k.critical_sections_snapshot().queues.is_empty());
    }
    #[test]
    fn critical_native_stale_foreign_audit_and_stop_never_grant_owner() {
        let (mut parent, k) = fixture(1);
        let process = ProcessCoordinator::with_router(std::mem::take(&mut parent.memory), k, route);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (done_tx, done_rx) = mpsc::channel();
        let child_process = process.clone();
        let host = spawn(&process, &mut parent, 1, move |m, s| {
            let request = enter_wait(s.kernel_mut()?, m);
            let bytes = m.memory.read::<28>(GuestAddr(CS), 4)?;
            let registers = m.ctx.gpr;
            let (_, mut foreign) = crate::tests::fixture();
            assert!(foreign.poll_critical_section_wait(m, &request).is_err());
            m.ctx.gpr[3] += 4;
            assert!(
                s.kernel_mut()?
                    .poll_critical_section_wait(m, &request)
                    .is_err()
            );
            m.ctx.gpr[3] -= 4;
            let pcr = m.ctx.gpr[13];
            m.ctx.gpr[13] = 0;
            assert!(
                s.kernel_mut()?
                    .cancel_critical_section_wait(m, &request)
                    .is_err()
            );
            m.ctx.gpr[13] = pcr;
            assert!(request.retained.load(Ordering::Acquire));
            m.memory.store_u32(GuestAddr(CS + 20), 2)?;
            let changed = m.memory.read::<28>(GuestAddr(CS), 4)?;
            assert!(
                s.kernel_mut()?
                    .poll_critical_section_wait(m, &request)
                    .is_err()
            );
            assert_eq!(m.memory.read::<28>(GuestAddr(CS), 4)?, changed);
            m.memory.store_u32(GuestAddr(CS + 20), 1)?;
            s.kernel_mut()?.calls[request.call_index].arguments[0] = Some(CS + 4);
            assert!(
                s.kernel_mut()?
                    .poll_critical_section_wait(m, &request)
                    .is_err()
            );
            s.kernel_mut()?.calls[request.call_index].arguments[0] = Some(CS);
            assert_eq!(m.memory.read::<28>(GuestAddr(CS), 4)?, bytes);
            assert_eq!(m.ctx.gpr, registers);
            ready_tx.send(()).unwrap();
            let result = wait(s, m, &request);
            done_tx.send(result.clone()).unwrap();
            result
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        process.notify_waiters().unwrap();
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(20)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        let fault = Fault::UntranslatedCode(0x1234);
        child_process.stop(fault.clone());
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            Err(fault.clone())
        );
        assert_eq!(host.join().unwrap(), HostThreadExit::Returned(Err(fault)));
        let (memory, mut k) = process.take_stopped_state().unwrap();
        parent.memory = memory;
        assert_eq!(
            k.critical_sections_snapshot().queues[0].cancellation_pending,
            1
        );
        assert_eq!(k.retire_cancelled_critical_waits(&mut parent).unwrap(), 1);
        assert_eq!(
            fields(&parent.memory.read::<28>(GuestAddr(CS), 4).unwrap()),
            (0, 1, 0x4000)
        );
        assert!(k.critical_sections_snapshot().queues.is_empty());
        let call=k.calls.iter().find(|c|matches!(c.outputs.as_slice(),[ServiceOutput::NativeCriticalSection {receipt}] if receipt.phase=="Cancelled")).unwrap();
        assert!(!call.completed);
        assert_eq!(call.result, None);
    }
}
