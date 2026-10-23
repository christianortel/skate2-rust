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

    /// The reached title request is increment zero. Other priority policies
    /// are intentionally absent; this calls the OS and verifies the result.
    pub fn set_normal_priority(&self) -> io::Result<PriorityChange> {
        self.ensure_current()?;
        platform::set_normal_priority()
    }

    pub fn set_affinity_mask(&self, requested: u32) -> io::Result<AffinityChange> {
        self.ensure_current()?;
        platform::set_affinity_mask(requested)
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
    use windows_sys::Win32::System::{
        SystemInformation::GROUP_AFFINITY,
        Threading::{
            GetActiveProcessorGroupCount, GetCurrentProcess, GetCurrentThread, GetPriorityClass,
            GetProcessAffinityMask, GetThreadGroupAffinity, GetThreadPriority,
            NORMAL_PRIORITY_CLASS, SetThreadAffinityMask, SetThreadPriority,
        },
    };

    fn unsupported(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, message)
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

    pub(super) fn set_normal_priority() -> io::Result<PriorityChange> {
        let previous = priority()?;
        write_priority(0)?;
        match priority() {
            Ok(0) => Ok(PriorityChange {
                previous,
                current: 0,
            }),
            result => {
                write_priority(previous)?;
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
    pub(super) fn set_normal_priority() -> io::Result<PriorityChange> {
        Err(unsupported())
    }
    pub(super) fn set_affinity_mask(_: u32) -> io::Result<AffinityChange> {
        Err(unsupported())
    }
    pub(super) fn restore(_: SchedulingState) -> io::Result<()> {
        Err(unsupported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binding_rejects_use_from_another_native_thread() {
        let bound = CurrentThread::bind();
        std::thread::spawn(move || {
            assert_eq!(
                bound.ensure_current().unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            assert!(bound.set_normal_priority().is_err());
            assert!(bound.set_affinity_mask(1).is_err());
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
