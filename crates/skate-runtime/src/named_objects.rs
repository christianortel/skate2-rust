//! Rust-owned title synchronization objects under an exclusive process lease.
//! Handles are opaque guest values, never host handles or guest object pointers.
//! Retained event/timer/semaphore waits require a native process frontend. Alert delivery,
//! periodic timers and other namespaces remain absent.
use crate::timer::{NativeTimer, TimerArmReceipt, TimerScheduleSnapshot, TimerWaitPoll};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SUCCESS: u32 = 0;
const TIMEOUT: u32 = 0x102;
const NAME_EXISTS: u32 = 0x4000_0000;
const INVALID_HANDLE: u32 = 0xc000_0008;
const MUTANT_NOT_OWNED: u32 = 0xc000_0046;
const LIMIT: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind")]
pub enum ObjectState {
    Mutant {
        owner: Option<u32>,
        recursion: u32,
    },
    Semaphore {
        count: u32,
        maximum: u32,
    },
    /// Native-owned event state; the process frontend parks retained waiters.
    Event {
        manual_reset: bool,
        signaled: bool,
    },
    /// NotificationTimer state backed by an owned checked native deadline.
    Timer {
        manual_reset: bool,
        signaled: bool,
        armed: bool,
    },
    /// The existing startup thread stays alive independently of its handles.
    Thread {
        address: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NamedObject {
    pub id: u32,
    pub name: Option<String>,
    pub state: ObjectState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ObjectHandle {
    pub handle: u32,
    pub object_id: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EventSignalReceipt {
    pub handle: u32,
    pub object_id: u32,
    pub manual_reset: bool,
    pub previously_signaled: bool,
    pub resulting_signaled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_wait_id: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SemaphoreReleaseReceipt {
    pub handle: u32,
    pub object_id: u32,
    pub released: u32,
    pub previous_count: u32,
    pub resulting_count: u32,
    pub maximum: u32,
    pub granted_wait_ids: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NamedObjectsSnapshot {
    pub thread: u32,
    pub next_object_id: u32,
    pub next_handle: u32,
    pub objects: Vec<NamedObject>,
    pub handles: Vec<ObjectHandle>,
    pub transitions: Vec<ObjectTransition>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_event_waits: Vec<PendingEventWait>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_timer_waits: Vec<PendingTimerWait>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_semaphore_waits: Vec<PendingSemaphoreWait>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub timer_schedules: Vec<TimerScheduleSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PendingEventWait {
    pub id: u64,
    pub object_id: u32,
    pub handle: u32,
    pub thread: u32,
    #[serde(skip_serializing_if = "event_wait_not_granted")]
    pub granted: bool,
}

fn event_wait_not_granted(granted: &bool) -> bool {
    !granted
}

/// Non-cloneable reference to a retained event, independent of its handle.
/// A terminal process keeps pending tickets incomplete until kernel teardown.
pub(super) struct RetainedEventWait {
    identity: Arc<()>,
    id: u64,
}

impl RetainedEventWait {
    pub(super) fn id(&self) -> u64 {
        self.id
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PendingSemaphoreWait {
    pub id: u64,
    pub object_id: u32,
    pub handle: u32,
    pub thread: u32,
    #[serde(skip_serializing_if = "event_wait_not_granted")]
    pub granted: bool,
    // A native monotonic instant has no portable serialized representation.
    // The original timeout pointer remains in the audited service arguments.
    #[serde(skip)]
    deadline: Option<Instant>,
}

/// A single permit reservation bound to one registry, caller and object.
/// Closing its guest handle does not drop this retained object reference.
pub(super) struct RetainedSemaphoreWait {
    identity: Arc<()>,
    id: u64,
    deadline: Option<Instant>,
}

impl RetainedSemaphoreWait {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PendingTimerWait {
    pub id: u64,
    pub object_id: u32,
    pub handle: u32,
    pub thread: u32,
}

/// A retained identity, not a cached generation/deadline or reusable handle.
pub(super) struct RetainedTimerWait {
    identity: Arc<()>,
    id: u64,
}

struct OwnedTimerSchedule {
    object_id: u32,
    timer: NativeTimer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ObjectTransition {
    pub operation: &'static str,
    pub handle: u32,
    pub object_id: u32,
    pub resulting_state: ObjectState,
    pub remaining_handles: usize,
    pub destroyed: bool,
}

pub struct NativeNamedObjects {
    thread: u32,
    child_threads: Vec<u32>,
    objects: Vec<NamedObject>,
    handles: Vec<ObjectHandle>,
    next_object: u32,
    next_handle: u32,
    transitions: Vec<ObjectTransition>,
    identity: Arc<()>,
    next_wait: u64,
    pending_event_waits: Vec<PendingEventWait>,
    pending_timer_waits: Vec<PendingTimerWait>,
    pending_semaphore_waits: Vec<PendingSemaphoreWait>,
    timer_schedules: Vec<OwnedTimerSchedule>,
}

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

impl NativeNamedObjects {
    pub fn new(initial_thread: u32) -> Self {
        Self {
            thread: initial_thread,
            child_threads: Vec::new(),
            objects: Vec::new(),
            handles: Vec::new(),
            next_object: 1,
            next_handle: 0x4000_0000,
            transitions: Vec::new(),
            identity: Arc::new(()),
            next_wait: 1,
            pending_event_waits: Vec::new(),
            pending_timer_waits: Vec::new(),
            pending_semaphore_waits: Vec::new(),
            timer_schedules: Vec::new(),
        }
    }

    pub fn snapshot(&self) -> NamedObjectsSnapshot {
        NamedObjectsSnapshot {
            thread: self.thread,
            next_object_id: self.next_object,
            next_handle: self.next_handle,
            objects: self.objects.clone(),
            handles: self.handles.clone(),
            transitions: self.transitions.clone(),
            pending_event_waits: self.pending_event_waits.clone(),
            pending_timer_waits: self.pending_timer_waits.clone(),
            pending_semaphore_waits: self.pending_semaphore_waits.clone(),
            timer_schedules: self
                .timer_schedules
                .iter()
                .map(|x| x.timer.snapshot())
                .collect(),
        }
    }

    pub(super) fn thread_address(&self, handle: u32) -> Option<u32> {
        let index = self.index(handle)?;
        match self.objects[index].state {
            ObjectState::Thread { address } => Some(address),
            _ => None,
        }
    }

    pub(super) fn create_thread_handle(
        &mut self,
        machine: &mut Machine,
        thread: u32,
        output: u32,
        target: u32,
    ) -> Result<u32, Fault> {
        if thread == self.thread || self.child_threads.contains(&thread) {
            return Err(unavailable(target));
        }
        // The lifecycle frontend bypasses service(), so it must reserve its
        // audit record before create() can publish a handle or output word.
        if self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        self.child_threads
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        self.create(
            machine,
            output,
            0,
            ObjectState::Thread { address: thread },
            target,
        )?;
        self.child_threads.push(thread);
        machine.memory.load_u32(GuestAddr(output))
    }

    pub(super) fn contains_handle(&self, handle: u32) -> bool {
        self.index(handle).is_some()
    }

    pub(super) fn is_event_handle(&self, handle: u32) -> bool {
        self.index(handle)
            .is_some_and(|i| matches!(self.objects[i].state, ObjectState::Event { .. }))
    }

    pub(super) fn auto_reset_event_id(&self, handle: u32) -> Option<u32> {
        let index = self.index(handle)?;
        matches!(
            self.objects[index].state,
            ObjectState::Event {
                manual_reset: false,
                ..
            }
        )
        .then_some(self.objects[index].id)
    }

    pub(super) fn has_event_wait_for_thread(&self, thread: u32) -> bool {
        self.pending_event_waits
            .iter()
            .any(|wait| wait.thread == thread)
    }

    pub(super) fn is_semaphore_handle(&self, handle: u32) -> bool {
        self.index(handle)
            .is_some_and(|i| matches!(self.objects[i].state, ObjectState::Semaphore { .. }))
    }

    pub(super) fn is_timer_handle(&self, handle: u32) -> bool {
        self.index(handle)
            .is_some_and(|i| matches!(self.objects[i].state, ObjectState::Timer { .. }))
    }

    pub(super) fn arm_timer(
        &mut self,
        machine: &Machine,
        args: [u32; 8],
        target: u32,
    ) -> Result<TimerArmReceipt, Fault> {
        self.arm_timer_at(machine, args, target, Instant::now())
    }

    fn arm_timer_at(
        &mut self,
        machine: &Machine,
        args: [u32; 8],
        target: u32,
        now: Instant,
    ) -> Result<TimerArmReceipt, Fault> {
        if !machine.exclusive_single_thread || args[1] == 0 || args[2..] != [0, 1, 0, 0, 0, 0] {
            return Err(unavailable(target));
        }
        machine.require_known_gprs((0xff << 3) | (1 << 13))?;
        self.thread(machine, target)?;
        let index = self.index(args[0]).ok_or_else(|| unavailable(target))?;
        let object_id = self.objects[index].id;
        let schedule = self
            .timer_schedules
            .iter()
            .position(|x| x.object_id == object_id);
        self.validate_timer_state(index, schedule, target)?;
        // Copy the exact signed big-endian due time before publishing a schedule.
        let due = i64::from_be_bytes(machine.memory.read::<8>(GuestAddr(args[1]), 8)?);
        let timer = NativeTimer::prepare_arm(
            schedule.map(|i| &self.timer_schedules[i].timer),
            now,
            args[0],
            object_id,
            due,
        )
        .map_err(|_| unavailable(target))?;
        if self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        if schedule.is_none() {
            self.timer_schedules
                .try_reserve(1)
                .map_err(|_| unavailable(target))?;
        }
        let receipt = timer.receipt();
        if let Some(i) = schedule {
            self.timer_schedules[i].timer = timer;
        } else {
            self.timer_schedules
                .push(OwnedTimerSchedule { object_id, timer });
        }
        self.objects[index].state = ObjectState::Timer {
            manual_reset: true,
            signaled: false,
            armed: true,
        };
        self.record("timer_arm", args[0], index, false);
        Ok(receipt)
    }

    /// State must correspond to this object's current schedule. An inactive
    /// newly created timer has no schedule and no invented signaled state.
    fn validate_timer_state(
        &self,
        index: usize,
        schedule: Option<usize>,
        target: u32,
    ) -> Result<(), Fault> {
        let expected = match schedule {
            Some(i) => ObjectState::Timer {
                manual_reset: true,
                signaled: self.timer_schedules[i].timer.expired(),
                armed: !self.timer_schedules[i].timer.expired(),
            },
            None => ObjectState::Timer {
                manual_reset: true,
                signaled: false,
                armed: false,
            },
        };
        if self.objects[index].state != expected {
            return Err(unavailable(target));
        }
        Ok(())
    }

    pub(super) fn retain_timer_wait(
        &mut self,
        machine: &Machine,
        args: [u32; 4],
        target: u32,
    ) -> Result<RetainedTimerWait, Fault> {
        if !machine.exclusive_single_thread || args[1..] != [1, 0, 0] {
            return Err(unavailable(target));
        }
        machine.require_known_gprs((0b1111 << 3) | (1 << 13))?;
        let thread = self.thread(machine, target)?;
        let index = self.index(args[0]).ok_or_else(|| unavailable(target))?;
        let object_id = self.objects[index].id;
        let schedule = self
            .timer_schedules
            .iter()
            .position(|x| x.object_id == object_id);
        self.validate_timer_state(index, schedule, target)?;
        if self.pending_timer_waits.len() >= LIMIT || self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        let next = self
            .next_wait
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?;
        self.pending_timer_waits
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let id = self.next_wait;
        self.pending_timer_waits.push(PendingTimerWait {
            id,
            object_id,
            handle: args[0],
            thread,
        });
        self.next_wait = next;
        self.record("timer_wait_begin", args[0], index, false);
        Ok(RetainedTimerWait {
            identity: Arc::clone(&self.identity),
            id,
        })
    }

    pub(super) fn poll_timer_wait(
        &mut self,
        machine: &Machine,
        wait: &RetainedTimerWait,
        target: u32,
    ) -> Result<TimerWaitPoll, Fault> {
        self.poll_timer_wait_at(machine, wait, target, Instant::now())
    }

    fn poll_timer_wait_at(
        &mut self,
        machine: &Machine,
        wait: &RetainedTimerWait,
        target: u32,
        now: Instant,
    ) -> Result<TimerWaitPoll, Fault> {
        if !machine.exclusive_single_thread || !Arc::ptr_eq(&self.identity, &wait.identity) {
            return Err(unavailable(target));
        }
        let thread = self.thread(machine, target)?;
        let pending_index = self
            .pending_timer_waits
            .iter()
            .position(|x| x.id == wait.id)
            .ok_or_else(|| unavailable(target))?;
        let pending = &self.pending_timer_waits[pending_index];
        if pending.thread != thread {
            return Err(unavailable(target));
        }
        let object_id = pending.object_id;
        let index = self
            .objects
            .iter()
            .position(|x| x.id == object_id)
            .ok_or_else(|| unavailable(target))?;
        let schedule = self
            .timer_schedules
            .iter()
            .position(|x| x.object_id == object_id);
        self.validate_timer_state(index, schedule, target)?;
        let Some(schedule) = schedule else {
            return Ok(TimerWaitPoll::Pending {
                deadline: None,
                generation: 0,
            });
        };
        let previous = &self.timer_schedules[schedule].timer;
        let observed = previous.observe(now).map_err(|_| unavailable(target))?;
        if !observed.expired() {
            let pending = TimerWaitPoll::Pending {
                deadline: Some(observed.deadline()),
                generation: observed.generation(),
            };
            self.timer_schedules[schedule].timer = observed;
            return Ok(pending);
        }
        let newly_expired = !previous.expired();
        let records = 1 + usize::from(newly_expired);
        if self.transitions.len() > 100_000 - records {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(records)
            .map_err(|_| unavailable(target))?;
        let pending = self.pending_timer_waits.remove(pending_index);
        self.timer_schedules[schedule].timer = observed;
        self.objects[index].state = ObjectState::Timer {
            manual_reset: true,
            signaled: true,
            armed: false,
        };
        if newly_expired {
            self.record("timer_expire", pending.handle, index, false);
        }
        let destroyed = !self.handles.iter().any(|x| x.object_id == object_id)
            && !self
                .pending_timer_waits
                .iter()
                .any(|x| x.object_id == object_id);
        self.record("timer_wait_acquire", pending.handle, index, destroyed);
        if destroyed {
            self.objects.remove(index);
            self.timer_schedules.remove(schedule);
        }
        Ok(TimerWaitPoll::Completed)
    }

    /// Reached ordinal 246 takes an event handle and a null previous-state
    /// output. The owned predicate changes only under the process lease;
    /// its frontend must notify parked host waiters after this commit.
    pub(super) fn signal_event(
        &mut self,
        machine: &Machine,
        args: [u32; 2],
        target: u32,
    ) -> Result<EventSignalReceipt, Fault> {
        if !machine.exclusive_single_thread || args[1] != 0 {
            return Err(unavailable(target));
        }
        machine.require_known_gprs((0b11 << 3) | (1 << 13))?;
        self.thread(machine, target)?;
        let index = self.index(args[0]).ok_or_else(|| unavailable(target))?;
        let ObjectState::Event {
            manual_reset,
            signaled,
        } = self.objects[index].state
        else {
            return Err(unavailable(target));
        };
        if self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        // Grant an auto-reset release at the signal operation, not when a
        // host waiter eventually gets scheduled. Otherwise two signals to
        // two already-waiting threads could collapse into one Boolean bit.
        let eligible = if manual_reset {
            None
        } else {
            self.pending_event_waits
                .iter()
                .position(|wait| wait.object_id == self.objects[index].id && !wait.granted)
        };
        let resulting_signaled = manual_reset || eligible.is_none();
        let receipt = EventSignalReceipt {
            handle: args[0],
            object_id: self.objects[index].id,
            manual_reset,
            previously_signaled: signaled,
            resulting_signaled,
            granted_wait_id: eligible.map(|i| self.pending_event_waits[i].id),
        };
        if let Some(i) = eligible {
            self.pending_event_waits[i].granted = true;
        }
        self.objects[index].state = ObjectState::Event {
            manual_reset,
            signaled: resulting_signaled,
        };
        self.record("event_set", args[0], index, false);
        Ok(receipt)
    }

    #[cfg(test)]
    pub(super) fn signal_event_for_test(&mut self, handle: u32) {
        // Primitive fixture only: no title signal import or its ABI is implied.
        let index = self.index(handle).expect("test event handle");
        let ObjectState::Event { signaled, .. } = &mut self.objects[index].state else {
            panic!("test event type");
        };
        *signaled = true;
    }

    pub(super) fn retain_event_wait(
        &mut self,
        machine: &Machine,
        args: [u32; 4],
        target: u32,
    ) -> Result<RetainedEventWait, Fault> {
        if !machine.exclusive_single_thread || args[1..] != [1, 0, 0] {
            return Err(unavailable(target));
        }
        machine.require_known_gprs((0b1111 << 3) | (1 << 13))?;
        let thread = self.thread(machine, target)?;
        let index = self.index(args[0]).ok_or_else(|| unavailable(target))?;
        let ObjectState::Event {
            manual_reset,
            signaled,
        } = self.objects[index].state
        else {
            return Err(unavailable(target));
        };
        if self.pending_event_waits.len() >= LIMIT || self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        let next = self
            .next_wait
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?;
        self.pending_event_waits
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let id = self.next_wait;
        self.pending_event_waits.push(PendingEventWait {
            id,
            object_id: self.objects[index].id,
            handle: args[0],
            thread,
            granted: !manual_reset && signaled,
        });
        if !manual_reset && signaled {
            self.objects[index].state = ObjectState::Event {
                manual_reset: false,
                signaled: false,
            };
        }
        self.next_wait = next;
        self.record("wait_begin", args[0], index, false);
        Ok(RetainedEventWait {
            identity: Arc::clone(&self.identity),
            id,
        })
    }

    /// Called only with the process lease. A false result has no observable
    /// effect. A true result consumes exactly one auto-reset signal and ticket.
    pub(super) fn poll_event_wait(
        &mut self,
        machine: &Machine,
        wait: &RetainedEventWait,
        target: u32,
    ) -> Result<bool, Fault> {
        if !machine.exclusive_single_thread || !Arc::ptr_eq(&self.identity, &wait.identity) {
            return Err(unavailable(target));
        }
        let thread = self.thread(machine, target)?;
        let pending_index = self
            .pending_event_waits
            .iter()
            .position(|x| x.id == wait.id)
            .ok_or_else(|| unavailable(target))?;
        let pending = &self.pending_event_waits[pending_index];
        if pending.thread != thread {
            return Err(unavailable(target));
        }
        let index = self
            .objects
            .iter()
            .position(|x| x.id == pending.object_id)
            .ok_or_else(|| unavailable(target))?;
        let ObjectState::Event {
            manual_reset,
            signaled,
        } = self.objects[index].state
        else {
            return Err(unavailable(target));
        };
        if !pending.granted && !signaled {
            return Ok(false);
        }
        if self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let pending = self.pending_event_waits.remove(pending_index);
        self.objects[index].state = ObjectState::Event {
            manual_reset,
            // A separately granted waiter must not consume a later stored
            // auto-reset signal intended for another/future wait.
            signaled: signaled && (manual_reset || pending.granted),
        };
        let destroyed = !self
            .handles
            .iter()
            .any(|x| x.object_id == pending.object_id)
            && !self
                .pending_event_waits
                .iter()
                .any(|x| x.object_id == pending.object_id);
        self.record("wait_acquire", pending.handle, index, destroyed);
        if destroyed {
            self.objects.remove(index);
        }
        Ok(true)
    }

    pub(super) fn retain_semaphore_wait(
        &mut self,
        machine: &Machine,
        args: [u32; 4],
        target: u32,
    ) -> Result<RetainedSemaphoreWait, Fault> {
        if !machine.exclusive_single_thread || args[1] != 1 || args[2] != 0 {
            return Err(unavailable(target));
        }
        machine.require_known_gprs((0b1111 << 3) | (1 << 13))?;
        let thread = self.thread(machine, target)?;
        // Only null/infinite and nonpositive relative NT timeout words are
        // admitted. Validate the complete guest word and native clock range
        // before reserving a ticket or consuming an already available permit.
        let deadline = if args[3] == 0 {
            None
        } else {
            let interval = machine.memory.load_u64(GuestAddr(args[3]))? as i64;
            if interval > 0 {
                return Err(unavailable(target));
            }
            let nanos = interval
                .unsigned_abs()
                .checked_mul(100)
                .ok_or_else(|| unavailable(target))?;
            Some(
                Instant::now()
                    .checked_add(Duration::from_nanos(nanos))
                    .ok_or_else(|| unavailable(target))?,
            )
        };
        let index = self.index(args[0]).ok_or_else(|| unavailable(target))?;
        let ObjectState::Semaphore { count, maximum } = self.objects[index].state else {
            return Err(unavailable(target));
        };
        if self.pending_semaphore_waits.len() >= LIMIT || self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        let next = self
            .next_wait
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?;
        self.pending_semaphore_waits
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let id = self.next_wait;
        let granted = count != 0;
        self.pending_semaphore_waits.push(PendingSemaphoreWait {
            id,
            object_id: self.objects[index].id,
            handle: args[0],
            thread,
            granted,
            deadline,
        });
        self.objects[index].state = ObjectState::Semaphore {
            count: count - u32::from(granted),
            maximum,
        };
        self.next_wait = next;
        self.record("semaphore_wait_begin", args[0], index, false);
        Ok(RetainedSemaphoreWait {
            identity: Arc::clone(&self.identity),
            id,
            deadline,
        })
    }

    /// Legacy infinite-wait helper retained for the registry's original tests.
    pub(super) fn poll_semaphore_wait(
        &mut self,
        machine: &Machine,
        wait: &RetainedSemaphoreWait,
        target: u32,
    ) -> Result<bool, Fault> {
        if wait.deadline.is_some() {
            return Err(unavailable(target));
        }
        Ok(self.poll_semaphore_wait_status(machine, wait, target)? == Some(SUCCESS))
    }

    /// A grant owns its permit even if polling occurs after the deadline.
    /// An ungranted expired ticket retires with TIMEOUT without consuming count.
    pub(super) fn poll_semaphore_wait_status(
        &mut self,
        machine: &Machine,
        wait: &RetainedSemaphoreWait,
        target: u32,
    ) -> Result<Option<u32>, Fault> {
        if !machine.exclusive_single_thread || !Arc::ptr_eq(&self.identity, &wait.identity) {
            return Err(unavailable(target));
        }
        let thread = self.thread(machine, target)?;
        let pending_index = self
            .pending_semaphore_waits
            .iter()
            .position(|x| x.id == wait.id)
            .ok_or_else(|| unavailable(target))?;
        let pending = &self.pending_semaphore_waits[pending_index];
        if pending.thread != thread || pending.deadline != wait.deadline {
            return Err(unavailable(target));
        }
        let index = self
            .objects
            .iter()
            .position(|x| x.id == pending.object_id)
            .ok_or_else(|| unavailable(target))?;
        if !matches!(self.objects[index].state, ObjectState::Semaphore { .. }) {
            return Err(unavailable(target));
        }
        let status = if pending.granted {
            SUCCESS
        } else if pending
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            TIMEOUT
        } else {
            return Ok(None);
        };
        if self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        // This ticket already owns one permit. It must never consume another
        // unit released after the grant, regardless of host polling order.
        let pending = self.pending_semaphore_waits.remove(pending_index);
        let destroyed = !self
            .handles
            .iter()
            .any(|x| x.object_id == pending.object_id)
            && !self
                .pending_semaphore_waits
                .iter()
                .any(|x| x.object_id == pending.object_id);
        self.record(
            if status == SUCCESS {
                "semaphore_wait_acquire"
            } else {
                "semaphore_wait_timeout"
            },
            pending.handle,
            index,
            destroyed,
        );
        if destroyed {
            self.objects.remove(index);
        }
        Ok(Some(status))
    }

    fn thread(&self, machine: &Machine, target: u32) -> Result<u32, Fault> {
        machine.require_known_gprs(1 << 13)?;
        let thread = super::synchronization::current_thread(machine, target)?;
        if self.thread == 0 || (thread != self.thread && !self.child_threads.contains(&thread)) {
            return Err(unavailable(target));
        }
        Ok(thread)
    }

    /// Console ABI arguments r3..r7, not desktop NT signatures. Only the
    /// arguments actually consumed by each ordinal must be known.
    pub fn service(
        &mut self,
        machine: &mut Machine,
        ordinal: u16,
        args: [u32; 5],
        target: u32,
    ) -> Result<u32, Fault> {
        if !machine.exclusive_single_thread {
            return Err(unavailable(target));
        }
        let count = match ordinal {
            207 => 1,
            242 => 2,
            212 | 215 | 218 | 243 => 3,
            209 | 213 | 253 => 4,
            _ => return Err(unavailable(target)),
        };
        machine.require_known_gprs(((1 << count) - 1) << 3)?;
        // Audit allocation must also succeed before any state/output mutation.
        if self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        match ordinal {
            209 => {
                // Exact console wrapper: output, object attributes, event type,
                // initial state. Only unnamed events and Boolean initial state
                // are admitted; desktop access/security arguments do not apply.
                if args[1] != 0 || args[2] > 1 || args[3] > 1 {
                    return Err(unavailable(target));
                }
                self.create(
                    machine,
                    args[0],
                    0,
                    ObjectState::Event {
                        manual_reset: args[2] == 0,
                        signaled: args[3] != 0,
                    },
                    target,
                )
            }
            212 => {
                let thread = self.thread(machine, target)?;
                if args[2] > 1 {
                    return Err(unavailable(target));
                }
                self.create(
                    machine,
                    args[0],
                    args[1],
                    ObjectState::Mutant {
                        owner: (args[2] != 0).then_some(thread),
                        recursion: args[2],
                    },
                    target,
                )
            }
            213 => {
                if args[3] == 0 || args[3] > i32::MAX as u32 || args[2] > args[3] {
                    return Err(unavailable(target));
                }
                self.create(
                    machine,
                    args[0],
                    args[1],
                    ObjectState::Semaphore {
                        count: args[2],
                        maximum: args[3],
                    },
                    target,
                )
            }
            215 => {
                // Reached console ABI: output, attributes, NotificationTimer.
                // An inactive timer has no invented deadline or fired signal.
                if args[1] != 0 || args[2] != 0 {
                    return Err(unavailable(target));
                }
                self.create(
                    machine,
                    args[0],
                    0,
                    ObjectState::Timer {
                        manual_reset: true,
                        signaled: false,
                        armed: false,
                    },
                    target,
                )
            }
            218 => self.duplicate_current_thread(machine, args, target),
            253 => self.wait(machine, args, target),
            242 => self.release_mutant(machine, args[0], args[1], target),
            243 => self
                .release_semaphore(machine, args[0], args[1], args[2], target)
                .map(|(status, _)| status),
            207 => self.close(args[0], target),
            _ => unreachable!(),
        }
    }

    /// Reached console ABI: current-thread pseudo handle, output word, same
    /// access. A real handle owns a reference to the existing native thread;
    /// it is neither a host handle nor a fabricated successful status.
    fn duplicate_current_thread(
        &mut self,
        machine: &mut Machine,
        args: [u32; 5],
        target: u32,
    ) -> Result<u32, Fault> {
        if args[0] != 0xffff_fffe || args[1] == 0 || args[2] != 2 {
            return Err(unavailable(target));
        }
        let thread = self.thread(machine, target)?;
        machine.memory.validate_range(GuestAddr(args[1]), 4, 4)?;
        let existing = self
            .objects
            .iter()
            .position(|object| object.state == ObjectState::Thread { address: thread });
        if self.handles.len() >= LIMIT || (existing.is_none() && self.objects.len() >= LIMIT) {
            return Err(unavailable(target));
        }
        let next_handle = self
            .next_handle
            .checked_add(4)
            .filter(|next| *next <= 0x5000_0000)
            .ok_or_else(|| unavailable(target))?;
        let next_object = if existing.is_none() {
            self.next_object
                .checked_add(1)
                .ok_or_else(|| unavailable(target))?
        } else {
            self.next_object
        };
        self.handles
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        if existing.is_none() {
            self.objects
                .try_reserve(1)
                .map_err(|_| unavailable(target))?;
        }
        let handle = self.next_handle;
        let object_id = existing.map_or(self.next_object, |i| self.objects[i].id);
        // Every validation and fallible reservation precedes output/state changes.
        machine.memory.store_u32(GuestAddr(args[1]), handle)?;
        self.handles.push(ObjectHandle { handle, object_id });
        self.next_handle = next_handle;
        if existing.is_none() {
            self.objects.push(NamedObject {
                id: object_id,
                name: None,
                state: ObjectState::Thread { address: thread },
            });
            self.next_object = next_object;
        }
        let index = self.index(handle).expect("duplicated current thread");
        self.record("duplicate_current_thread", handle, index, false);
        Ok(SUCCESS)
    }

    fn create(
        &mut self,
        machine: &mut Machine,
        output: u32,
        attributes: u32,
        state: ObjectState,
        target: u32,
    ) -> Result<u32, Fault> {
        if output == 0 {
            return Err(unavailable(target));
        }
        machine.memory.validate_range(GuestAddr(output), 4, 4)?;
        let name = read_name(machine, attributes, target)?;
        let existing = name.as_ref().and_then(|name| {
            self.objects
                .iter()
                .position(|object| object.name.as_ref() == Some(name))
        });
        if let Some(index) = existing
            && std::mem::discriminant(&self.objects[index].state) != std::mem::discriminant(&state)
        {
            return Ok(INVALID_HANDLE);
        }
        if self.handles.len() >= LIMIT || (existing.is_none() && self.objects.len() >= LIMIT) {
            return Err(unavailable(target));
        }
        let next_handle = self
            .next_handle
            .checked_add(4)
            .filter(|next| *next <= 0x5000_0000)
            .ok_or_else(|| unavailable(target))?;
        let next_object = self
            .next_object
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?;
        self.handles
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        if existing.is_none() {
            self.objects
                .try_reserve(1)
                .map_err(|_| unavailable(target))?;
        }
        let object_id = existing.map_or(self.next_object, |i| self.objects[i].id);
        // Validation and all fallible allocation precede the first visible change.
        let handle = self.next_handle;
        machine.memory.store_u32(GuestAddr(output), handle)?;
        self.handles.push(ObjectHandle { handle, object_id });
        self.next_handle = next_handle;
        if existing.is_none() {
            self.objects.push(NamedObject {
                id: object_id,
                name,
                state,
            });
            self.next_object = next_object;
        }
        let index = self.index(handle).expect("created handle");
        self.record(
            if existing.is_some() { "open" } else { "create" },
            handle,
            index,
            false,
        );
        Ok(if existing.is_some() {
            NAME_EXISTS
        } else {
            SUCCESS
        })
    }

    fn index(&self, handle: u32) -> Option<usize> {
        let id = self
            .handles
            .iter()
            .find(|entry| entry.handle == handle)?
            .object_id;
        self.objects.iter().position(|object| object.id == id)
    }

    fn record(&mut self, operation: &'static str, handle: u32, index: usize, destroyed: bool) {
        let object = &self.objects[index];
        self.transitions.push(ObjectTransition {
            operation,
            handle,
            object_id: object.id,
            resulting_state: object.state.clone(),
            remaining_handles: self
                .handles
                .iter()
                .filter(|entry| entry.object_id == object.id)
                .count(),
            destroyed,
        });
    }

    fn wait(&mut self, machine: &Machine, args: [u32; 5], target: u32) -> Result<u32, Fault> {
        // Reached UserMode, non-alertable, infinite wait. No fake elapsed time
        // or success for unsignaled state; such calls need a real scheduler.
        if args[1] != 1 || args[2] != 0 || args[3] != 0 {
            return Err(unavailable(target));
        }
        let thread = self.thread(machine, target)?;
        let Some(index) = self.index(args[0]) else {
            return Ok(INVALID_HANDLE);
        };
        match &mut self.objects[index].state {
            ObjectState::Mutant { owner, recursion } => {
                if owner.is_some_and(|owner| owner != thread) {
                    return Err(unavailable(target));
                }
                let next = recursion
                    .checked_add(1)
                    .filter(|n| *n <= i32::MAX as u32)
                    .ok_or_else(|| unavailable(target))?;
                *owner = Some(thread);
                *recursion = next;
            }
            ObjectState::Semaphore { count, .. } => {
                if *count == 0 {
                    return Err(unavailable(target));
                }
                *count -= 1;
            }
            ObjectState::Event {
                manual_reset,
                signaled,
            } => {
                if !*signaled {
                    return Err(unavailable(target));
                }
                // The current caller consumes an already available signal;
                // no other thread is made runnable or scheduling fabricated.
                if !*manual_reset {
                    *signaled = false;
                }
            }
            // This thread is still running. Waiting requires a real scheduler;
            // it cannot be reported as signaled or completed here.
            ObjectState::Thread { .. } | ObjectState::Timer { .. } => {
                return Err(unavailable(target));
            }
        }
        self.record("acquire", args[0], index, false);
        Ok(SUCCESS)
    }

    fn release_mutant(
        &mut self,
        machine: &Machine,
        handle: u32,
        extra: u32,
        target: u32,
    ) -> Result<u32, Fault> {
        if extra != 0 {
            return Err(unavailable(target));
        }
        let thread = self.thread(machine, target)?;
        let Some(index) = self.index(handle) else {
            return Ok(INVALID_HANDLE);
        };
        let ObjectState::Mutant { owner, recursion } = &mut self.objects[index].state else {
            return Ok(INVALID_HANDLE);
        };
        if *owner != Some(thread) || *recursion == 0 {
            return Ok(MUTANT_NOT_OWNED);
        }
        *recursion -= 1;
        if *recursion == 0 {
            *owner = None;
        }
        self.record("release", handle, index, false);
        Ok(SUCCESS)
    }

    pub(super) fn release_semaphore(
        &mut self,
        machine: &mut Machine,
        handle: u32,
        release: u32,
        previous: u32,
        target: u32,
    ) -> Result<(u32, Option<SemaphoreReleaseReceipt>), Fault> {
        if !machine.exclusive_single_thread || release == 0 || release > i32::MAX as u32 {
            return Err(unavailable(target));
        }
        machine.require_known_gprs((0b111 << 3) | (1 << 13))?;
        self.thread(machine, target)?;
        if previous != 0 {
            machine.memory.validate_range(GuestAddr(previous), 4, 4)?;
        }
        let Some(index) = self.index(handle) else {
            return if previous == 0 {
                Ok((INVALID_HANDLE, None))
            } else {
                Err(unavailable(target))
            };
        };
        let ObjectState::Semaphore { count, maximum } = self.objects[index].state else {
            return if previous == 0 {
                Ok((INVALID_HANDLE, None))
            } else {
                Err(unavailable(target))
            };
        };
        let Some(next) = count.checked_add(release).filter(|n| *n <= maximum) else {
            // Pinned format reference and primary NT status documentation
            // disagree on the console failure code. Do not invent a result.
            return Err(unavailable(target));
        };
        if self.transitions.len() >= 100_000 {
            return Err(unavailable(target));
        }
        self.transitions
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let object_id = self.objects[index].id;
        let reservable = self
            .pending_semaphore_waits
            .iter()
            .filter(|wait| wait.object_id == object_id && !wait.granted)
            .count()
            .min(release as usize);
        let mut granted_wait_ids = Vec::new();
        granted_wait_ids
            .try_reserve_exact(reservable)
            .map_err(|_| unavailable(target))?;
        // One release linearization snapshot, captured after all fallible
        // reservations. Expired ungranted tickets cannot take a later permit,
        // even if their owning thread has not polled and retired them yet.
        let now = Instant::now();
        // Validation, count limit and all fallible audit reservations precede
        // the previous-count output and owned permit/ticket mutations.
        if previous != 0 {
            machine.memory.store_u32(GuestAddr(previous), count)?;
        }
        for wait in self
            .pending_semaphore_waits
            .iter_mut()
            .filter(|wait| {
                wait.object_id == object_id
                    && !wait.granted
                    && wait.deadline.is_none_or(|deadline| now < deadline)
            })
            .take(release as usize)
        {
            wait.granted = true;
            granted_wait_ids.push(wait.id);
        }
        let resulting_count = next - granted_wait_ids.len() as u32;
        self.objects[index].state = ObjectState::Semaphore {
            count: resulting_count,
            maximum,
        };
        self.record("release", handle, index, false);
        Ok((
            SUCCESS,
            Some(SemaphoreReleaseReceipt {
                handle,
                object_id,
                released: release,
                previous_count: count,
                resulting_count,
                maximum,
                granted_wait_ids,
            }),
        ))
    }

    fn close(&mut self, handle: u32, target: u32) -> Result<u32, Fault> {
        let Some(handle_index) = self.handles.iter().position(|entry| entry.handle == handle)
        else {
            return Ok(INVALID_HANDLE);
        };
        let id = self.handles[handle_index].object_id;
        let last = self
            .handles
            .iter()
            .filter(|entry| entry.object_id == id)
            .count()
            == 1;
        let object_index = self
            .objects
            .iter()
            .position(|object| object.id == id)
            .expect("owned object");
        // An owned mutant can outlive its last handle. That retention/destruction
        // path is not implemented, and close must never implicitly release it.
        if last
            && matches!(
                self.objects[object_index].state,
                ObjectState::Mutant { owner: Some(_), .. }
            )
        {
            return Err(unavailable(target));
        }
        let destroyed = last
            && !matches!(self.objects[object_index].state, ObjectState::Thread { .. })
            && !self
                .pending_event_waits
                .iter()
                .any(|wait| wait.object_id == id)
            && !self
                .pending_timer_waits
                .iter()
                .any(|wait| wait.object_id == id)
            && !self
                .pending_semaphore_waits
                .iter()
                .any(|wait| wait.object_id == id);
        self.handles.remove(handle_index);
        self.record("close", handle, object_index, destroyed);
        if destroyed {
            self.objects.remove(object_index);
            self.timer_schedules.retain(|x| x.object_id != id);
        }
        Ok(SUCCESS)
    }
}

fn read_name(machine: &Machine, attributes: u32, target: u32) -> Result<Option<String>, Fault> {
    if attributes == 0 {
        return Ok(None);
    }
    let bytes = machine.memory.read::<12>(GuestAddr(attributes), 4)?;
    let root = u32::from_be_bytes(bytes[..4].try_into().expect("field"));
    let descriptor = u32::from_be_bytes(bytes[4..8].try_into().expect("field"));
    let flags = u32::from_be_bytes(bytes[8..].try_into().expect("field"));
    if root != 0xffff_fffc || flags != 0x80 || descriptor == 0 {
        return Err(unavailable(target));
    }
    let bytes = machine.memory.read::<8>(GuestAddr(descriptor), 4)?;
    let length = u16::from_be_bytes(bytes[..2].try_into().expect("field"));
    let maximum = u16::from_be_bytes(bytes[2..4].try_into().expect("field"));
    let buffer = u32::from_be_bytes(bytes[4..].try_into().expect("field"));
    if length == 0 || length > 255 || maximum != length + 1 || buffer == 0 {
        return Err(unavailable(target));
    }
    machine
        .memory
        .validate_range(GuestAddr(buffer), usize::from(maximum), 1)?;
    let mut name = String::new();
    name.try_reserve(usize::from(length))
        .map_err(|_| unavailable(target))?;
    for i in 0..u32::from(length) {
        let [byte] = machine.memory.read::<1>(GuestAddr(buffer + i), 1)?;
        // Exact ASCII title names only. Directory/case-folding/encoding rules
        // are not inferred from desktop object namespaces.
        if !byte.is_ascii_alphanumeric() && !matches!(byte, b'_' | b'-') {
            return Err(unavailable(target));
        }
        name.push(char::from(byte));
    }
    if machine
        .memory
        .read::<1>(GuestAddr(buffer + u32::from(length)), 1)?
        != [0]
    {
        return Err(unavailable(target));
    }
    Ok(Some(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    const THREAD: u32 = 0x2000;
    const OUT: u32 = 0x3000;
    const ATTR: u32 = 0x3010;
    const TARGET: u32 = 0x9000;

    fn fixture() -> (Machine, NativeNamedObjects) {
        let mut machine = Machine::default();
        machine.exclusive_single_thread = true;
        machine.ctx.gpr[13] = 0x1000;
        machine
            .memory
            .map(GuestAddr(0x1100), THREAD.to_be_bytes().to_vec())
            .unwrap();
        machine.memory.map(GuestAddr(0x1150), vec![0; 4]).unwrap();
        machine
            .memory
            .map(GuestAddr(THREAD + 0x73), vec![1])
            .unwrap();
        machine.memory.map(GuestAddr(OUT), vec![0xa5; 256]).unwrap();
        for (offset, word) in [(0, 0xffff_fffc_u32), (4, 0x3030), (8, 0x80)] {
            machine
                .memory
                .store_u32(GuestAddr(ATTR + offset), word)
                .unwrap();
        }
        machine
            .memory
            .write(GuestAddr(0x3030), [0, 4, 0, 5, 0, 0, 0x30, 0x40], 4)
            .unwrap();
        machine
            .memory
            .write(GuestAddr(0x3040), *b"Name\0", 1)
            .unwrap();
        (machine, NativeNamedObjects::new(THREAD))
    }

    fn create(machine: &mut Machine, objects: &mut NativeNamedObjects, owner: u32) -> u32 {
        assert_eq!(
            objects.service(machine, 212, [OUT, ATTR, owner, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        machine.memory.load_u32(GuestAddr(OUT)).unwrap()
    }

    #[test]
    fn semaphore_permits_are_unique_across_out_of_order_polls_and_close() {
        let (mut m, mut objects) = fixture();
        objects
            .service(&mut m, 213, [OUT, 0, 0, 3, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        let first = objects
            .retain_semaphore_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let second = objects
            .retain_semaphore_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let third = objects
            .retain_semaphore_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let (_, receipt) = objects
            .release_semaphore(&mut m, handle, 2, OUT + 4, TARGET)
            .unwrap();
        let receipt = receipt.unwrap();
        assert_eq!(receipt.granted_wait_ids, [first.id, second.id]);
        assert_eq!((receipt.previous_count, receipt.resulting_count), (0, 0));
        assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4)).unwrap(), 0);
        assert!(!objects.poll_semaphore_wait(&m, &third, TARGET).unwrap());
        let (_, receipt) = objects
            .release_semaphore(&mut m, handle, 2, 0, TARGET)
            .unwrap();
        let receipt = receipt.unwrap();
        assert_eq!(receipt.granted_wait_ids, [third.id]);
        assert_eq!(receipt.resulting_count, 1);
        assert!(objects.poll_semaphore_wait(&m, &second, TARGET).unwrap());
        assert!(objects.poll_semaphore_wait(&m, &first, TARGET).unwrap());
        assert_eq!(
            objects.objects[0].state,
            ObjectState::Semaphore {
                count: 1,
                maximum: 3
            }
        );
        let fourth = objects
            .retain_semaphore_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        assert_eq!(
            objects.objects[0].state,
            ObjectState::Semaphore {
                count: 0,
                maximum: 3
            }
        );
        objects
            .service(&mut m, 207, [handle, 0, 0, 0, 0], TARGET)
            .unwrap();
        assert!(objects.handles.is_empty());
        assert_eq!(objects.objects.len(), 1);
        assert!(objects.poll_semaphore_wait(&m, &fourth, TARGET).unwrap());
        assert!(objects.poll_semaphore_wait(&m, &third, TARGET).unwrap());
        assert!(objects.objects.is_empty());
        let before = objects.snapshot();
        assert!(objects.poll_semaphore_wait(&m, &fourth, TARGET).is_err());
        assert_eq!(objects.snapshot(), before);
        assert!(objects.transitions.last().unwrap().destroyed);
    }

    #[test]
    fn semaphore_failures_preserve_counts_grants_and_previous_output() {
        for failure in 0..7 {
            let (mut m, mut objects) = fixture();
            objects
                .service(&mut m, 213, [OUT, 0, 0, 2, 0], TARGET)
                .unwrap();
            let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
            let request = objects
                .retain_semaphore_wait(&m, [handle, 1, 0, 0], TARGET)
                .unwrap();
            let (release, output) = match failure {
                0 => (0, OUT + 4),
                1 => (3, OUT + 4), // Maximum checked before assigning permits.
                2 => (1, OUT + 1),
                3 => (1, 0xdead_0000),
                4 => {
                    m.invalidate_gpr(4, 0x1234);
                    (1, OUT + 4)
                }
                5 => {
                    m.exclusive_single_thread = false;
                    (1, OUT + 4)
                }
                _ => {
                    objects
                        .transitions
                        .resize(100_000, objects.transitions[0].clone());
                    (1, OUT + 4)
                }
            };
            let before = objects.snapshot();
            assert!(
                objects
                    .release_semaphore(&mut m, handle, release, output, TARGET)
                    .is_err()
            );
            assert_eq!(objects.snapshot(), before);
            assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4)).unwrap(), 0xa5a5_a5a5);
            assert!(!objects.pending_semaphore_waits[0].granted);
            assert_eq!(objects.pending_semaphore_waits[0].id, request.id);
        }
    }

    #[test]
    fn semaphore_ticket_identity_and_registration_fail_closed() {
        let (mut m, mut objects) = fixture();
        objects
            .service(&mut m, 213, [OUT, 0, 1, 2, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        objects.next_wait = u64::MAX;
        let before = objects.snapshot();
        assert!(
            objects
                .retain_semaphore_wait(&m, [handle, 1, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        objects.next_wait = 1;
        let request = objects
            .retain_semaphore_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let (mut other_m, mut other) = fixture();
        other
            .service(&mut other_m, 213, [OUT, 0, 1, 2, 0], TARGET)
            .unwrap();
        let _same_id = other
            .retain_semaphore_wait(&other_m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let other_before = other.snapshot();
        assert!(
            other
                .poll_semaphore_wait(&other_m, &request, TARGET)
                .is_err()
        );
        assert_eq!(other.snapshot(), other_before);
        objects.child_threads.push(THREAD + 0x100);
        m.memory
            .store_u32(GuestAddr(0x1100), THREAD + 0x100)
            .unwrap();
        m.memory.map(GuestAddr(THREAD + 0x173), vec![1]).unwrap();
        let before = objects.snapshot();
        assert!(objects.poll_semaphore_wait(&m, &request, TARGET).is_err());
        assert_eq!(objects.snapshot(), before);
        m.memory.store_u32(GuestAddr(0x1100), THREAD).unwrap();
        objects
            .transitions
            .resize(100_000, objects.transitions[0].clone());
        let before = objects.snapshot();
        assert!(objects.poll_semaphore_wait(&m, &request, TARGET).is_err());
        assert_eq!(objects.snapshot(), before);
    }

    #[test]
    fn semaphore_release_wrong_type_preserves_event_and_output() {
        let (mut m, mut objects) = fixture();
        objects
            .service(&mut m, 209, [OUT, 0, 1, 0, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        let before = objects.snapshot();
        assert!(
            objects
                .release_semaphore(&mut m, handle, 1, OUT + 4, TARGET)
                .is_err()
        );
        assert_eq!(
            objects
                .release_semaphore(&mut m, handle, 1, 0, TARGET)
                .unwrap(),
            (INVALID_HANDLE, None)
        );
        assert!(
            objects
                .retain_semaphore_wait(&m, [handle, 1, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        assert_eq!(m.memory.load_u32(GuestAddr(OUT + 4)).unwrap(), 0xa5a5_a5a5);
    }

    #[test]
    fn auto_event_grants_do_not_consume_a_later_stored_signal() {
        let (mut m, mut objects) = fixture();
        objects
            .service(&mut m, 209, [OUT, 0, 1, 0, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        let first = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let second = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        for _ in 0..4 {
            objects.signal_event(&m, [handle, 0], TARGET).unwrap();
        }
        assert!(objects.poll_event_wait(&m, &second, TARGET).unwrap());
        assert!(objects.poll_event_wait(&m, &first, TARGET).unwrap());
        let third = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let fourth = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        assert!(!objects.poll_event_wait(&m, &fourth, TARGET).unwrap());
        assert!(objects.poll_event_wait(&m, &third, TARGET).unwrap());
        assert!(!objects.poll_event_wait(&m, &fourth, TARGET).unwrap());
    }

    #[test]
    fn event_signal_wrong_type_and_audit_capacity_preserve_pending_grants() {
        let (mut m, mut objects) = fixture();
        let mutant = create(&mut m, &mut objects, 0);
        let before = objects.snapshot();
        assert!(objects.signal_event(&m, [mutant, 0], TARGET).is_err());
        assert_eq!(objects.snapshot(), before);
        objects
            .service(&mut m, 209, [OUT, 0, 1, 0, 0], TARGET)
            .unwrap();
        let event = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        let wait = objects
            .retain_event_wait(&m, [event, 1, 0, 0], TARGET)
            .unwrap();
        objects
            .transitions
            .resize(100_000, objects.transitions[0].clone());
        let before = objects.snapshot();
        assert!(objects.signal_event(&m, [event, 0], TARGET).is_err());
        assert_eq!(objects.snapshot(), before);
        objects.transitions.truncate(3);
        assert!(!objects.poll_event_wait(&m, &wait, TARGET).unwrap());
        objects.signal_event(&m, [event, 0], TARGET).unwrap();
        assert!(objects.poll_event_wait(&m, &wait, TARGET).unwrap());
    }

    const DUE: u32 = OUT + 0x80;

    fn timer_fixture() -> (Machine, NativeNamedObjects, u32) {
        let (mut machine, mut objects) = fixture();
        objects
            .service(&mut machine, 215, [OUT, 0, 0, 0, 0], TARGET)
            .unwrap();
        let handle = machine.memory.load_u32(GuestAddr(OUT)).unwrap();
        (machine, objects, handle)
    }

    fn due(machine: &mut Machine, value: i64) {
        machine
            .memory
            .store_u64(GuestAddr(DUE), value as u64)
            .unwrap();
    }

    fn arm_args(handle: u32) -> [u32; 8] {
        [handle, DUE, 0, 1, 0, 0, 0, 0]
    }

    #[test]
    fn retained_timer_observes_copied_deadline_and_persistent_notification_signal() {
        use std::time::Duration;
        let (mut m, mut objects, handle) = timer_fixture();
        let now = Instant::now();
        let first = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let second = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let unarmed = objects.snapshot();
        assert_eq!(
            objects.poll_timer_wait_at(&m, &first, TARGET, now).unwrap(),
            TimerWaitPoll::Pending {
                deadline: None,
                generation: 0
            }
        );
        assert_eq!(objects.snapshot(), unarmed);
        due(&mut m, -166666);
        let receipt = objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        assert_eq!(receipt.due_time_100ns, -166666);
        assert_eq!(receipt.delay_nanoseconds, 16_666_600);
        let deadline = now + Duration::from_nanos(16_666_600);
        due(&mut m, -1); // A later guest write cannot change the owned schedule.
        let armed = objects.snapshot();
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &first, TARGET, deadline - Duration::from_nanos(1))
                .unwrap(),
            TimerWaitPoll::Pending {
                deadline: Some(deadline),
                generation: 1
            }
        );
        assert_eq!(objects.snapshot(), armed);
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &first, TARGET, deadline)
                .unwrap(),
            TimerWaitPoll::Completed
        );
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &second, TARGET, deadline)
                .unwrap(),
            TimerWaitPoll::Completed
        );
        assert!(objects.pending_timer_waits.is_empty());
        assert_eq!(
            objects.objects[0].state,
            ObjectState::Timer {
                manual_reset: true,
                signaled: true,
                armed: false
            }
        );
        assert_eq!(
            objects
                .transitions
                .iter()
                .filter(|x| x.operation == "timer_expire")
                .count(),
            1
        );
        let after = objects.snapshot();
        assert!(
            objects
                .poll_timer_wait_at(&m, &first, TARGET, deadline)
                .is_err()
        );
        assert_eq!(objects.snapshot(), after);
        let late = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &late, TARGET, deadline + Duration::from_secs(1))
                .unwrap(),
            TimerWaitPoll::Completed
        );
    }

    #[test]
    fn timer_rearm_invalidates_old_deadline_and_clears_expired_signal() {
        use std::time::Duration;
        let (mut m, mut objects, handle) = timer_fixture();
        let now = Instant::now();
        due(&mut m, -10000);
        objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        let wait = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let old_deadline = now + Duration::from_millis(1);
        let rearm_time = now + Duration::from_micros(500);
        due(&mut m, -20000);
        let receipt = objects
            .arm_timer_at(&m, arm_args(handle), TARGET, rearm_time)
            .unwrap();
        assert_eq!(receipt.generation, 2);
        let new_deadline = rearm_time + Duration::from_millis(2);
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &wait, TARGET, old_deadline)
                .unwrap(),
            TimerWaitPoll::Pending {
                deadline: Some(new_deadline),
                generation: 2
            }
        );
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &wait, TARGET, new_deadline)
                .unwrap(),
            TimerWaitPoll::Completed
        );
        let receipt = objects
            .arm_timer_at(&m, arm_args(handle), TARGET, new_deadline)
            .unwrap();
        assert_eq!(receipt.generation, 3);
        assert_eq!(
            objects.objects[0].state,
            ObjectState::Timer {
                manual_reset: true,
                signaled: false,
                armed: true
            }
        );
        let next = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &next, TARGET, new_deadline)
                .unwrap(),
            TimerWaitPoll::Pending {
                deadline: Some(new_deadline + Duration::from_millis(2)),
                generation: 3
            }
        );
    }

    #[test]
    fn timer_identity_survives_close_until_last_retained_wait_completes() {
        use std::time::Duration;
        let (mut m, mut objects, handle) = timer_fixture();
        let now = Instant::now();
        due(&mut m, -10);
        objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        let a = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let b = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        objects
            .service(&mut m, 207, [handle, 0, 0, 0, 0], TARGET)
            .unwrap();
        assert!(!objects.is_timer_handle(handle));
        assert_eq!(objects.objects.len(), 1);
        assert_eq!(objects.timer_schedules.len(), 1);
        let closed = objects.snapshot();
        assert!(
            objects
                .arm_timer_at(&m, arm_args(handle), TARGET, now)
                .is_err()
        );
        assert_eq!(objects.snapshot(), closed);
        let deadline = now + Duration::from_micros(1);
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &a, TARGET, deadline)
                .unwrap(),
            TimerWaitPoll::Completed
        );
        assert_eq!(objects.objects.len(), 1);
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &b, TARGET, deadline)
                .unwrap(),
            TimerWaitPoll::Completed
        );
        assert!(objects.objects.is_empty());
        assert!(objects.timer_schedules.is_empty());
        assert!(objects.pending_timer_waits.is_empty());
        assert!(objects.transitions.last().unwrap().destroyed);

        let (mut m, mut objects, handle) = timer_fixture();
        due(&mut m, -10);
        objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        objects
            .service(&mut m, 207, [handle, 0, 0, 0, 0], TARGET)
            .unwrap();
        assert!(objects.objects.is_empty());
        assert!(objects.timer_schedules.is_empty());
    }

    #[test]
    fn timer_arm_policy_provenance_pointer_and_capacity_failures_are_transactional() {
        let (mut m, mut objects, handle) = timer_fixture();
        let now = Instant::now();
        due(&mut m, -166666);
        objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        for argument in 0..8 {
            let mut args = arm_args(handle);
            args[argument] = match argument {
                0 => handle + 4,
                1 => DUE + 1,
                3 => 0,
                _ => 1,
            };
            let before = objects.snapshot();
            let gprs = m.ctx.gpr;
            assert!(
                objects.arm_timer_at(&m, args, TARGET, now).is_err(),
                "argument {argument}"
            );
            assert_eq!(objects.snapshot(), before);
            assert_eq!(m.ctx.gpr, gprs);
        }
        for value in [i64::MAX - 1, i64::MAX] {
            due(&mut m, value);
            let before = objects.snapshot();
            assert!(
                objects
                    .arm_timer_at(&m, arm_args(handle), TARGET, now)
                    .is_err()
            );
            assert_eq!(objects.snapshot(), before);
        }
        due(&mut m, -166666);
        for register in (3..=10).chain(std::iter::once(13)) {
            m.invalidate_gpr(register, 0x1234);
            let before = objects.snapshot();
            assert!(
                objects
                    .arm_timer_at(&m, arm_args(handle), TARGET, now)
                    .is_err()
            );
            assert_eq!(objects.snapshot(), before);
            assert_eq!(m.gpr_unknown_origin(register), Some(0x1234));
            m.mark_gprs_known(1 << register);
        }
        m.exclusive_single_thread = false;
        let before = objects.snapshot();
        assert!(
            objects
                .arm_timer_at(&m, arm_args(handle), TARGET, now)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        m.exclusive_single_thread = true;
        objects
            .transitions
            .resize(100_000, objects.transitions[0].clone());
        let before = objects.snapshot();
        assert!(
            objects
                .arm_timer_at(&m, arm_args(handle), TARGET, now)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        // First arm has the same audit precondition and cannot publish a schedule.
        let (mut m, mut fresh, handle) = timer_fixture();
        due(&mut m, -166666);
        fresh
            .transitions
            .resize(100_000, fresh.transitions[0].clone());
        let before = fresh.snapshot();
        assert!(
            fresh
                .arm_timer_at(&m, arm_args(handle), TARGET, now)
                .is_err()
        );
        assert_eq!(fresh.snapshot(), before);
    }

    #[test]
    fn past_absolute_timer_rearm_expires_retained_wait_and_zero_due_survives_handle_close() {
        use std::time::Duration;
        let (mut m, mut objects, handle) = timer_fixture();
        let now = Instant::now();
        due(&mut m, -10_000_000);
        objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        let first = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let second = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        due(&mut m, 1237);
        let rearm = now + Duration::from_micros(1);
        let receipt = objects
            .arm_timer_at(&m, arm_args(handle), TARGET, rearm)
            .unwrap();
        assert_eq!(receipt.generation, 2);
        assert!(receipt.observed_system_time_100ns.unwrap() >= 1237);
        assert_eq!(receipt.delay_nanoseconds, 0);
        // Caller changes cannot change the copied absolute due date.
        due(&mut m, i64::MAX);
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &first, TARGET, rearm)
                .unwrap(),
            TimerWaitPoll::Completed
        );
        // A later relative arm clears that signal and supersedes the immediate
        // deadline for a second still-retained waiter.
        due(&mut m, -10000);
        let relative = objects
            .arm_timer_at(&m, arm_args(handle), TARGET, rearm)
            .unwrap();
        assert_eq!(relative.generation, 3);
        assert_eq!(relative.observed_system_time_100ns, None);
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &second, TARGET, rearm)
                .unwrap(),
            TimerWaitPoll::Pending {
                deadline: Some(rearm + Duration::from_millis(1)),
                generation: 3,
            }
        );
        due(&mut m, 0);
        let zero = objects
            .arm_timer_at(&m, arm_args(handle), TARGET, rearm)
            .unwrap();
        assert_eq!(zero.generation, 4);
        assert_eq!(zero.due_time_100ns, 0);
        objects
            .service(&mut m, 207, [handle, 0, 0, 0, 0], TARGET)
            .unwrap();
        assert!(!objects.is_timer_handle(handle));
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &second, TARGET, rearm)
                .unwrap(),
            TimerWaitPoll::Completed
        );
        assert!(objects.objects.is_empty());
        assert!(objects.timer_schedules.is_empty());
    }

    #[test]
    fn past_absolute_timer_audit_rejection_preserves_live_schedule_and_waiter() {
        let (mut m, mut objects, handle) = timer_fixture();
        let now = Instant::now();
        due(&mut m, -10000);
        objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        let wait = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        due(&mut m, 1237);
        objects
            .transitions
            .resize(100_000, objects.transitions[0].clone());
        let before = objects.snapshot();
        assert!(
            objects
                .arm_timer_at(&m, arm_args(handle), TARGET, now)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        objects.transitions.truncate(1);
        assert_eq!(
            objects.poll_timer_wait_at(&m, &wait, TARGET, now).unwrap(),
            TimerWaitPoll::Pending {
                deadline: Some(now + std::time::Duration::from_millis(1)),
                generation: 1,
            }
        );
    }

    #[test]
    fn timer_wait_rejects_wrong_identity_caller_and_policy_before_expiration() {
        let (mut m, mut objects, handle) = timer_fixture();
        let now = Instant::now();
        due(&mut m, -10);
        objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        for args in [
            [handle, 0, 0, 0],
            [handle, 1, 1, 0],
            [handle, 1, 0, OUT],
            [handle + 4, 1, 0, 0],
        ] {
            let before = objects.snapshot();
            assert!(objects.retain_timer_wait(&m, args, TARGET).is_err());
            assert_eq!(objects.snapshot(), before);
        }
        let (other_m, mut other, other_handle) = timer_fixture();
        let foreign = other
            .retain_timer_wait(&other_m, [other_handle, 1, 0, 0], TARGET)
            .unwrap();
        let before = objects.snapshot();
        assert!(
            objects
                .poll_timer_wait_at(&m, &foreign, TARGET, now)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        objects.next_wait = u64::MAX;
        assert!(
            objects
                .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        objects.next_wait = 1;
        let wait = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        objects
            .create_thread_handle(&mut m, 0x8000, OUT + 8, TARGET)
            .unwrap();
        m.memory.map(GuestAddr(0x8073), vec![1]).unwrap();
        m.memory.store_u32(GuestAddr(0x1100), 0x8000).unwrap();
        let before = objects.snapshot();
        assert!(objects.poll_timer_wait_at(&m, &wait, TARGET, now).is_err());
        assert_eq!(objects.snapshot(), before);
    }

    #[test]
    fn expiration_and_ticket_completion_reserve_all_audit_records_before_commit() {
        use std::time::Duration;
        let (mut m, mut objects, handle) = timer_fixture();
        let now = Instant::now();
        due(&mut m, -10);
        objects
            .arm_timer_at(&m, arm_args(handle), TARGET, now)
            .unwrap();
        let a = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let b = objects
            .retain_timer_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let deadline = now + Duration::from_micros(1);
        objects
            .transitions
            .resize(99_999, objects.transitions[0].clone());
        let before = objects.snapshot();
        assert!(
            objects
                .poll_timer_wait_at(&m, &a, TARGET, deadline)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        objects.transitions.pop();
        assert_eq!(
            objects
                .poll_timer_wait_at(&m, &a, TARGET, deadline)
                .unwrap(),
            TimerWaitPoll::Completed
        );
        assert_eq!(objects.transitions.len(), 100_000);
        let before = objects.snapshot();
        assert!(
            objects
                .poll_timer_wait_at(&m, &b, TARGET, deadline)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
    }

    #[test]
    fn retained_auto_event_survives_close_and_consumes_one_signal_once() {
        let (mut m, mut objects) = fixture();
        objects
            .service(&mut m, 209, [OUT, 0, 1, 0, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        let a = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let b = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let pending = objects.snapshot();
        assert!(!objects.poll_event_wait(&m, &a, TARGET).unwrap());
        assert_eq!(objects.snapshot(), pending);
        objects.signal_event_for_test(handle);
        assert!(objects.poll_event_wait(&m, &a, TARGET).unwrap());
        assert!(!objects.poll_event_wait(&m, &b, TARGET).unwrap());
        let after_one = objects.snapshot();
        assert!(objects.poll_event_wait(&m, &a, TARGET).is_err());
        assert_eq!(objects.snapshot(), after_one);
        objects.signal_event_for_test(handle);
        objects
            .service(&mut m, 207, [handle, 0, 0, 0, 0], TARGET)
            .unwrap();
        assert!(objects.snapshot().handles.is_empty());
        assert_eq!(objects.snapshot().objects.len(), 1);
        assert!(!objects.snapshot().transitions.last().unwrap().destroyed);
        assert!(objects.poll_event_wait(&m, &b, TARGET).unwrap());
        assert!(objects.snapshot().objects.is_empty());
        assert!(objects.snapshot().pending_event_waits.is_empty());
        assert!(objects.snapshot().transitions.last().unwrap().destroyed);
    }

    #[test]
    fn event_wait_rejects_foreign_ticket_bad_policy_and_capacity_without_consumption() {
        let (mut m, mut objects) = fixture();
        objects
            .service(&mut m, 209, [OUT, 0, 1, 1, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        for args in [
            [handle, 0, 0, 0],
            [handle, 1, 1, 0],
            [handle, 1, 0, OUT],
            [handle + 4, 1, 0, 0],
        ] {
            let before = objects.snapshot();
            assert!(objects.retain_event_wait(&m, args, TARGET).is_err());
            assert_eq!(objects.snapshot(), before);
        }
        let (mut other_m, mut other) = fixture();
        other
            .service(&mut other_m, 209, [OUT, 0, 1, 1, 0], TARGET)
            .unwrap();
        let foreign = other
            .retain_event_wait(&other_m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let before = objects.snapshot();
        assert!(objects.poll_event_wait(&m, &foreign, TARGET).is_err());
        assert_eq!(objects.snapshot(), before);
        objects.next_wait = u64::MAX;
        assert!(
            objects
                .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        objects.next_wait = 1;
        let wait = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let transition = objects.transitions[0].clone();
        objects.transitions.resize(100_000, transition);
        let before = objects.snapshot();
        assert!(objects.poll_event_wait(&m, &wait, TARGET).is_err());
        assert_eq!(objects.snapshot(), before);
    }

    #[test]
    fn manual_event_remains_signaled_for_each_retained_waiter() {
        let (mut m, mut objects) = fixture();
        objects
            .service(&mut m, 209, [OUT, 0, 0, 1, 0], TARGET)
            .unwrap();
        let handle = m.memory.load_u32(GuestAddr(OUT)).unwrap();
        let a = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        let b = objects
            .retain_event_wait(&m, [handle, 1, 0, 0], TARGET)
            .unwrap();
        assert!(objects.poll_event_wait(&m, &a, TARGET).unwrap());
        assert!(objects.poll_event_wait(&m, &b, TARGET).unwrap());
        assert_eq!(
            objects.objects[0].state,
            ObjectState::Event {
                manual_reset: true,
                signaled: true
            }
        );
    }

    #[test]
    fn child_handle_audit_limit_is_checked_before_any_publication() {
        let (mut machine, mut objects) = fixture();
        objects
            .service(&mut machine, 209, [OUT + 8, 0, 0, 1, 0], TARGET)
            .unwrap();
        let sample = objects.transitions[0].clone();
        objects.transitions.resize(99_999, sample);
        let handle = objects
            .create_thread_handle(&mut machine, 0x8000, OUT, TARGET)
            .unwrap();
        assert_eq!(objects.transitions.len(), 100_000);
        assert_eq!(objects.thread_address(handle), Some(0x8000));
        let before = objects.snapshot();
        let output = machine.memory.read::<8>(GuestAddr(OUT), 4).unwrap();
        assert!(
            objects
                .create_thread_handle(&mut machine, 0x9000, OUT + 4, TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        assert_eq!(objects.child_threads, vec![0x8000]);
        assert_eq!(machine.memory.read::<8>(GuestAddr(OUT), 4).unwrap(), output);
    }

    #[test]
    fn timers_own_inactive_state_and_distinct_handles_without_scheduling_success() {
        let (mut machine, mut objects) = fixture();
        let mut handles = Vec::new();
        for output in [OUT, OUT + 4] {
            assert_eq!(
                objects.service(&mut machine, 215, [output, 0, 0, 0, 0], TARGET),
                Ok(SUCCESS)
            );
            handles.push(machine.memory.load_u32(GuestAddr(output)).unwrap());
        }
        assert_ne!(handles[0], handles[1]);
        let state = objects.snapshot();
        assert_eq!(state.objects.len(), 2);
        assert_ne!(state.objects[0].id, state.objects[1].id);
        assert!(state.objects.iter().all(|o| o.name.is_none()
            && o.state
                == ObjectState::Timer {
                    manual_reset: true,
                    signaled: false,
                    armed: false,
                }));
        for handle in &handles {
            assert!(
                objects
                    .service(&mut machine, 253, [*handle, 1, 0, 0, 0], TARGET)
                    .is_err()
            );
            assert_eq!(objects.snapshot(), state);
        }
        // The original later arming import (250) is not admitted here.
        assert!(
            objects
                .service(&mut machine, 250, [handles[0], OUT + 8, 0, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), state);
        for handle in handles {
            assert_eq!(
                objects.service(&mut machine, 207, [handle, 0, 0, 0, 0], TARGET),
                Ok(SUCCESS)
            );
            assert!(objects.snapshot().transitions.last().unwrap().destroyed);
            assert_eq!(
                objects.service(&mut machine, 207, [handle, 0, 0, 0, 0], TARGET),
                Ok(INVALID_HANDLE)
            );
        }
        assert!(objects.snapshot().objects.is_empty());
        assert!(objects.snapshot().handles.is_empty());
        assert_eq!(
            objects.service(&mut machine, 215, [OUT, 0, 0, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        assert_eq!(objects.snapshot().objects[0].id, 3);
        assert!(machine.memory.load_u32(GuestAddr(OUT)).unwrap() > state.handles[1].handle);
    }

    #[test]
    fn timer_creation_faults_preserve_output_ownership_and_unused_registers() {
        for variant in 0..14 {
            let (mut machine, mut objects) = fixture();
            let mut args = [OUT, 0, 0, 0, 0];
            match variant {
                0 => args[0] = 0,
                1 => args[0] = OUT + 1,
                2 => args[0] = 0x9990,
                3 => args[1] = ATTR,
                4 => args[2] = 1,
                5 => args[2] = u32::MAX,
                6..=8 => machine.invalidate_gpr(variant - 3, 0x7770),
                9 => machine.exclusive_single_thread = false,
                10 => objects.next_handle = 0x5000_0000,
                11 => objects.next_object = u32::MAX,
                12 => objects.handles.resize(
                    LIMIT,
                    ObjectHandle {
                        handle: 0x7770,
                        object_id: 1,
                    },
                ),
                13 => args[0] = OUT + 256,
                _ => unreachable!(),
            }
            let before = objects.snapshot();
            let bytes = machine.memory.read::<256>(GuestAddr(OUT), 4).unwrap();
            assert!(
                objects.service(&mut machine, 215, args, TARGET).is_err(),
                "case {variant}"
            );
            assert_eq!(objects.snapshot(), before, "case {variant}");
            assert_eq!(
                machine.memory.read::<256>(GuestAddr(OUT), 4).unwrap(),
                bytes
            );
        }
        let (mut machine, mut objects) = fixture();
        for register in [6, 7, 13] {
            machine.invalidate_gpr(register, 0x7770);
        }
        assert_eq!(
            objects.service(&mut machine, 215, [OUT, 0, 0, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        for register in [6, 7, 13] {
            assert_eq!(machine.gpr_unknown_origin(register), Some(0x7770));
        }
    }

    #[test]
    fn event_signals_have_real_reset_and_handle_lifetimes() {
        for manual_reset in [false, true] {
            for initially_signaled in [false, true] {
                let (mut machine, mut objects) = fixture();
                let event_type = u32::from(!manual_reset);
                assert_eq!(
                    objects.service(
                        &mut machine,
                        209,
                        [OUT, 0, event_type, u32::from(initially_signaled), 0],
                        TARGET,
                    ),
                    Ok(SUCCESS)
                );
                let handle = machine.memory.load_u32(GuestAddr(OUT)).unwrap();
                let created = objects.snapshot();
                assert_eq!(
                    created.objects[0].state,
                    ObjectState::Event {
                        manual_reset,
                        signaled: initially_signaled,
                    }
                );
                assert_eq!(created.transitions[0].operation, "create");
                assert_ne!(handle, OUT);
                let wait = [handle, 1, 0, 0, 0];
                let result = objects.service(&mut machine, 253, wait, TARGET);
                if initially_signaled {
                    assert_eq!(result, Ok(SUCCESS));
                    assert_eq!(
                        objects.snapshot().objects[0].state,
                        ObjectState::Event {
                            manual_reset,
                            signaled: manual_reset,
                        }
                    );
                } else {
                    assert!(result.is_err());
                    assert_eq!(objects.snapshot(), created);
                }
                let before_second_wait = objects.snapshot();
                let second = objects.service(&mut machine, 253, wait, TARGET);
                if initially_signaled && manual_reset {
                    assert_eq!(second, Ok(SUCCESS));
                } else {
                    assert!(second.is_err());
                    assert_eq!(objects.snapshot(), before_second_wait);
                }
                assert_eq!(
                    objects.service(&mut machine, 207, [handle, 0, 0, 0, 0], TARGET),
                    Ok(SUCCESS)
                );
                let closed = objects.snapshot();
                assert!(closed.objects.is_empty() && closed.handles.is_empty());
                assert!(closed.transitions.last().unwrap().destroyed);
                assert_eq!(
                    objects.service(&mut machine, 207, [handle, 0, 0, 0, 0], TARGET),
                    Ok(INVALID_HANDLE)
                );
                assert_eq!(objects.snapshot(), closed);
            }
        }
    }

    #[test]
    fn event_creation_rejects_unknown_inputs_and_faults_before_ownership_or_output() {
        for variant in 0..14 {
            let (mut machine, mut objects) = fixture();
            let mut args = [OUT, 0, 1, 0, 0];
            match variant {
                0 => args[0] = 0,
                1 => args[0] = OUT + 1,
                2 => args[0] = 0x9990,
                3 => args[1] = ATTR,
                4 => args[2] = 2,
                5 => args[3] = 2,
                6..=9 => machine.invalidate_gpr(variant - 3, 0x7770),
                10 => machine.exclusive_single_thread = false,
                11 => objects.next_handle = 0x5000_0000,
                12 => objects.next_object = u32::MAX,
                13 => objects.handles.resize(
                    LIMIT,
                    ObjectHandle {
                        handle: 0x7770,
                        object_id: 1,
                    },
                ),
                _ => unreachable!(),
            }
            let before = objects.snapshot();
            let bytes = machine.memory.read::<256>(GuestAddr(OUT), 4).unwrap();
            assert!(
                objects.service(&mut machine, 209, args, TARGET).is_err(),
                "case {variant}"
            );
            assert_eq!(objects.snapshot(), before, "case {variant}");
            assert_eq!(
                machine.memory.read::<256>(GuestAddr(OUT), 4).unwrap(),
                bytes
            );
        }
    }

    #[test]
    fn unnamed_events_have_distinct_identity_and_do_not_require_unused_registers() {
        let (mut machine, mut objects) = fixture();
        machine.invalidate_gpr(7, 0x7770);
        machine.invalidate_gpr(13, 0x7774);
        for output in [OUT, OUT + 4] {
            assert_eq!(
                objects.service(&mut machine, 209, [output, 0, 1, 0, 0], TARGET),
                Ok(SUCCESS)
            );
        }
        let state = objects.snapshot();
        assert_eq!(state.objects.len(), 2);
        assert_ne!(state.handles[0].handle, state.handles[1].handle);
        assert_ne!(state.handles[0].object_id, state.handles[1].object_id);
        assert!(state.objects.iter().all(|o| o.name.is_none()));
        assert!(!machine.gpr_known(7) && !machine.gpr_known(13));
    }

    #[test]
    fn named_handles_stop_before_the_reserved_file_namespace() {
        let (mut machine, mut objects) = fixture();
        objects.next_handle = 0x4fff_fffc;
        assert_eq!(
            objects.service(&mut machine, 218, [0xffff_fffe, OUT, 2, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        assert_eq!(
            machine.memory.load_u32(GuestAddr(OUT)).unwrap(),
            0x4fff_fffc
        );
        let before = objects.snapshot();
        assert!(
            objects
                .service(&mut machine, 218, [0xffff_fffe, OUT + 4, 2, 0, 0], TARGET)
                .is_err()
        );
        assert!(
            objects
                .service(&mut machine, 212, [OUT + 4, ATTR, 0, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(OUT + 4)).unwrap(),
            0xa5a5_a5a5
        );
    }

    #[test]
    fn current_thread_duplicates_share_identity_and_outlive_closed_handles() {
        let (mut machine, mut objects) = fixture();
        let mut handles = Vec::new();
        for output in [OUT, OUT + 4] {
            assert_eq!(
                objects.service(&mut machine, 218, [0xffff_fffe, output, 2, 0, 0], TARGET),
                Ok(SUCCESS)
            );
            handles.push(machine.memory.load_u32(GuestAddr(output)).unwrap());
        }
        assert_ne!(handles[0], handles[1]);
        assert!(!handles.contains(&THREAD));
        let initial = objects.snapshot();
        assert_eq!(initial.objects.len(), 1);
        assert_eq!(
            initial.objects[0].state,
            ObjectState::Thread { address: THREAD }
        );
        assert_eq!(initial.handles[0].object_id, initial.handles[1].object_id);
        for handle in handles {
            let before = objects.snapshot();
            assert!(
                objects
                    .service(&mut machine, 253, [handle, 1, 0, 0, 0], TARGET)
                    .is_err()
            );
            assert_eq!(objects.snapshot(), before);
            assert_eq!(
                objects.service(&mut machine, 207, [handle, 0, 0, 0, 0], TARGET),
                Ok(SUCCESS)
            );
            assert!(!objects.snapshot().transitions.last().unwrap().destroyed);
        }
        let closed = objects.snapshot();
        assert!(closed.handles.is_empty());
        assert_eq!(closed.objects, initial.objects);
        assert_eq!(closed.transitions.last().unwrap().remaining_handles, 0);
        assert_eq!(
            objects.service(&mut machine, 218, [0xffff_fffe, OUT + 8, 2, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        let reopened = objects.snapshot();
        assert_eq!(reopened.objects, initial.objects);
        assert_eq!(reopened.handles[0].object_id, initial.objects[0].id);
        assert!(reopened.handles[0].handle > initial.handles[1].handle);
        assert_eq!(
            machine.memory.read::<4>(GuestAddr(OUT + 12), 4).unwrap(),
            [0xa5; 4]
        );
    }

    #[test]
    fn thread_duplicate_rejects_unestablished_context_and_arguments_transactionally() {
        for variant in 0..18 {
            let (mut machine, mut objects) = fixture();
            let mut args = [0xffff_fffe, OUT, 2, 0, 0];
            match variant {
                0 => args[0] = u32::MAX,
                1 => args[0] = 0x4000_0000,
                2 => args[1] = 0,
                3 => args[1] = OUT + 1,
                4 => args[1] = 0x9990,
                5 => args[2] = 0,
                6 => args[2] = 1,
                7 => args[2] = 3,
                8..=10 => machine.invalidate_gpr(variant - 5, 0x7770),
                11 => machine.invalidate_gpr(13, 0x7770),
                12 => machine.memory.store_u32(GuestAddr(0x1100), 0).unwrap(),
                13 => machine.memory.store_u32(GuestAddr(0x1150), 1).unwrap(),
                14 => machine.exclusive_single_thread = false,
                15 => objects.next_handle = 0xffff_fffc,
                16 => objects.next_object = u32::MAX,
                17 => objects.handles.resize(
                    LIMIT,
                    ObjectHandle {
                        handle: 0x7770,
                        object_id: 1,
                    },
                ),
                _ => unreachable!(),
            }
            let before = objects.snapshot();
            let bytes = machine.memory.read::<256>(GuestAddr(OUT), 4).unwrap();
            let registers = machine.ctx.gpr;
            assert!(
                objects.service(&mut machine, 218, args, TARGET).is_err(),
                "case {variant}"
            );
            assert_eq!(objects.snapshot(), before, "case {variant}");
            assert_eq!(
                machine.memory.read::<256>(GuestAddr(OUT), 4).unwrap(),
                bytes
            );
            assert_eq!(machine.ctx.gpr, registers);
        }
    }

    #[test]
    fn mutant_reopen_shares_ownership_recursion_and_close_lifetime() {
        let (mut machine, mut objects) = fixture();
        let first = create(&mut machine, &mut objects, 0);
        assert_eq!(
            objects.service(&mut machine, 212, [OUT + 4, ATTR, 1, 0, 0], TARGET),
            Ok(NAME_EXISTS)
        );
        let second = machine.memory.load_u32(GuestAddr(OUT + 4)).unwrap();
        assert_ne!(first, second);
        assert_eq!(objects.snapshot().objects.len(), 1);
        assert_eq!(
            objects.snapshot().objects[0].state,
            ObjectState::Mutant {
                owner: None,
                recursion: 0
            }
        );
        for handle in [first, second] {
            assert_eq!(
                objects.service(&mut machine, 253, [handle, 1, 0, 0, 0], TARGET),
                Ok(SUCCESS)
            );
        }
        assert_eq!(
            objects.snapshot().objects[0].state,
            ObjectState::Mutant {
                owner: Some(THREAD),
                recursion: 2
            }
        );
        assert_eq!(
            objects.service(&mut machine, 207, [first, 0, 0, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        let before = objects.snapshot();
        assert!(
            objects
                .service(&mut machine, 207, [second, 0, 0, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        for _ in 0..2 {
            assert_eq!(
                objects.service(&mut machine, 242, [second, 0, 0, 0, 0], TARGET),
                Ok(SUCCESS)
            );
        }
        assert_eq!(
            objects.service(&mut machine, 242, [second, 0, 0, 0, 0], TARGET),
            Ok(MUTANT_NOT_OWNED)
        );
        assert_eq!(
            objects.service(&mut machine, 207, [second, 0, 0, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        let snapshot = objects.snapshot();
        assert!(snapshot.objects.is_empty() && snapshot.handles.is_empty());
        assert_eq!(
            snapshot
                .transitions
                .iter()
                .map(|t| t.operation)
                .collect::<Vec<_>>(),
            [
                "create", "open", "acquire", "acquire", "close", "release", "release", "close"
            ]
        );
        assert!(snapshot.transitions.last().unwrap().destroyed);
        assert_eq!(snapshot.transitions.last().unwrap().remaining_handles, 0);
        assert_eq!(
            objects.service(&mut machine, 253, [first, 1, 0, 0, 0], TARGET),
            Ok(INVALID_HANDLE)
        );
        let recreated = create(&mut machine, &mut objects, 1);
        assert_ne!(recreated, first);
        assert_eq!(objects.snapshot().objects[0].id, 2);
    }

    #[test]
    fn semaphore_release_wait_and_failed_writes_preserve_real_counts() {
        let (mut machine, mut objects) = fixture();
        assert_eq!(
            objects.service(&mut machine, 213, [OUT, ATTR, 0, 3, 0], TARGET),
            Ok(SUCCESS)
        );
        let handle = machine.memory.load_u32(GuestAddr(OUT)).unwrap();
        let before = objects.snapshot();
        assert!(
            objects
                .service(&mut machine, 253, [handle, 1, 0, 0, 0], TARGET)
                .is_err()
        );
        assert!(
            objects
                .service(&mut machine, 243, [handle, 2, 0x9990, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
        assert_eq!(
            objects.service(&mut machine, 243, [handle, 2, OUT + 4, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        assert_eq!(machine.memory.load_u32(GuestAddr(OUT + 4)).unwrap(), 0);
        assert_eq!(
            objects.service(&mut machine, 253, [handle, 1, 0, 0, 0], TARGET),
            Ok(SUCCESS)
        );
        let before = objects.snapshot();
        let previous = machine.memory.load_u32(GuestAddr(OUT + 4)).unwrap();
        for release in [0, 3, u32::MAX] {
            assert!(
                objects
                    .service(&mut machine, 243, [handle, release, OUT + 4, 0, 0], TARGET)
                    .is_err()
            );
            assert_eq!(objects.snapshot(), before);
            assert_eq!(
                machine.memory.load_u32(GuestAddr(OUT + 4)).unwrap(),
                previous
            );
        }
        assert_eq!(
            objects.snapshot().objects[0].state,
            ObjectState::Semaphore {
                count: 1,
                maximum: 3
            }
        );
        assert_eq!(
            objects.service(&mut machine, 242, [handle, 0, 0, 0, 0], TARGET),
            Ok(INVALID_HANDLE)
        );
    }

    #[test]
    fn unsupported_namespace_bad_ranges_and_unknown_inputs_are_transactional() {
        for invalid in [0, 1, 2, 3, 4, 5, 6, 7] {
            let (mut machine, mut objects) = fixture();
            let mut args = [OUT, ATTR, 0, 0, 0];
            match invalid {
                0 => args[0] = OUT + 1,
                1 => args[0] = 0x9990,
                2 => machine.memory.store_u32(GuestAddr(ATTR), 0).unwrap(),
                3 => machine.memory.store_u32(GuestAddr(ATTR + 8), 0x40).unwrap(),
                4 => machine.memory.write(GuestAddr(0x3040), [0x5c], 1).unwrap(),
                5 => machine.invalidate_gpr(4, 0x7777),
                6 => machine.invalidate_gpr(13, 0x7777),
                7 => machine.exclusive_single_thread = false,
                _ => unreachable!(),
            }
            let before = objects.snapshot();
            let bytes = machine.memory.read::<256>(GuestAddr(OUT), 4).unwrap();
            assert!(objects.service(&mut machine, 212, args, TARGET).is_err());
            assert_eq!(objects.snapshot(), before);
            assert_eq!(
                machine.memory.read::<256>(GuestAddr(OUT), 4).unwrap(),
                bytes
            );
        }
    }

    #[test]
    fn unsupported_wait_forms_and_foreign_thread_do_not_acquire() {
        let (mut machine, mut objects) = fixture();
        let handle = create(&mut machine, &mut objects, 0);
        let before = objects.snapshot();
        for args in [
            [handle, 0, 0, 0, 0],
            [handle, 1, 1, 0, 0],
            [handle, 1, 0, OUT, 0],
        ] {
            assert!(objects.service(&mut machine, 253, args, TARGET).is_err());
            assert_eq!(objects.snapshot(), before);
        }
        machine
            .memory
            .store_u32(GuestAddr(0x1100), THREAD + 4)
            .unwrap();
        assert!(
            objects
                .service(&mut machine, 253, [handle, 1, 0, 0, 0], TARGET)
                .is_err()
        );
        assert_eq!(objects.snapshot(), before);
    }

    #[test]
    fn colliding_object_type_preserves_output_and_existing_state() {
        let (mut machine, mut objects) = fixture();
        create(&mut machine, &mut objects, 0);
        let before = objects.snapshot();
        assert_eq!(
            objects.service(&mut machine, 213, [OUT + 4, ATTR, 0, 3, 0], TARGET),
            Ok(INVALID_HANDLE)
        );
        assert_eq!(objects.snapshot(), before);
        assert_eq!(
            machine.memory.load_u32(GuestAddr(OUT + 4)).unwrap(),
            0xa5a5a5a5
        );
    }

    #[test]
    fn failed_release_with_output_does_not_guess_console_failure_write() {
        let (mut machine, mut objects) = fixture();
        let mutant = create(&mut machine, &mut objects, 0);
        let before = objects.snapshot();
        for handle in [mutant, 0x9990] {
            assert!(
                objects
                    .service(&mut machine, 243, [handle, 1, OUT + 4, 0, 0], TARGET)
                    .is_err()
            );
            assert_eq!(objects.snapshot(), before);
            assert_eq!(
                machine.memory.load_u32(GuestAddr(OUT + 4)).unwrap(),
                0xa5a5a5a5
            );
            assert_eq!(
                objects.service(&mut machine, 243, [handle, 1, 0, 0, 0], TARGET),
                Ok(INVALID_HANDLE)
            );
        }
    }
}
