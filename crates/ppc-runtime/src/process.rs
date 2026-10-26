//! Cooperative execution of compiled Rust on real host threads.
//!
//! Registers and Rust call stacks belong to individual threads. Exactly one
//! thread owns process RAM and services at a time; ownership moves, never clones.
//! Mutex release/acquire publishes every preceding ordinary-RAM access. This
//! deliberately serializes title execution, not host work performed while a
//! lease is released. It is not an instruction interpreter or a console scheduler.
use crate::{Fault, GuestMemory, Machine, Services};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::Instant;

struct ProcessState<K> {
    memory: GuestMemory,
    kernel: K,
}

struct Shared<K> {
    state: Option<ProcessState<K>>,
    owner: Option<ThreadId>,
    next_ticket: u64,
    serving: u64,
    sessions: usize,
    notification_generation: u64,
    terminal: Option<Fault>,
}

struct Inner<K> {
    shared: Mutex<Shared<K>>,
    available: Condvar,
    router: ServiceRouter<K>,
}

pub type ServiceRouter<K> = fn(&mut ProcessServices<K>, &mut Machine, u32) -> Result<(), Fault>;

/// A process can be shared with actual host threads; its active lease cannot.
pub struct ProcessCoordinator<K> {
    inner: Arc<Inner<K>>,
}

/// A notification observation belongs to one process. Notifications only mean
/// that a native condition may have changed; callers must recheck its predicate.
pub struct ProcessNotification<K> {
    inner: Arc<Inner<K>>,
    generation: u64,
}

impl<K> Clone for ProcessCoordinator<K> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<K: Services + Send> ProcessCoordinator<K> {
    pub fn new(memory: GuestMemory, kernel: K) -> Self {
        Self::with_router(memory, kernel, |services, machine, target| {
            services.kernel_mut()?.call(machine, target)
        })
    }

    /// A native frontend may stage a thread through the kernel, release the
    /// process during blocking host work, then commit the acknowledged result.
    pub fn with_router(memory: GuestMemory, kernel: K, router: ServiceRouter<K>) -> Self {
        Self {
            inner: Arc::new(Inner {
                shared: Mutex::new(Shared {
                    state: Some(ProcessState { memory, kernel }),
                    owner: None,
                    next_ticket: 0,
                    serving: 0,
                    sessions: 0,
                    notification_generation: 0,
                    terminal: None,
                }),
                available: Condvar::new(),
                router,
            }),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Shared<K>>, Fault> {
        self.inner.shared.lock().map_err(|poisoned| {
            let mut shared = poisoned.into_inner();
            shared
                .terminal
                .get_or_insert(Fault::NativeProcessUnavailable);
            self.inner.available.notify_all();
            Fault::NativeProcessUnavailable
        })
    }

    fn check_running(&self) -> Result<(), Fault> {
        match &self.lock()?.terminal {
            Some(fault) => Err(fault.clone()),
            None => Ok(()),
        }
    }

    fn acquire(&self, new_session: bool) -> Result<ProcessState<K>, Fault> {
        let mut shared = self.lock()?;
        if let Some(fault) = &shared.terminal {
            return Err(fault.clone());
        }
        // A second lease on the same host thread could never release the first.
        if shared.owner == Some(thread::current().id()) {
            return Err(Fault::NativeProcessUnavailable);
        }
        let ticket = shared.next_ticket;
        let Some(next) = ticket.checked_add(1) else {
            shared.terminal = Some(Fault::NativeProcessUnavailable);
            self.inner.available.notify_all();
            return Err(Fault::NativeProcessUnavailable);
        };
        shared.next_ticket = next;
        loop {
            if let Some(fault) = &shared.terminal {
                return Err(fault.clone());
            }
            if shared.owner.is_none() && ticket == shared.serving {
                if new_session {
                    let Some(count) = shared.sessions.checked_add(1) else {
                        shared.terminal = Some(Fault::NativeProcessUnavailable);
                        self.inner.available.notify_all();
                        return Err(Fault::NativeProcessUnavailable);
                    };
                    shared.sessions = count;
                }
                let state = shared.state.take().ok_or(Fault::NativeProcessUnavailable)?;
                shared.owner = Some(thread::current().id());
                shared.serving += 1; // ticket + 1 was checked before queuing.
                return Ok(state);
            }
            shared = self.inner.available.wait(shared).map_err(|poisoned| {
                let mut shared = poisoned.into_inner();
                shared
                    .terminal
                    .get_or_insert(Fault::NativeProcessUnavailable);
                self.inner.available.notify_all();
                Fault::NativeProcessUnavailable
            })?;
        }
    }

    fn publish(&self, state: ProcessState<K>) -> Result<(), Fault> {
        // Recover only to quarantine state and wake waiters. A poisoned process
        // cannot execute again, but its final memory remains inspectable.
        let mut shared = match self.inner.shared.lock() {
            Ok(shared) => shared,
            Err(poisoned) => {
                let mut shared = poisoned.into_inner();
                shared
                    .terminal
                    .get_or_insert(Fault::NativeProcessUnavailable);
                shared
            }
        };
        assert_eq!(shared.owner, Some(thread::current().id()));
        assert!(shared.state.is_none());
        shared.state = Some(state);
        shared.owner = None;
        self.inner.available.notify_all();
        match &shared.terminal {
            Some(fault) => Err(fault.clone()),
            None => Ok(()),
        }
    }

    /// First failure wins. Waiting title threads wake with that exact failure;
    /// an active thread observes it at its next cooperative boundary.
    pub fn stop(&self, fault: Fault) {
        let mut shared = self.inner.shared.lock().unwrap_or_else(|p| p.into_inner());
        shared.terminal.get_or_insert(fault);
        self.inner.available.notify_all();
    }

    /// Capture before inspecting a wait predicate while holding the process
    /// lease. The generation persists if a signal arrives before the host parks.
    pub fn notification(&self) -> Result<ProcessNotification<K>, Fault> {
        let shared = self.lock()?;
        if let Some(fault) = &shared.terminal {
            return Err(fault.clone());
        }
        Ok(ProcessNotification {
            inner: Arc::clone(&self.inner),
            generation: shared.notification_generation,
        })
    }

    /// Call after publishing a real condition change. This never supplies a
    /// successful title wait result; the owning service must consume its signal.
    pub fn notify_waiters(&self) -> Result<(), Fault> {
        let mut shared = self.lock()?;
        if let Some(fault) = &shared.terminal {
            return Err(fault.clone());
        }
        let Some(next) = shared.notification_generation.checked_add(1) else {
            shared.terminal = Some(Fault::NativeProcessUnavailable);
            self.inner.available.notify_all();
            return Err(Fault::NativeProcessUnavailable);
        };
        shared.notification_generation = next;
        self.inner.available.notify_all();
        Ok(())
    }

    /// Park only outside the process lease, normally inside with_released().
    /// Publication/spurious wakes do not satisfy this predicate. Process stop
    /// wakes every parked host thread with the exact first terminal fault.
    pub fn wait_for_notification(&self, observation: ProcessNotification<K>) -> Result<(), Fault> {
        self.wait_for_notification_or_deadline(observation, None)
    }

    /// A real monotonic deadline may also wake the host. This does not signal
    /// any title object: after reacquiring RAM, recheck the object's current
    /// generation/deadline, which another thread may have changed meanwhile.
    pub fn wait_for_notification_until(
        &self,
        observation: ProcessNotification<K>,
        deadline: Instant,
    ) -> Result<(), Fault> {
        self.wait_for_notification_or_deadline(observation, Some(deadline))
    }

    fn wait_for_notification_or_deadline(
        &self,
        observation: ProcessNotification<K>,
        deadline: Option<Instant>,
    ) -> Result<(), Fault> {
        if !Arc::ptr_eq(&self.inner, &observation.inner) {
            return Err(Fault::NativeProcessUnavailable);
        }
        let mut shared = self.lock()?;
        if shared.owner == Some(thread::current().id()) {
            return Err(Fault::NativeProcessUnavailable);
        }
        loop {
            if let Some(fault) = &shared.terminal {
                return Err(fault.clone());
            }
            if shared.notification_generation != observation.generation {
                return Ok(());
            }
            shared = if let Some(deadline) = deadline {
                let now = Instant::now();
                if now >= deadline {
                    return Ok(());
                }
                // Ignore the advisory timed_out flag and recheck the actual
                // predicate/deadline after every spurious or scheduling wake.
                self.inner
                    .available
                    .wait_timeout(shared, deadline - now)
                    .map(|(guard, _)| guard)
                    .map_err(|poisoned| {
                        let mut shared = poisoned.into_inner().0;
                        shared
                            .terminal
                            .get_or_insert(Fault::NativeProcessUnavailable);
                        self.inner.available.notify_all();
                        Fault::NativeProcessUnavailable
                    })?
            } else {
                self.inner.available.wait(shared).map_err(|poisoned| {
                    let mut shared = poisoned.into_inner();
                    shared
                        .terminal
                        .get_or_insert(Fault::NativeProcessUnavailable);
                    self.inner.available.notify_all();
                    Fault::NativeProcessUnavailable
                })?
            };
        }
    }

    pub fn lease<'a>(&self, machine: &'a mut Machine) -> Result<ProcessSession<'a, K>, Fault> {
        if machine.memory.regions().next().is_some() {
            return Err(Fault::NativeProcessUnavailable);
        }
        let state = self.acquire(true)?;
        let previous_exclusive = machine.exclusive_single_thread;
        machine.memory = state.memory;
        let ram_lease = machine.memory.begin_process_lease();
        machine.exclusive_single_thread = true;
        Ok(ProcessSession {
            machine,
            services: ProcessServices {
                coordinator: self.clone(),
                kernel: Some(state.kernel),
                ram_lease: Some(ram_lease),
                quantum: 64,
                remaining: 64,
                // Native state must be returned by the owning host thread.
                not_send: PhantomData,
            },
            previous_exclusive,
        })
    }

    /// Only after stopping and returning every lease. Never a live RAM snapshot.
    pub fn take_stopped_state(&self) -> Result<(GuestMemory, K), Fault> {
        let mut shared = self.inner.shared.lock().unwrap_or_else(|p| p.into_inner());
        if shared.terminal.is_none() || shared.owner.is_some() || shared.sessions != 0 {
            return Err(Fault::NativeProcessUnavailable);
        }
        let state = shared.state.take().ok_or(Fault::NativeProcessUnavailable)?;
        Ok((state.memory, state.kernel))
    }
}

/// Services valid only while this thread owns the process lease.
pub struct ProcessServices<K> {
    coordinator: ProcessCoordinator<K>,
    kernel: Option<K>,
    ram_lease: Option<Arc<crate::ProcessRamLease>>,
    quantum: usize,
    remaining: usize,
    not_send: PhantomData<Rc<()>>,
}

impl<K: Services + Send> ProcessServices<K> {
    pub fn coordinator(&self) -> ProcessCoordinator<K> {
        self.coordinator.clone()
    }

    pub fn kernel_mut(&mut self) -> Result<&mut K, Fault> {
        self.coordinator.check_running()?;
        self.kernel.as_mut().ok_or(Fault::NativeProcessUnavailable)
    }

    /// A bound on native basic-block/function checkpoints, not original CPU time.
    pub fn set_quantum(&mut self, quantum: usize) -> Result<(), Fault> {
        if quantum == 0 {
            return Err(Fault::NativeProcessUnavailable);
        }
        self.quantum = quantum;
        self.remaining = quantum;
        Ok(())
    }

    fn release(&mut self, machine: &mut Machine) -> Result<(), Fault> {
        let kernel = self.kernel.take().ok_or(Fault::NativeProcessUnavailable)?;
        if let Some(guard) = self.ram_lease.take() {
            guard
                .live
                .store(false, std::sync::atomic::Ordering::Release);
        }
        machine.memory.process_lease = None;
        let memory = std::mem::take(&mut machine.memory);
        machine.exclusive_single_thread = false;
        self.coordinator.publish(ProcessState { memory, kernel })
    }

    /// The callback cannot borrow the released kernel or RAM. It may wait for
    /// actual host I/O/events while other compiled title threads own the process.
    pub fn with_released<T>(
        &mut self,
        machine: &mut Machine,
        work: impl FnOnce() -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        self.release(machine)?;
        let result = work();
        if let Err(fault) = &result
            && !matches!(fault, Fault::ThreadExited { .. })
        {
            self.coordinator.stop(fault.clone());
        }
        let state = self.coordinator.acquire(false)?;
        machine.memory = state.memory;
        self.ram_lease = Some(machine.memory.begin_process_lease());
        self.kernel = Some(state.kernel);
        machine.exclusive_single_thread = true;
        self.remaining = self.quantum;
        result
    }

    pub fn yield_now(&mut self, machine: &mut Machine) -> Result<(), Fault> {
        self.with_released(machine, || {
            thread::yield_now();
            Ok(())
        })
    }
}

impl<K: Services + Send> Services for ProcessServices<K> {
    fn call(&mut self, machine: &mut Machine, target: u32) -> Result<(), Fault> {
        self.coordinator.check_running()?;
        (self.coordinator.inner.router)(self, machine, target)
    }

    fn checkpoint(&mut self, machine: &mut Machine, pc: u32) -> Result<(), Fault> {
        self.kernel_mut()?.checkpoint(machine, pc)?;
        self.remaining -= 1;
        if self.remaining == 0 {
            self.yield_now(machine)?;
        }
        Ok(())
    }

    fn read_timebase(&mut self, machine: &mut Machine, pc: u32) -> Result<u64, Fault> {
        self.kernel_mut()?.read_timebase(machine, pc)
    }

    fn lightweight_barrier(&mut self, machine: &mut Machine, pc: u32) -> Result<(), Fault> {
        self.coordinator.check_running()?;
        if self.kernel.is_none() || !machine.exclusive_single_thread {
            return Err(Fault::NativeMemoryOrderingUnavailable { pc });
        }
        // Only owned coherent RAM exists in GuestMemory. Exclusive lease
        // ownership plus mutex publication supplies cumulative visibility; the
        // fence additionally orders native accesses on this actual host thread.
        // This is deliberately stronger than PPC LWSYNC (including store-load).
        // It does not establish MMIO, DMA or console device/cache semantics.
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        self.yield_now(machine)
    }
}

pub struct ProcessSession<'a, K: Services + Send> {
    machine: &'a mut Machine,
    services: ProcessServices<K>,
    previous_exclusive: bool,
}

impl<K: Services + Send> ProcessSession<'_, K> {
    /// Invoke actual compiled Rust. Failure stops the process; native stack
    /// frames remain on their original host thread across cooperative yields.
    pub fn run(
        &mut self,
        compiled: impl FnOnce(&mut Machine, &mut ProcessServices<K>) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        self.services.coordinator.check_running()?;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compiled(self.machine, &mut self.services)
        }));
        match result {
            Ok(result) => {
                if let Err(fault) = &result
                    && !matches!(fault, Fault::ThreadExited { .. })
                {
                    self.services.coordinator.stop(fault.clone());
                }
                result
            }
            Err(panic) => {
                self.services
                    .coordinator
                    .stop(Fault::NativeProcessUnavailable);
                std::panic::resume_unwind(panic)
            }
        }
    }
}

impl<K: Services + Send> Drop for ProcessSession<'_, K> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.services
                .coordinator
                .stop(Fault::NativeProcessUnavailable);
        }
        if self.services.kernel.is_some() {
            let _ = self.services.release(self.machine);
        }
        let mut shared = self
            .services
            .coordinator
            .inner
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        shared.sessions = shared
            .sessions
            .checked_sub(1)
            .expect("registered process session");
        self.machine.exclusive_single_thread = self.previous_exclusive;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GuestAddr;
    use std::sync::mpsc;
    use std::time::Duration;

    #[derive(Default)]
    struct Kernel {
        calls: usize,
        checkpoints: usize,
    }
    impl Services for Kernel {
        fn call(&mut self, _: &mut Machine, target: u32) -> Result<(), Fault> {
            assert_eq!(target, 7);
            self.calls += 1;
            Ok(())
        }
        fn read_timebase(&mut self, _: &mut Machine, pc: u32) -> Result<u64, Fault> {
            Ok(u64::from(pc) + 123)
        }
        fn checkpoint(&mut self, _: &mut Machine, _: u32) -> Result<(), Fault> {
            self.checkpoints += 1;
            Ok(())
        }
    }
    fn process() -> ProcessCoordinator<Kernel> {
        let mut memory = GuestMemory::default();
        memory.map(GuestAddr(0x1000), vec![0; 16]).unwrap();
        ProcessCoordinator::new(memory, Kernel::default())
    }

    #[test]
    fn quantum_policies_share_one_allocation_and_kernel_but_keep_registers() {
        for quantum in [1, 64] {
            let p = process();
            let mut handles = Vec::new();
            for index in 0..4 {
                let p = p.clone();
                handles.push(thread::spawn(move || {
                    let mut m = Machine::default();
                    m.ctx.gpr[3] = index;
                    m.invalidate_gpr(9, 0x1234);
                    let mut pointer = 0;
                    {
                        let mut session = p.lease(&mut m).unwrap();
                        session
                            .run(|m, s| {
                                s.set_quantum(quantum)?;
                                pointer = m.memory.regions().next().unwrap().1.as_ptr() as usize;
                                for _ in 0..200 {
                                    assert!(m.exclusive_single_thread);
                                    let value = m.memory.load_u32(GuestAddr(0x1000))?;
                                    m.memory.store_u32(GuestAddr(0x1000), value + 1)?;
                                    s.call(m, 7)?;
                                    assert_eq!(s.read_timebase(m, 100)?, 223);
                                    s.checkpoint(m, 0)?;
                                    assert_eq!(m.ctx.gpr[3], index);
                                    assert_eq!(m.gpr_unknown_origin(9), Some(0x1234));
                                    assert_eq!(
                                        m.memory.regions().next().unwrap().1.as_ptr() as usize,
                                        pointer
                                    );
                                }
                                Ok(())
                            })
                            .unwrap();
                    }
                    assert!(!m.exclusive_single_thread);
                    assert!(m.memory.regions().next().is_none());
                    pointer
                }));
            }
            let pointers: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            assert!(pointers.iter().all(|p| *p == pointers[0]));
            assert!(p.take_stopped_state().is_err());
            p.stop(Fault::NativeProcessUnavailable);
            let (memory, kernel) = p.take_stopped_state().unwrap();
            assert_eq!(memory.load_u32(GuestAddr(0x1000)).unwrap(), 800);
            assert_eq!(kernel.calls, 800);
            assert_eq!(kernel.checkpoints, 800);
            assert!(p.take_stopped_state().is_err());
        }
    }

    #[test]
    fn release_allows_host_wait_and_preserves_the_native_call_stack() {
        let p = process();
        let (ready, wait_ready) = mpsc::channel();
        let (done, wait_done) = mpsc::channel();
        let other = p.clone();
        let worker = thread::spawn(move || {
            wait_ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut m = Machine::default();
            other
                .lease(&mut m)
                .unwrap()
                .run(|m, s| {
                    m.memory.store_u32(GuestAddr(0x1000), 42)?;
                    s.call(m, 7)
                })
                .unwrap();
            done.send(()).unwrap();
        });
        let mut m = Machine::default();
        p.lease(&mut m)
            .unwrap()
            .run(|m, s| {
                let local = Box::new(0x1234_u64);
                let pointer = &*local as *const u64;
                s.with_released(m, || {
                    ready.send(()).unwrap();
                    wait_done
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(|_| Fault::NativeProcessUnavailable)
                })?;
                assert_eq!(pointer, &*local as *const u64);
                assert_eq!(*local, 0x1234);
                assert!(m.exclusive_single_thread);
                assert_eq!(m.memory.load_u32(GuestAddr(0x1000))?, 42);
                Ok(())
            })
            .unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn early_notification_survives_release_and_foreign_or_owned_waits_reject() {
        let p = process();
        let foreign = process().notification().unwrap();
        assert_eq!(
            p.wait_for_notification(foreign),
            Err(Fault::NativeProcessUnavailable)
        );
        let mut m = Machine::default();
        p.lease(&mut m)
            .unwrap()
            .run(|_, _| {
                assert_eq!(
                    p.wait_for_notification(p.notification()?),
                    Err(Fault::NativeProcessUnavailable)
                );
                Ok(())
            })
            .unwrap();
        p.lease(&mut m)
            .unwrap()
            .run(|m, s| {
                let observed = p.notification()?;
                p.notify_waiters()?;
                s.with_released(m, || p.wait_for_notification(observed))?;
                assert!(m.exclusive_single_thread);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn lease_publication_and_spurious_wakes_do_not_complete_notification_wait() {
        let p = process();
        let observation = p.notification().unwrap();
        let (ready, receiver) = mpsc::channel();
        let (done, completed) = mpsc::channel();
        let other = p.clone();
        let worker = thread::spawn(move || {
            ready.send(()).unwrap();
            done.send(other.wait_for_notification(observation)).unwrap();
        });
        receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut m = Machine::default();
        p.lease(&mut m)
            .unwrap()
            .run(|m, _| m.memory.store_u32(GuestAddr(0x1000), 99))
            .unwrap();
        p.inner.available.notify_all();
        let early = completed.recv_timeout(Duration::from_millis(50));
        let fault = Fault::UntranslatedCode(0x1234);
        p.stop(fault.clone());
        let terminal = completed.recv_timeout(Duration::from_secs(5));
        worker.join().unwrap();
        assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
        assert_eq!(terminal.unwrap(), Err(fault));
        assert_eq!(
            p.take_stopped_state()
                .unwrap()
                .0
                .load_u32(GuestAddr(0x1000))
                .unwrap(),
            99
        );
    }

    #[test]
    fn native_deadline_wait_releases_ram_and_never_returns_before_deadline() {
        let p = process();
        let mut m = Machine::default();
        p.lease(&mut m)
            .unwrap()
            .run(|m, s| {
                let observation = p.notification()?;
                let deadline = Instant::now() + Duration::from_millis(5);
                s.with_released(m, || p.wait_for_notification_until(observation, deadline))?;
                assert!(Instant::now() >= deadline);
                assert!(m.exclusive_single_thread);
                assert_eq!(m.memory.load_u32(GuestAddr(0x1000))?, 0);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn deadline_wait_can_be_rearmed_or_stopped_without_waiting_for_old_deadline() {
        for stop in [false, true] {
            let p = process();
            let observation = p.notification().unwrap();
            let other = p.clone();
            let (done, receiver) = mpsc::channel();
            let worker = thread::spawn(move || {
                done.send(other.wait_for_notification_until(
                    observation,
                    Instant::now() + Duration::from_secs(60),
                ))
                .unwrap();
            });
            if stop {
                p.stop(Fault::UntranslatedCode(0x1234));
            } else {
                p.notify_waiters().unwrap();
            }
            let result = receiver.recv_timeout(Duration::from_secs(5));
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
        }
        let p = process();
        let observation = p.notification().unwrap();
        p.stop(Fault::UntranslatedCode(0x5678));
        assert_eq!(
            p.wait_for_notification_until(observation, Instant::now()),
            Err(Fault::UntranslatedCode(0x5678))
        );
    }

    #[test]
    fn notification_generation_exhaustion_stops_and_wakes_all_waiters() {
        let p = process();
        p.lock().unwrap().notification_generation = u64::MAX;
        let mut workers = Vec::new();
        for _ in 0..3 {
            let other = p.clone();
            let observation = p.notification().unwrap();
            workers.push(thread::spawn(move || {
                other.wait_for_notification(observation)
            }));
        }
        assert_eq!(p.notify_waiters(), Err(Fault::NativeProcessUnavailable));
        for worker in workers {
            assert_eq!(worker.join().unwrap(), Err(Fault::NativeProcessUnavailable));
        }
    }

    #[test]
    fn failure_wakes_waiters_and_retains_final_memory_without_retry() {
        let p = process();
        let mut m = Machine::default();
        let mut session = p.lease(&mut m).unwrap();
        let other = p.clone();
        let worker = thread::spawn(move || {
            let mut m = Machine::default();
            other.lease(&mut m).err()
        });
        let expected = Fault::UntranslatedCode(0x1234);
        assert_eq!(
            session.run(|m, _| {
                m.memory.store_u32(GuestAddr(0x1000), 12)?;
                Err(expected.clone())
            }),
            Err(expected.clone())
        );
        assert_eq!(worker.join().unwrap(), Some(expected.clone()));
        assert!(p.take_stopped_state().is_err());
        drop(session);
        let (memory, _) = p.take_stopped_state().unwrap();
        assert_eq!(memory.load_u32(GuestAddr(0x1000)).unwrap(), 12);
        assert_eq!(p.lease(&mut m).err(), Some(expected));
    }

    #[test]
    fn caught_panic_still_stops_process_and_normal_thread_exit_does_not() {
        let p = process();
        let mut m = Machine::default();
        {
            let mut session = p.lease(&mut m).unwrap();
            assert_eq!(
                session.run(|_, _| Err(Fault::ThreadExited { code: 9 })),
                Err(Fault::ThreadExited { code: 9 })
            );
        }
        {
            let mut session = p.lease(&mut m).unwrap();
            assert_eq!(
                session
                    .run(|m, s| s
                        .with_released(m, || Err::<(), _>(Fault::ThreadExited { code: 17 }))),
                Err(Fault::ThreadExited { code: 17 })
            );
        }
        let mut session = p.lease(&mut m).unwrap();
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = session.run(|_, _| panic!("injected title panic"));
            }))
            .is_err()
        );
        assert_eq!(
            session.run(|_, _| Ok(())),
            Err(Fault::NativeProcessUnavailable)
        );
        drop(session);
        assert!(p.take_stopped_state().is_ok());
    }

    #[test]
    fn unrelated_memory_nested_leases_and_zero_quantum_are_rejected() {
        let p = process();
        let mut unrelated = Machine::default();
        unrelated.memory.map(GuestAddr(8), vec![5; 8]).unwrap();
        assert!(p.lease(&mut unrelated).is_err());
        assert_eq!(
            unrelated.memory.load_u64(GuestAddr(8)).unwrap(),
            0x0505050505050505
        );
        let mut m = Machine::default();
        p.lease(&mut m)
            .unwrap()
            .run(|_, s| {
                assert!(p.lease(&mut Machine::default()).is_err());
                assert!(s.set_quantum(0).is_err());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn quantum_policies_handoff_at_the_bound_with_fifo_and_fresh_lease_ownership() {
        for quantum in [1, 64] {
            let p = process();
            let mut m = Machine::default();
            m.ctx.gpr[7] = 0x12345678;
            m.invalidate_gpr(9, 0x1234);
            let mut session = p.lease(&mut m).unwrap();
            let other = p.clone();
            let worker = thread::spawn(move || {
                let mut m = Machine::default();
                let mut pointer = 0;
                other
                    .lease(&mut m)
                    .unwrap()
                    .run(|m, _| {
                        assert!(m.exclusive_single_thread);
                        pointer = m.memory.regions().next().unwrap().1.as_ptr() as usize;
                        m.memory.store_u32(GuestAddr(0x1000), 1)
                    })
                    .unwrap();
                assert!(m.memory.regions().next().is_none());
                pointer
            });
            // Wait only for ticket registration, not title execution under our lease.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while p.lock().unwrap().next_ticket < 2 {
                assert!(std::time::Instant::now() < deadline);
                thread::yield_now();
            }
            let mut expected_pointer = 0;
            session
                .run(|m, s| {
                    s.set_quantum(quantum)?;
                    let local = Box::new(0x9876_u64);
                    let local_pointer = &*local as *const u64;
                    let pointer = m.memory.regions().next().unwrap().1.as_ptr() as usize;
                    let previous_lease = Arc::clone(s.ram_lease.as_ref().unwrap());
                    for checkpoint in 1..=quantum {
                        assert_eq!(m.memory.load_u32(GuestAddr(0x1000))?, 0);
                        assert!(
                            previous_lease
                                .live
                                .load(std::sync::atomic::Ordering::Acquire)
                        );
                        s.checkpoint(m, checkpoint as u32)?;
                        assert!(m.exclusive_single_thread);
                        assert_eq!(s.kernel_mut()?.checkpoints, checkpoint);
                        if checkpoint < quantum {
                            assert_eq!(m.memory.load_u32(GuestAddr(0x1000))?, 0);
                            assert!(Arc::ptr_eq(s.ram_lease.as_ref().unwrap(), &previous_lease));
                        }
                    }
                    assert_eq!(m.memory.load_u32(GuestAddr(0x1000))?, 1);
                    assert!(
                        !previous_lease
                            .live
                            .load(std::sync::atomic::Ordering::Acquire)
                    );
                    assert!(!Arc::ptr_eq(s.ram_lease.as_ref().unwrap(), &previous_lease));
                    assert_eq!(
                        m.memory.regions().next().unwrap().1.as_ptr() as usize,
                        pointer
                    );
                    assert_eq!(m.ctx.gpr[7], 0x12345678);
                    assert_eq!(m.gpr_unknown_origin(9), Some(0x1234));
                    assert_eq!((&*local as *const u64, *local), (local_pointer, 0x9876));
                    expected_pointer = pointer;
                    Ok(())
                })
                .unwrap();
            drop(session);
            assert_eq!(worker.join().unwrap(), expected_pointer);
        }
    }

    #[test]
    fn quantum_policies_observe_terminal_fault_at_every_checkpoint_before_handoff_is_due() {
        for quantum in [1, 64] {
            let p = process();
            let mut m = Machine::default();
            let terminal = Fault::UntranslatedCode(0x1234);
            {
                let mut session = p.lease(&mut m).unwrap();
                let result = session.run(|m, s| {
                    s.set_quantum(quantum)?;
                    s.checkpoint(m, 1)?;
                    let checkpoint_count = s.kernel.as_ref().unwrap().checkpoints;
                    assert_eq!(checkpoint_count, 1);
                    if quantum == 64 {
                        assert_eq!(s.remaining, 63);
                    }
                    m.memory.store_u32(GuestAddr(0x1000), 73)?;
                    let before = m.ctx.clone();
                    let lease = Arc::clone(s.ram_lease.as_ref().unwrap());
                    p.stop(terminal.clone());
                    p.stop(Fault::NativeProcessUnavailable); // First terminal wins.
                    assert_eq!(s.checkpoint(m, 2), Err(terminal.clone()));
                    assert_eq!(s.kernel.as_ref().unwrap().checkpoints, checkpoint_count);
                    assert!(Arc::ptr_eq(s.ram_lease.as_ref().unwrap(), &lease));
                    assert!(lease.live.load(std::sync::atomic::Ordering::Acquire));
                    assert!(m.exclusive_single_thread);
                    assert_eq!(m.ctx.gpr, before.gpr);
                    assert_eq!(
                        (m.ctx.cr, m.ctx.xer, m.ctx.lr, m.ctx.ctr),
                        (before.cr, before.xer, before.lr, before.ctr)
                    );
                    assert_eq!(m.memory.load_u32(GuestAddr(0x1000))?, 73);
                    Err(terminal.clone())
                });
                assert_eq!(result, Err(terminal));
            }
            assert!(m.memory.regions().next().is_none());
            let (memory, kernel) = p.take_stopped_state().unwrap();
            assert_eq!(kernel.checkpoints, 1);
            assert_eq!(memory.load_u32(GuestAddr(0x1000)).unwrap(), 73);
        }
    }

    #[test]
    fn stopped_state_cannot_be_taken_while_a_released_session_is_in_host_work() {
        let p = process();
        let (released, is_released) = mpsc::channel();
        let (finish, finished) = mpsc::channel();
        let other = p.clone();
        let worker = thread::spawn(move || {
            let mut m = Machine::default();
            let result = other.lease(&mut m).unwrap().run(|m, s| {
                s.with_released(m, || {
                    released.send(()).unwrap();
                    finished.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok(())
                })
            });
            assert_eq!(result, Err(Fault::UntranslatedCode(42)));
        });
        is_released.recv_timeout(Duration::from_secs(5)).unwrap();
        p.stop(Fault::UntranslatedCode(42));
        assert!(p.take_stopped_state().is_err());
        finish.send(()).unwrap();
        worker.join().unwrap();
        assert!(p.take_stopped_state().is_ok());
    }
}
