//! Current-thread scheduling and owned Windows child-thread priority handles.
//! Windows affinity bit n names logical processor n in the sole processor group.
//! Other groups, non-Windows hosts, and unrepresentable masks fail explicitly.
use std::{io, thread::ThreadId};

#[derive(Clone, Debug)]
pub struct CurrentThread {
    owner: ThreadId,
}

/// A real owned Windows handle captured on its target Rust thread. Clones share
/// ownership and serialize priority operations; no pseudo handle crosses threads.
#[derive(Clone)]
pub struct ThreadPriorityHandle {
    native: platform::PriorityHandle,
}

impl std::fmt::Debug for ThreadPriorityHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadPriorityHandle")
            .finish_non_exhaustive()
    }
}

impl ThreadPriorityHandle {
    /// Duplicate this executing thread's pseudo handle into a noninheritable
    /// owned handle before sharing it with the parent. Other hosts fail explicitly.
    pub fn bind_current() -> io::Result<Self> {
        Ok(Self {
            native: platform::bind_current_priority()?,
        })
    }

    /// Apply a reached increment to the captured live target, even while it is
    /// running. The actual prior and read-back increments form the receipt.
    pub fn set_priority_increment(&self, requested: i32) -> io::Result<PriorityChange> {
        validate_priority_increment(requested)?;
        platform::set_owned_priority(&self.native, requested)
    }
}

fn validate_priority_increment(requested: i32) -> io::Result<()> {
    if !matches!(requested, 0 | 2) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native thread priority supports only reached increments zero and two",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchedulingState {
    pub priority_increment: i32,
    pub affinity_mask: u32,
    pub process_affinity_mask: u32,
    pub processor_group: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriorityChange {
    pub previous: i32,
    pub current: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AffinityChange {
    pub previous: u32,
    pub current: u32,
    pub process_mask: u32,
    pub processor_group: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DescriptionChange {
    pub previous: String,
    pub current: String,
}

impl CurrentThread {
    pub fn bind() -> Self {
        Self {
            owner: std::thread::current().id(),
        }
    }

    pub fn ensure_current(&self) -> io::Result<()> {
        if self.owner != std::thread::current().id() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "native thread binding used on another Rust thread",
            ));
        }
        Ok(())
    }

    pub fn scheduling_state(&self) -> io::Result<SchedulingState> {
        self.ensure_current()?;
        platform::state()
    }

    /// Preserve the original normal-priority API for callers requesting zero.
    pub fn set_normal_priority(&self) -> io::Result<PriorityChange> {
        self.set_priority_increment(0)
    }

    /// Apply the reached unsaturated increments relative to a normal process.
    /// Other increments and process classes remain explicitly unsupported.
    pub fn set_priority_increment(&self, requested: i32) -> io::Result<PriorityChange> {
        self.ensure_current()?;
        validate_priority_increment(requested)?;
        platform::set_priority_increment(requested)
    }

    pub fn set_affinity_mask(&self, requested: u32) -> io::Result<AffinityChange> {
        self.ensure_current()?;
        platform::set_affinity_mask(requested)
    }

    pub fn description(&self) -> io::Result<String> {
        self.ensure_current()?;
        platform::description()
    }

    /// Update the executing thread's real Windows description and read it back.
    pub fn set_description(&self, requested: &str) -> io::Result<DescriptionChange> {
        self.ensure_current()?;
        if requested.contains('\0') || requested.encode_utf16().count() > 32767 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid native thread description",
            ));
        }
        platform::set_description(requested)
    }

    /// Restore the real prior state at scope exit, including unwinding. A
    /// caller needing a checked restoration calls `restore` before exit.
    /// The guard cannot move to a different thread.
    pub fn scheduling_guard(&self) -> io::Result<SchedulingGuard> {
        Ok(SchedulingGuard {
            binding: self.clone(),
            prior: self.scheduling_state()?,
            active: true,
            same_thread: std::marker::PhantomData,
        })
    }
}

pub struct SchedulingGuard {
    binding: CurrentThread,
    prior: SchedulingState,
    active: bool,
    same_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl SchedulingGuard {
    pub fn restore(&mut self) -> io::Result<()> {
        if self.active {
            self.binding.ensure_current()?;
            platform::restore(self.prior)?;
            self.active = false;
        }
        Ok(())
    }
}

impl Drop for SchedulingGuard {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("native thread scheduling restoration failed: {error}");
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        sync::{Arc, Mutex},
    };
    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
        WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::{
        SystemInformation::GROUP_AFFINITY,
        Threading::{
            GetActiveProcessorGroupCount, GetCurrentProcess, GetCurrentThread, GetPriorityClass,
            GetProcessAffinityMask, GetThreadDescription, GetThreadGroupAffinity,
            GetThreadPriority, NORMAL_PRIORITY_CLASS, SetThreadAffinityMask, SetThreadDescription,
            SetThreadPriority, WaitForSingleObject,
        },
    };

    fn unsupported(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, message)
    }

    #[derive(Clone)]
    pub(super) struct PriorityHandle {
        inner: Arc<PriorityHandleState>,
    }

    struct PriorityHandleState {
        handle: OwnedHandle,
        operation: Mutex<()>,
    }

    fn ensure_alive(handle: HANDLE) -> io::Result<()> {
        // SAFETY: the borrowed handle is kept alive by its OwnedHandle/Arc for
        // this entire call. A zero timeout only observes thread termination.
        match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_TIMEOUT => Ok(()),
            WAIT_OBJECT_0 => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "native priority target thread has exited",
            )),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("unexpected native thread wait result")),
        }
    }

    pub(super) fn bind_current_priority() -> io::Result<PriorityHandle> {
        let mut duplicate = std::ptr::null_mut();
        // SAFETY: current-process pseudo handles and the executing thread's
        // pseudo handle are used only here. DuplicateHandle converts the thread
        // pseudo handle into an independently owned, noninheritable real handle.
        if unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentThread(),
                GetCurrentProcess(),
                &mut duplicate,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if duplicate.is_null() || duplicate == INVALID_HANDLE_VALUE {
            return Err(io::Error::other(
                "native thread duplication returned invalid handle",
            ));
        }
        // SAFETY: successful duplication returned a fresh real handle. Ownership
        // transfers exactly once into std's closing RAII type, including errors
        // below. It is never converted to a guest pointer or exposed publicly.
        let handle = unsafe { OwnedHandle::from_raw_handle(duplicate) };
        ensure_alive(handle.as_raw_handle())?;
        priority_for(handle.as_raw_handle())?;
        Ok(PriorityHandle {
            inner: Arc::new(PriorityHandleState {
                handle,
                operation: Mutex::new(()),
            }),
        })
    }

    pub(super) fn set_owned_priority(
        binding: &PriorityHandle,
        requested: i32,
    ) -> io::Result<PriorityChange> {
        let _operation = binding
            .inner
            .operation
            .lock()
            .map_err(|_| io::Error::other("native priority operation lock poisoned"))?;
        let handle = binding.inner.handle.as_raw_handle();
        ensure_alive(handle)?;
        let change = set_priority_for(handle, requested)?;
        ensure_alive(handle)?;
        Ok(change)
    }

    fn check_hresult(code: i32) -> io::Result<()> {
        if code < 0 {
            Err(io::Error::other(format!(
                "native thread description HRESULT 0x{:08x}",
                code as u32
            )))
        } else {
            Ok(())
        }
    }

    struct DescriptionAllocation(*mut u16);
    impl Drop for DescriptionAllocation {
        fn drop(&mut self) {
            // SAFETY: this allocation was returned by successful GetThreadDescription;
            // Microsoft requires LocalFree, exactly once after all reads finish.
            let result = unsafe { LocalFree(self.0.cast()) };
            if !result.is_null() {
                eprintln!("native thread description LocalFree failed");
            }
        }
    }

    pub(super) fn description() -> io::Result<String> {
        let mut pointer = std::ptr::null_mut();
        // SAFETY: fresh current-thread pseudo handle and aligned writable output.
        // On success the OS supplies an owned NUL-terminated UTF-16 allocation.
        check_hresult(unsafe { GetThreadDescription(GetCurrentThread(), &mut pointer) })?;
        if pointer.is_null() {
            return Err(io::Error::other("native thread description returned null"));
        }
        let allocation = DescriptionAllocation(pointer);
        let mut length = 0;
        while length < 32768 {
            // SAFETY: successful API contract guarantees a NUL-terminated allocation;
            // no reads occur after its terminator or after the guard frees it.
            if unsafe { *allocation.0.add(length) } == 0 {
                // SAFETY: every element of this prefix was read before the terminator.
                let wide = unsafe { std::slice::from_raw_parts(allocation.0, length) };
                return String::from_utf16(wide).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "native thread description is invalid UTF-16",
                    )
                });
            }
            length += 1;
        }
        Err(unsupported(
            "native thread description exceeds bounded policy",
        ))
    }

    fn write_description(value: &str) -> io::Result<()> {
        let wide: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
        // SAFETY: borrowed live NUL-terminated UTF-16 buffer and this thread's
        // fresh pseudo handle. Windows copies the text; it retains no pointer.
        check_hresult(unsafe { SetThreadDescription(GetCurrentThread(), wide.as_ptr()) })
    }

    pub(super) fn set_description(requested: &str) -> io::Result<DescriptionChange> {
        let previous = description()?;
        write_description(requested)?;
        match description() {
            Ok(current) if current == requested => Ok(DescriptionChange { previous, current }),
            result => {
                write_description(&previous)?;
                Err(result.err().unwrap_or_else(|| {
                    io::Error::other("OS did not retain requested thread description")
                }))
            }
        }
    }

    fn priority_for(handle: HANDLE) -> io::Result<i32> {
        // SAFETY: all callers provide this process's current-thread pseudo
        // handle or a borrowed, owned duplicate captured in this process.
        let class = unsafe { GetPriorityClass(GetCurrentProcess()) };
        if class == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the caller retains the borrowed thread handle throughout.
        let value = unsafe { GetThreadPriority(handle) };
        if value == i32::MAX {
            return Err(io::Error::last_os_error());
        }
        if class != NORMAL_PRIORITY_CLASS || !(-2..=2).contains(&value) {
            return Err(unsupported(
                "native priority adapter requires normal process class and unsaturated -2..2 thread increment",
            ));
        }
        Ok(value)
    }

    fn priority() -> io::Result<i32> {
        // SAFETY: pseudo handle remains confined to this synchronous call.
        priority_for(unsafe { GetCurrentThread() })
    }

    pub(super) fn state() -> io::Result<SchedulingState> {
        let priority_increment = priority()?;
        // SAFETY: scalar query has no pointer arguments or ownership transfer.
        if unsafe { GetActiveProcessorGroupCount() } != 1 {
            return Err(unsupported(
                "native affinity adapter requires exactly one processor group",
            ));
        }
        let mut group = GROUP_AFFINITY::default();
        let mut process_mask = 0usize;
        let mut system_mask = 0usize;
        // SAFETY: valid live current-thread/process pseudo handles and aligned
        // writable buffers of the bindings' exact ABI types. Buffers are read
        // only after their respective calls report success.
        if unsafe { GetThreadGroupAffinity(GetCurrentThread(), &mut group) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe {
            GetProcessAffinityMask(GetCurrentProcess(), &mut process_mask, &mut system_mask)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if group.Group != 0
            || group.Mask == 0
            || process_mask == 0
            || group.Mask & !process_mask != 0
            || process_mask & !system_mask != 0
        {
            return Err(unsupported(
                "native affinity group or masks are inconsistent",
            ));
        }
        let affinity_mask = u32::try_from(group.Mask).map_err(|_| {
            unsupported("native prior affinity does not fit the title's 32-bit output")
        })?;
        let process_affinity_mask = u32::try_from(process_mask).map_err(|_| {
            unsupported("native process affinity exceeds the supported 32-bit policy")
        })?;
        Ok(SchedulingState {
            priority_increment,
            affinity_mask,
            process_affinity_mask,
            processor_group: group.Group,
        })
    }

    fn write_priority_for(handle: HANDLE, value: i32) -> io::Result<()> {
        // SAFETY: caller retains a valid thread handle and has checked normal
        // process class and the requested/prior unsaturated increment.
        if unsafe { SetThreadPriority(handle, value) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn write_priority(value: i32) -> io::Result<()> {
        // SAFETY: pseudo handle is used only in this synchronous operation.
        write_priority_for(unsafe { GetCurrentThread() }, value)
    }

    fn write_affinity(mask: usize) -> io::Result<usize> {
        // SAFETY: only the executing thread is affected. OS validates the mask;
        // the call does not transfer ownership and returns its actual old mask.
        let previous = unsafe { SetThreadAffinityMask(GetCurrentThread(), mask) };
        if previous == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(previous)
    }

    pub(super) fn set_priority_increment(requested: i32) -> io::Result<PriorityChange> {
        // SAFETY: pseudo handle is used only in this synchronous operation.
        set_priority_for(unsafe { GetCurrentThread() }, requested)
    }

    fn set_priority_for(handle: HANDLE, requested: i32) -> io::Result<PriorityChange> {
        validate_priority_increment(requested)?;
        let previous = priority_for(handle)?;
        write_priority_for(handle, requested)?;
        match priority_for(handle) {
            Ok(current) if current == requested => Ok(PriorityChange { previous, current }),
            result => {
                write_priority_for(handle, previous)?;
                if priority_for(handle)? != previous {
                    return Err(io::Error::other(
                        "native thread priority rollback did not match captured state",
                    ));
                }
                Err(result.err().unwrap_or_else(|| {
                    io::Error::other("OS did not retain requested native thread priority")
                }))
            }
        }
    }

    pub(super) fn set_affinity_mask(requested: u32) -> io::Result<AffinityChange> {
        let before = state()?;
        if requested == 0 || requested & !before.process_affinity_mask != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "requested native thread affinity is empty or unavailable",
            ));
        }
        let previous = write_affinity(requested as usize)?;
        let after = state();
        if previous != before.affinity_mask as usize
            || !after
                .as_ref()
                .is_ok_and(|value| value.affinity_mask == requested && value.processor_group == 0)
        {
            write_affinity(previous)?;
            return Err(after.err().unwrap_or_else(|| {
                io::Error::other("native affinity changed during the observed operation")
            }));
        }
        Ok(AffinityChange {
            previous: before.affinity_mask,
            current: requested,
            process_mask: before.process_affinity_mask,
            processor_group: 0,
        })
    }

    pub(super) fn restore(prior: SchedulingState) -> io::Result<()> {
        // Both operations are attempted even if one fails. The guard retains
        // ownership on failure so Drop can retry without claiming restoration.
        let p = write_priority(prior.priority_increment);
        let a = write_affinity(prior.affinity_mask as usize);
        p?;
        a?;
        let current = state()?;
        if current.priority_increment != prior.priority_increment
            || current.affinity_mask != prior.affinity_mask
        {
            return Err(io::Error::other(
                "native scheduling restoration did not match captured state",
            ));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    #[derive(Clone)]
    pub(super) struct PriorityHandle;
    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "native thread scheduling currently requires Windows",
        )
    }
    pub(super) fn state() -> io::Result<SchedulingState> {
        Err(unsupported())
    }
    pub(super) fn bind_current_priority() -> io::Result<PriorityHandle> {
        Err(unsupported())
    }
    pub(super) fn set_owned_priority(_: &PriorityHandle, _: i32) -> io::Result<PriorityChange> {
        Err(unsupported())
    }
    pub(super) fn set_priority_increment(_: i32) -> io::Result<PriorityChange> {
        Err(unsupported())
    }
    pub(super) fn set_affinity_mask(_: u32) -> io::Result<AffinityChange> {
        Err(unsupported())
    }
    pub(super) fn restore(_: SchedulingState) -> io::Result<()> {
        Err(unsupported())
    }
    pub(super) fn description() -> io::Result<String> {
        Err(unsupported())
    }
    pub(super) fn set_description(_: &str) -> io::Result<DescriptionChange> {
        Err(unsupported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn owned_child_priority_changes_read_actual_target_and_preserve_parent() {
        use std::sync::mpsc;
        let parent = CurrentThread::bind();
        let parent_before = parent.scheduling_state().unwrap();
        let (published, handle) = mpsc::channel();
        let (query, commands) = mpsc::channel();
        let (observed, values) = mpsc::channel();
        let child = std::thread::spawn(move || {
            let current = CurrentThread::bind();
            let mut guard = current.scheduling_guard().unwrap();
            current.set_normal_priority().unwrap();
            published
                .send(ThreadPriorityHandle::bind_current().unwrap())
                .unwrap();
            while commands.recv().unwrap() {
                observed
                    .send(current.scheduling_state().unwrap().priority_increment)
                    .unwrap();
            }
            guard.restore().unwrap();
        });
        let owned = handle.recv().unwrap();
        assert_eq!(
            owned.set_priority_increment(0).unwrap(),
            PriorityChange {
                previous: 0,
                current: 0
            }
        );
        assert_eq!(
            owned.set_priority_increment(2).unwrap(),
            PriorityChange {
                previous: 0,
                current: 2
            }
        );
        query.send(true).unwrap();
        assert_eq!(values.recv().unwrap(), 2);
        for invalid in [-16, -2, -1, 1, 3, 15, 16, i32::MAX] {
            assert_eq!(
                owned.set_priority_increment(invalid).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
        }
        query.send(true).unwrap();
        assert_eq!(values.recv().unwrap(), 2);
        assert_eq!(
            owned.set_priority_increment(0).unwrap(),
            PriorityChange {
                previous: 2,
                current: 0
            }
        );
        query.send(true).unwrap();
        assert_eq!(values.recv().unwrap(), 0);
        assert_eq!(parent.scheduling_state().unwrap(), parent_before);
        query.send(false).unwrap();
        child.join().unwrap();
        assert_eq!(
            owned.set_priority_increment(0).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(parent.scheduling_state().unwrap(), parent_before);
    }

    #[cfg(windows)]
    #[test]
    fn owned_priority_clone_retains_target_and_rejects_exited_thread() {
        use std::sync::mpsc;
        let (published, received) = mpsc::channel();
        let (finish, done) = mpsc::channel();
        let child = std::thread::spawn(move || {
            let handle = ThreadPriorityHandle::bind_current().unwrap();
            published.send(handle.clone()).unwrap();
            drop(handle); // Child's original ownership is gone while it stays alive.
            done.recv().unwrap();
        });
        let first = received.recv().unwrap();
        let second = first.clone();
        drop(first); // The final shared owner still targets the actual child.
        assert_eq!(second.set_priority_increment(0).unwrap().current, 0);
        assert_eq!(
            second.set_priority_increment(2).unwrap(),
            PriorityChange {
                previous: 0,
                current: 2
            }
        );
        assert_eq!(
            second.set_priority_increment(0).unwrap(),
            PriorityChange {
                previous: 2,
                current: 0
            }
        );
        assert_eq!(format!("{second:?}"), "ThreadPriorityHandle { .. }");
        finish.send(()).unwrap();
        child.join().unwrap();
        let retained = second.clone();
        drop(second);
        assert_eq!(
            retained.set_priority_increment(2).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        // Dropping this last owner closes the duplicate through OwnedHandle.
        drop(retained);
    }

    #[cfg(not(windows))]
    #[test]
    fn owned_priority_binding_is_explicitly_unavailable_on_other_hosts() {
        assert_eq!(
            ThreadPriorityHandle::bind_current().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }
    #[cfg(windows)]
    #[test]
    fn reached_priority_two_uses_real_relative_priority_and_restores_on_unwind() {
        let parent = CurrentThread::bind();
        let parent_before = parent.scheduling_state().unwrap();
        std::thread::spawn(|| {
            let bound = CurrentThread::bind();
            let before = bound.scheduling_state().unwrap();
            let mut guard = bound.scheduling_guard().unwrap();
            bound.set_normal_priority().unwrap();
            assert_eq!(
                bound.set_priority_increment(2).unwrap(),
                PriorityChange {
                    previous: 0,
                    current: 2
                }
            );
            let raised = bound.scheduling_state().unwrap();
            assert_eq!(raised.priority_increment, 2);
            assert_eq!(raised.affinity_mask, before.affinity_mask);
            for invalid in [-16, -2, -1, 1, 3, 15, 16, i32::MAX] {
                assert!(bound.set_priority_increment(invalid).is_err());
                assert_eq!(bound.scheduling_state().unwrap(), raised);
            }
            assert_eq!(
                bound.set_normal_priority().unwrap(),
                PriorityChange {
                    previous: 2,
                    current: 0
                }
            );
            guard.restore().unwrap();
            assert_eq!(bound.scheduling_state().unwrap(), before);
            let unwind = std::panic::catch_unwind(|| {
                let _restore = bound.scheduling_guard().unwrap();
                bound.set_priority_increment(2).unwrap();
                panic!("exercise priority-two restoration");
            });
            assert!(unwind.is_err());
            assert_eq!(bound.scheduling_state().unwrap(), before);
        })
        .join()
        .unwrap();
        assert_eq!(parent.scheduling_state().unwrap(), parent_before);
    }

    #[cfg(windows)]
    #[test]
    fn real_description_round_trip_rejects_nul_and_changes_only_bound_worker() {
        let parent = CurrentThread::bind();
        let before = parent.description().unwrap();
        std::thread::spawn(|| {
            struct Restore {
                binding: CurrentThread,
                text: String,
            }
            impl Drop for Restore {
                fn drop(&mut self) {
                    self.binding.set_description(&self.text).unwrap();
                }
            }
            let binding = CurrentThread::bind();
            let _restore = Restore {
                text: binding.description().unwrap(),
                binding: binding.clone(),
            };
            let first = binding
                .set_description("Skate2 load_thread \u{03bb}")
                .unwrap();
            assert_eq!(first.previous, _restore.text);
            assert_eq!(first.current, "Skate2 load_thread \u{03bb}");
            assert_eq!(binding.description().unwrap(), first.current);
            assert_eq!(
                binding.set_description("bad\0name").unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            assert!(binding.set_description(&"x".repeat(32768)).is_err());
            assert_eq!(binding.description().unwrap(), first.current);
            assert_eq!(binding.set_description("").unwrap().previous, first.current);
            assert_eq!(binding.description().unwrap(), "");
        })
        .join()
        .unwrap();
        assert_eq!(parent.description().unwrap(), before);
    }
    #[test]
    fn binding_rejects_use_from_another_native_thread() {
        let bound = CurrentThread::bind();
        std::thread::spawn(move || {
            assert_eq!(
                bound.ensure_current().unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            assert!(bound.set_normal_priority().is_err());
            assert!(bound.set_priority_increment(2).is_err());
            assert!(bound.set_affinity_mask(1).is_err());
            assert!(bound.description().is_err());
            assert!(bound.set_description("foreign").is_err());
        })
        .join()
        .unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn actual_thread_changes_are_verified_and_restored_including_unwind() {
        std::thread::spawn(|| {
            let bound = CurrentThread::bind();
            let before = bound.scheduling_state().unwrap();
            let mask = before.process_affinity_mask & before.process_affinity_mask.wrapping_neg();
            let mut guard = bound.scheduling_guard().unwrap();
            let priority = bound.set_normal_priority().unwrap();
            assert_eq!(priority.previous, before.priority_increment);
            assert_eq!(priority.current, 0);
            let affinity = bound.set_affinity_mask(mask).unwrap();
            assert_eq!(affinity.previous, before.affinity_mask);
            assert_eq!(bound.scheduling_state().unwrap().affinity_mask, mask);
            assert!(bound.set_affinity_mask(0).is_err());
            assert_eq!(bound.scheduling_state().unwrap().affinity_mask, mask);
            guard.restore().unwrap();
            assert_eq!(bound.scheduling_state().unwrap(), before);
            let result = std::panic::catch_unwind(|| {
                let _restore = bound.scheduling_guard().unwrap();
                bound.set_affinity_mask(mask).unwrap();
                panic!("exercise scheduling guard unwind");
            });
            assert!(result.is_err());
            assert_eq!(bound.scheduling_state().unwrap(), before);
        })
        .join()
        .unwrap();
    }
}
