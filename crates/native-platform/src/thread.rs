//! Scheduling operations confined to the Rust thread that created the binding.
//! Windows affinity bit n names logical processor n in the sole processor group.
//! Other groups, non-Windows hosts, and unrepresentable masks fail explicitly.
use std::{io, thread::ThreadId};

#[derive(Clone, Debug)]
pub struct CurrentThread {
    owner: ThreadId,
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
        if !matches!(requested, 0 | 2) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native thread priority supports only reached increments zero and two",
            ));
        }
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
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::System::{
        SystemInformation::GROUP_AFFINITY,
        Threading::{
            GetActiveProcessorGroupCount, GetCurrentProcess, GetCurrentThread, GetPriorityClass,
            GetProcessAffinityMask, GetThreadDescription, GetThreadGroupAffinity,
            GetThreadPriority, NORMAL_PRIORITY_CLASS, SetThreadAffinityMask, SetThreadDescription,
            SetThreadPriority,
        },
    };

    fn unsupported(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, message)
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

    fn priority() -> io::Result<i32> {
        // SAFETY: fresh pseudo handles designate this calling thread/process;
        // they are never stored, transferred, closed, or exposed to game code.
        let (class, value) = unsafe {
            (
                GetPriorityClass(GetCurrentProcess()),
                GetThreadPriority(GetCurrentThread()),
            )
        };
        if class == 0 || value == i32::MAX {
            return Err(io::Error::last_os_error());
        }
        if class != NORMAL_PRIORITY_CLASS || !(-2..=2).contains(&value) {
            return Err(unsupported(
                "native priority adapter requires normal process class and unsaturated -2..2 thread increment",
            ));
        }
        Ok(value)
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

    fn write_priority(value: i32) -> io::Result<()> {
        // SAFETY: this is the executing thread's live pseudo handle; only a
        // previously checked normal-class, unsaturated increment is supplied.
        if unsafe { SetThreadPriority(GetCurrentThread(), value) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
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
        let previous = priority()?;
        write_priority(requested)?;
        match priority() {
            Ok(current) if current == requested => Ok(PriorityChange { previous, current }),
            result => {
                write_priority(previous)?;
                if priority()? != previous {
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
    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "native thread scheduling currently requires Windows",
        )
    }
    pub(super) fn state() -> io::Result<SchedulingState> {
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
