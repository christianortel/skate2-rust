//! Real Rust threads with a gate before any compiled title entry is invoked.
//! The process coordinator owns and joins these threads outside its RAM lease.
use native_platform::thread::{AffinityChange, CurrentThread, DescriptionChange, PriorityChange};
use ppc_runtime::Fault;
use std::sync::{Arc, Mutex, mpsc};
use std::{io, thread};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostThreadPhase {
    Prepared,
    Suspended,
    Running,
    Exited,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostThreadExit {
    Returned(Result<u32, Fault>),
    CancelledBeforeEntry,
    Panicked,
}

enum Command {
    Resume,
    Cancel,
    Priority(i32, mpsc::SyncSender<io::Result<PriorityChange>>),
    Affinity(u32, mpsc::SyncSender<io::Result<AffinityChange>>),
    Description(String, mpsc::SyncSender<io::Result<DescriptionChange>>),
}

struct Shared {
    phase: Mutex<HostThreadPhase>,
    commands: mpsc::Sender<Command>,
    binding: CurrentThread,
    id: thread::ThreadId,
}

#[derive(Clone)]
pub struct HostThreadControl(Arc<Shared>);

fn unavailable() -> io::Error {
    io::Error::other("native thread lifecycle transition unavailable")
}

impl HostThreadControl {
    pub fn id(&self) -> thread::ThreadId {
        self.0.id
    }
    pub fn phase(&self) -> io::Result<HostThreadPhase> {
        self.0
            .phase
            .lock()
            .map(|phase| *phase)
            .map_err(|_| unavailable())
    }

    pub(crate) fn binding(&self) -> CurrentThread {
        self.0.binding.clone()
    }

    /// Called only after the owned object, thread state and outputs are published.
    #[cfg(test)]
    pub(crate) fn commit(&self) -> io::Result<()> {
        let mut phase = self.0.phase.lock().map_err(|_| unavailable())?;
        if *phase != HostThreadPhase::Prepared {
            return Err(unavailable());
        }
        *phase = HostThreadPhase::Suspended;
        Ok(())
    }

    pub(crate) fn commit_with<T>(
        &self,
        target: u32,
        action: impl FnOnce() -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let unavailable = || Fault::ServiceUnavailable { target };
        let mut phase = self.0.phase.lock().map_err(|_| unavailable())?;
        if *phase != HostThreadPhase::Prepared {
            return Err(unavailable());
        }
        let result = action()?;
        *phase = HostThreadPhase::Suspended;
        Ok(result)
    }

    /// Return the actual previous count for the admitted one-suspension policy.
    pub fn resume(&self) -> io::Result<u32> {
        let mut phase = self.0.phase.lock().map_err(|_| unavailable())?;
        match *phase {
            HostThreadPhase::Suspended => {
                self.0
                    .commands
                    .send(Command::Resume)
                    .map_err(|_| unavailable())?;
                *phase = HostThreadPhase::Running;
                Ok(1)
            }
            HostThreadPhase::Running => Ok(0),
            _ => Err(unavailable()),
        }
    }

    pub fn cancel_before_entry(&self) -> io::Result<()> {
        let mut phase = self.0.phase.lock().map_err(|_| unavailable())?;
        if !matches!(
            *phase,
            HostThreadPhase::Prepared | HostThreadPhase::Suspended
        ) {
            return Err(unavailable());
        }
        self.0
            .commands
            .send(Command::Cancel)
            .map_err(|_| unavailable())?;
        *phase = HostThreadPhase::Cancelled;
        Ok(())
    }

    pub(crate) fn set_priority_increment(&self, requested: i32) -> io::Result<PriorityChange> {
        let phase = self.0.phase.lock().map_err(|_| unavailable())?;
        if *phase != HostThreadPhase::Suspended {
            return Err(unavailable());
        }
        let (send, receive) = mpsc::sync_channel(1);
        self.0
            .commands
            .send(Command::Priority(requested, send))
            .map_err(|_| unavailable())?;
        // The child handles this command without the process lease or phase lock.
        receive.recv().map_err(|_| unavailable())?
    }

    pub(crate) fn set_affinity_mask(&self, mask: u32) -> io::Result<AffinityChange> {
        let phase = self.0.phase.lock().map_err(|_| unavailable())?;
        if *phase != HostThreadPhase::Suspended {
            return Err(unavailable());
        }
        let (send, receive) = mpsc::sync_channel(1);
        self.0
            .commands
            .send(Command::Affinity(mask, send))
            .map_err(|_| unavailable())?;
        receive.recv().map_err(|_| unavailable())?
    }

    pub(crate) fn set_description(&self, name: String) -> io::Result<DescriptionChange> {
        let phase = self.0.phase.lock().map_err(|_| unavailable())?;
        if *phase != HostThreadPhase::Suspended {
            return Err(unavailable());
        }
        let (send, receive) = mpsc::sync_channel(1);
        self.0
            .commands
            .send(Command::Description(name, send))
            .map_err(|_| unavailable())?;
        receive.recv().map_err(|_| unavailable())?
    }
}

#[must_use = "the process coordinator must retain and join every native title thread"]
pub struct HostThread {
    control: HostThreadControl,
    join: Option<thread::JoinHandle<HostThreadExit>>,
}

impl HostThread {
    /// The runner must acquire the coordinator's exclusive process lease before
    /// touching title RAM/kernel. Host stack size is separate from guest stack.
    pub fn spawn_suspended<F>(name: String, runner: F) -> io::Result<Self>
    where
        F: FnOnce() -> Result<u32, Fault> + Send + 'static,
    {
        if name.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "thread name contains NUL",
            ));
        }
        let (commands, receive) = mpsc::channel();
        let (ready, acknowledged) = mpsc::sync_channel(1);
        let join = thread::Builder::new().name(name).spawn(move || {
            let binding = CurrentThread::bind();
            let shared = Arc::new(Shared {
                phase: Mutex::new(HostThreadPhase::Prepared),
                commands,
                binding: binding.clone(),
                id: thread::current().id(),
            });
            if ready.send(HostThreadControl(Arc::clone(&shared))).is_err() {
                return HostThreadExit::CancelledBeforeEntry;
            }
            loop {
                match receive.recv() {
                    Ok(Command::Priority(requested, response)) => {
                        let _ = response.send(binding.set_priority_increment(requested));
                    }
                    Ok(Command::Affinity(mask, response)) => {
                        let _ = response.send(binding.set_affinity_mask(mask));
                    }
                    Ok(Command::Description(name, response)) => {
                        let _ = response.send(binding.set_description(&name));
                    }
                    Ok(Command::Cancel) | Err(_) => return HostThreadExit::CancelledBeforeEntry,
                    Ok(Command::Resume) => break,
                }
            }
            let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(runner)) {
                Ok(result) => HostThreadExit::Returned(result),
                Err(_) => HostThreadExit::Panicked,
            };
            if let Ok(mut phase) = shared.phase.lock() {
                *phase = HostThreadPhase::Exited;
            }
            result
        })?;
        match acknowledged.recv() {
            Ok(control) => Ok(Self {
                control,
                join: Some(join),
            }),
            Err(_) => {
                let _ = join.join();
                Err(unavailable())
            }
        }
    }

    pub fn control(&self) -> HostThreadControl {
        self.control.clone()
    }

    /// Release the process lease before joining a worker that may acquire it.
    pub fn join(mut self) -> io::Result<HostThreadExit> {
        self.join
            .take()
            .ok_or_else(unavailable)?
            .join()
            .map_err(|_| unavailable())
    }
}

impl Drop for HostThread {
    fn drop(&mut self) {
        if let Some(join) = self.join.take() {
            // A failed creation cannot leak a parked thread. Running threads are
            // never detached; coordinator shutdown must release RAM and wake all
            // workers before dropping their join owners.
            // Recover a poisoned gate only for teardown. A panic during commit
            // must not strand a real thread waiting forever before entry.
            {
                let mut phase = self
                    .control
                    .0
                    .phase
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if matches!(
                    *phase,
                    HostThreadPhase::Prepared | HostThreadPhase::Suspended
                ) {
                    let _ = self.control.0.commands.send(Command::Cancel);
                    *phase = HostThreadPhase::Cancelled;
                }
            }
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(windows)]
    #[test]
    fn parked_child_priority_commands_apply_and_restore_before_entry() {
        let parent = CurrentThread::bind();
        let before = parent.scheduling_state().unwrap();
        let host = HostThread::spawn_suspended("priority-two-gate".into(), || {
            assert_eq!(
                CurrentThread::bind()
                    .scheduling_state()
                    .unwrap()
                    .priority_increment,
                0
            );
            Ok(0)
        })
        .unwrap();
        let control = host.control();
        assert!(control.set_priority_increment(2).is_err());
        control.commit().unwrap();
        // Windows initializes a new thread at relative priority zero. Keep a
        // checked reset guard active through every assertion and error path.
        struct Reset(Option<HostThreadControl>);
        impl Drop for Reset {
            fn drop(&mut self) {
                if let Some(control) = self.0.take() {
                    control.set_priority_increment(0).unwrap();
                }
            }
        }
        let mut reset = Reset(Some(control.clone()));
        assert_eq!(
            control.set_priority_increment(2).unwrap(),
            PriorityChange {
                previous: 0,
                current: 2
            }
        );
        assert!(control.set_priority_increment(1).is_err());
        assert_eq!(
            control.set_priority_increment(2).unwrap(),
            PriorityChange {
                previous: 2,
                current: 2
            }
        );
        assert_eq!(
            control.set_priority_increment(0).unwrap(),
            PriorityChange {
                previous: 2,
                current: 0
            }
        );
        reset.0 = None;
        control.resume().unwrap();
        assert!(control.set_priority_increment(2).is_err());
        assert_eq!(host.join().unwrap(), HostThreadExit::Returned(Ok(0)));
        assert!(control.set_priority_increment(2).is_err());
        assert_eq!(parent.scheduling_state().unwrap(), before);
    }

    #[test]
    fn actual_thread_cannot_enter_until_commit_and_resume() {
        let count = Arc::new(AtomicUsize::new(0));
        let child_count = Arc::clone(&count);
        let (entered, observed) = mpsc::sync_channel(1);
        let (finish, finished) = mpsc::sync_channel(1);
        let parent = thread::current().id();
        let host = HostThread::spawn_suspended("title-gate-test".into(), move || {
            assert_ne!(thread::current().id(), parent);
            child_count.fetch_add(1, Ordering::SeqCst);
            entered.send(()).unwrap();
            finished.recv().unwrap();
            Ok(73)
        })
        .unwrap();
        let control = host.control();
        assert!(control.binding().ensure_current().is_err());
        assert_eq!(control.phase().unwrap(), HostThreadPhase::Prepared);
        assert!(control.resume().is_err());
        assert_eq!(count.load(Ordering::SeqCst), 0);
        control.commit().unwrap();
        assert!(observed.try_recv().is_err());
        assert_eq!(control.resume().unwrap(), 1);
        observed.recv().unwrap();
        assert_eq!(control.resume().unwrap(), 0);
        finish.send(()).unwrap();
        assert_eq!(host.join().unwrap(), HostThreadExit::Returned(Ok(73)));
        assert_eq!(control.phase().unwrap(), HostThreadPhase::Exited);
        assert!(control.resume().is_err());
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn dropped_prepared_and_suspended_threads_never_run_title_code() {
        let count = Arc::new(AtomicUsize::new(0));
        for commit in [false, true] {
            let child_count = Arc::clone(&count);
            let host = HostThread::spawn_suspended("title-cancel-test".into(), move || {
                child_count.fetch_add(1, Ordering::SeqCst);
                Ok(0)
            })
            .unwrap();
            let control = host.control();
            if commit {
                control.commit().unwrap();
            }
            drop(host);
            assert_eq!(control.phase().unwrap(), HostThreadPhase::Cancelled);
        }
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn worker_fault_and_panic_are_joined_as_real_outcomes() {
        for panic in [false, true] {
            let host = HostThread::spawn_suspended("title-fault-test".into(), move || {
                assert!(!panic, "intentional lifecycle test panic");
                Err(Fault::UnsupportedTarget(0x1234))
            })
            .unwrap();
            host.control.commit().unwrap();
            host.control.resume().unwrap();
            let exit = host.join().unwrap();
            assert_eq!(
                exit,
                if panic {
                    HostThreadExit::Panicked
                } else {
                    HostThreadExit::Returned(Err(Fault::UnsupportedTarget(0x1234)))
                }
            );
        }
    }

    #[test]
    fn panic_during_staged_commit_cancels_and_joins_the_parked_thread() {
        let host = HostThread::spawn_suspended("poisoned-staged-child".into(), || {
            panic!("title entry must not run")
        })
        .unwrap();
        let control = host.control();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<(), Fault> =
                control.commit_with(0x1234, || panic!("intentional staged-commit panic"));
        }));
        assert!(panic.is_err());
        drop(host);
    }
}
