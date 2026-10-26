//! Explicit frontend for real title threads. Ordinary Services still
//! rejects creation: a coordinator must supply the actual compiled runner.
use super::host_thread::{HostThread, HostThreadPhase};
use super::{NativeKernel, ServiceCall};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;

const FIRST_CHILD_BASE: u32 = 0x7200_0000;
const CHILD_STRIDE: u32 = 0x0010_0000;
const MAX_CHILDREN: u32 = 128;
pub(super) const THREAD_SIGNAL_OFFSET: u32 = 4;
pub(super) const THREAD_EXIT_CODE_OFFSET: u32 = 0x140;
pub(super) const THREAD_STILL_ACTIVE: u32 = 259;

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

pub struct ThreadCreateRequest {
    target: u32,
    call_index: usize,
    caller: u32,
    args: [u32; 7],
    start: u64,
    parameter: u64,
}
pub struct ThreadResumeRequest {
    target: u32,
    call_index: usize,
    caller: u32,
    handle: u32,
    output: u32,
}
pub struct ThreadExitRequest {
    code: u32,
    target: u32,
    call_index: usize,
    caller: u32,
}
pub enum ThreadServiceRequest {
    Create(ThreadCreateRequest),
    Resume(ThreadResumeRequest),
    Exit(ThreadExitRequest),
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ChildThreadLayout {
    pub id: u32,
    pub stack_base: u32,
    pub stack_size: u32,
    pub tls: u32,
    pub processor_control: u32,
    pub thread: u32,
    pub entry: u32,
    pub start: u64,
    pub parameter: u64,
}

impl ChildThreadLayout {
    /// Native initialization policy: fresh zero registers, as for initial boot,
    /// with established ABI arguments. No parent register or RAM copy occurs.
    /// LR=0 is an unsupported return sentinel; the original runtime must exit.
    pub fn make_machine(self) -> Machine {
        let mut machine = Machine::default();
        machine.ctx.gpr[1] = u64::from(self.stack_base + self.stack_size - 256);
        machine.ctx.gpr[3] = self.start;
        machine.ctx.gpr[4] = self.parameter;
        machine.ctx.gpr[13] = u64::from(self.processor_control);
        machine.ctx.lr = 0;
        machine
    }
}

pub struct PreparedThreadSpawn {
    request: ThreadCreateRequest,
    layout: ChildThreadLayout,
    mappings: Vec<(GuestAddr, Vec<u8>)>,
    charged_bytes: u64,
}
impl PreparedThreadSpawn {
    pub fn layout(&self) -> ChildThreadLayout {
        self.layout
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct CommittedThreadSpawn {
    pub handle: u32,
    pub layout: ChildThreadLayout,
    pub creation_flags: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChildThreadSnapshot {
    pub handle: u32,
    pub layout: ChildThreadLayout,
    pub exit_code: Option<u32>,
    pub phase: String,
    pub creation_flags: u32,
}

pub(super) struct NativeThreadRuntime {
    template: Vec<u8>,
    slot_count: u32,
    stack_size: u32,
    next_id: u32,
    children: Vec<ChildThreadSnapshot>,
}

impl NativeThreadRuntime {
    pub(super) fn stack_contains(&self, thread: u32, pcr: u32, stack: u32, bytes: usize) -> bool {
        self.children.iter().any(|child| {
            child.layout.thread == thread
                && child.layout.processor_control == pcr
                && child.exit_code.is_none()
                && stack >= child.layout.stack_base
                && u64::from(stack)
                    .checked_add(bytes as u64)
                    .is_some_and(|end| {
                        end <= u64::from(child.layout.stack_base)
                            + u64::from(child.layout.stack_size)
                    })
        })
    }
    pub(super) fn has_children(&self) -> bool {
        !self.children.is_empty()
    }
    pub(super) fn new(template: Vec<u8>, slot_count: u32, stack_size: u32) -> Self {
        Self {
            template,
            slot_count,
            stack_size,
            next_id: 2,
            children: Vec::new(),
        }
    }
}

impl NativeKernel {
    /// A frame in the current registered native title thread's owned stack.
    /// Source callers provide their exact frame size; this does not create or
    /// migrate a thread or infer ownership merely from mapped RAM.
    pub(super) fn validate_owned_title_frame(
        &self,
        machine: &Machine,
        caller: u32,
        stack: u32,
        bytes: usize,
        target: u32,
    ) -> Result<(), Fault> {
        let pcr = u32::try_from(machine.ctx.gpr[13]).map_err(|_| unavailable(target))?;
        let owned = if self.thread_objects.is_initial_thread(caller) {
            self.virtual_memory.initial_stack_contains(stack, bytes)
        } else {
            self.thread_runtime
                .stack_contains(caller, pcr, stack, bytes)
        };
        if !owned || !stack.is_multiple_of(16) {
            return Err(unavailable(target));
        }
        machine.memory.validate_range(GuestAddr(stack), bytes, 16)?;
        if u64::from(machine.memory.load_u32(GuestAddr(stack))?) != u64::from(stack) + bytes as u64
        {
            return Err(unavailable(target));
        }
        Ok(())
    }
    /// Intercept only lifecycle imports whose ABI is independently verified.
    /// Returning None delegates every other service to the existing kernel.
    pub fn thread_service_request(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<ThreadServiceRequest>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xboxkrnl.exe" || !matches!(ordinal, 13 | 25 | 245) {
            return Ok(None);
        }
        let ordinal = *ordinal;
        let count = match ordinal {
            13 => 7,
            245 => 2,
            _ => 1,
        };
        let call_index = self.calls.len();
        self.calls.push(ServiceCall {
            library: library.clone(),
            ordinal,
            target,
            arguments: (0..count)
                .map(|i| {
                    machine
                        .gpr_known(3 + i)
                        .then_some(machine.ctx.gpr[3 + i] as u32)
                })
                .collect(),
            result: None,
            completed: false,
            outputs: Vec::new(),
        });
        machine.require_known_gprs((((1 << count) - 1) << 3) | (1 << 13))?;
        let caller = self.thread_objects.validate_current(machine, target)?;
        for index in 3..3 + count {
            let value = machine.ctx.gpr[index];
            if value != u64::from(value as u32) && value != value as u32 as i32 as i64 as u64 {
                return Err(unavailable(target));
            }
        }
        Ok(Some(match ordinal {
            13 => ThreadServiceRequest::Create(ThreadCreateRequest {
                target,
                call_index,
                caller,
                args: std::array::from_fn(|i| machine.ctx.gpr[3 + i] as u32),
                start: machine.ctx.gpr[7],
                parameter: machine.ctx.gpr[8],
            }),
            245 => ThreadServiceRequest::Resume(ThreadResumeRequest {
                target,
                call_index,
                caller,
                handle: machine.ctx.gpr[3] as u32,
                output: machine.ctx.gpr[4] as u32,
            }),
            25 => ThreadServiceRequest::Exit(ThreadExitRequest {
                target,
                call_index,
                caller,
                code: machine.ctx.gpr[3] as u32,
            }),
            _ => unreachable!(),
        }))
    }

    /// Prepare owned buffers without publishing guest mappings, IDs or handles.
    /// Dropping this value after a host-spawn failure has no visible title effect.
    pub fn prepare_spawn(
        &mut self,
        machine: &Machine,
        request: ThreadCreateRequest,
    ) -> Result<PreparedThreadSpawn, Fault> {
        let args = request.args;
        let target = request.target;
        if self.thread_objects.validate_current(machine, target)? != request.caller {
            return Err(unavailable(target));
        }
        let suspended_crt = args[6] == 1 && args[4] == 0x82c8_bae0 && args[5] != 0;
        let direct_worker = matches!(args[4], 0x82c6_7620 | 0x82c6_4e50);
        let running_idle = args[6] == 0
            && direct_worker
            && args[5] == 0
            && target == 0x82d0_8b6c
            && machine.last_pc == Some(0x82c7_fb14)
            && machine.memory.load_u32(GuestAddr(0x82c7_fb14))? == 0x4808_9059;
        if running_idle {
            machine.require_known_gprs(1 << 1)?;
            let stack = machine.ctx.gpr[1];
            let low = stack as u32;
            if (stack != u64::from(low) && stack != low as i32 as i64 as u64)
                || !low.is_multiple_of(16)
                || low.checked_add(0x50) != Some(args[0])
                || low.checked_add(0xb0) != Some(args[2])
            {
                return Err(unavailable(target));
            }
        }
        if args[0] == 0
            || args[2] == 0
            || args[0] == args[2]
            || args[1] != 0
            || args[3] != 0x82c8_0090
            || !(suspended_crt || running_idle)
        {
            return Err(unavailable(target));
        }
        for address in [args[0], args[2], args[3], args[4]]
            .into_iter()
            .chain(suspended_crt.then_some(args[5]))
        {
            machine.memory.validate_range(GuestAddr(address), 4, 4)?;
        }
        let state = &self.thread_runtime;
        if state.next_id < 2
            || state.next_id - 2 >= MAX_CHILDREN
            || state.slot_count != 64
            || state.template.len() != 8
            || state.stack_size != 262144
        {
            return Err(unavailable(target));
        }
        let base = FIRST_CHILD_BASE + (state.next_id - 2) * CHILD_STRIDE;
        let layout = ChildThreadLayout {
            id: state.next_id,
            stack_base: base,
            stack_size: state.stack_size,
            tls: base + 0x80000,
            processor_control: base + 0x81000,
            thread: base + 0x82000,
            entry: args[3],
            start: request.start,
            parameter: request.parameter,
        };
        let mut tls = vec![0; state.template.len() + state.slot_count as usize * 4];
        tls[..state.template.len()].copy_from_slice(&state.template);
        let word = |value: u32| value.to_be_bytes().to_vec();
        let mappings = vec![
            (
                GuestAddr(layout.stack_base),
                vec![0; layout.stack_size as usize],
            ),
            (GuestAddr(layout.tls), tls),
            (GuestAddr(layout.processor_control), word(layout.tls)),
            (
                GuestAddr(layout.processor_control + 0x100),
                word(layout.thread),
            ),
            (GuestAddr(layout.processor_control + 0x150), word(0)),
            // These two reached words belong to the native thread lifecycle.
            // Suspension does not terminate a thread. The pending code is our
            // native policy; the original query ignores it until signaled.
            (GuestAddr(layout.thread + THREAD_SIGNAL_OFFSET), word(0)),
            (
                GuestAddr(layout.thread + THREAD_EXIT_CODE_OFFSET),
                word(THREAD_STILL_ACTIVE),
            ),
            (
                GuestAddr(layout.thread + 0x68),
                word(layout.tls + state.template.len() as u32),
            ),
            (GuestAddr(layout.thread + 0x73), vec![1]),
            (GuestAddr(layout.thread + 0x14c), word(layout.id)),
            (GuestAddr(layout.thread + 0x160), word(0)),
        ];
        for (address, bytes) in &mappings {
            if !machine.memory.range_is_unmapped(*address, bytes.len()) {
                return Err(unavailable(target));
            }
        }
        // One stack plus three distinct runtime pages, charged in the same
        // process-wide mapped-page budget as title virtual/physical allocations.
        let charged_bytes = u64::from(layout.stack_size) + 3 * 4096;
        self.virtual_memory
            .validate_runtime_pages(machine, charged_bytes, target)?;
        self.thread_runtime
            .children
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        Ok(PreparedThreadSpawn {
            request,
            layout,
            mappings,
            charged_bytes,
        })
    }

    pub fn commit_spawn(
        &mut self,
        machine: &mut Machine,
        prepared: PreparedThreadSpawn,
        host: &HostThread,
    ) -> Result<CommittedThreadSpawn, Fault> {
        let PreparedThreadSpawn {
            request,
            layout,
            mappings,
            charged_bytes,
        } = prepared;
        let target = request.target;
        if self.thread_objects.validate_current(machine, target)? != request.caller {
            return Err(unavailable(target));
        }
        if layout.id != self.thread_runtime.next_id
            || host.control().phase().map_err(|_| unavailable(target))? != HostThreadPhase::Prepared
            || self
                .calls
                .get(request.call_index)
                .is_none_or(|call| call.completed || call.target != target || call.ordinal != 13)
        {
            return Err(unavailable(target));
        }
        for address in [request.args[0], request.args[2]] {
            machine.memory.validate_range(GuestAddr(address), 4, 4)?;
        }
        self.virtual_memory
            .validate_runtime_pages(machine, charged_bytes, target)?;
        self.thread_runtime
            .children
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let running = request.args[6] == 0;
        let publish = || {
            let rollback: Vec<_> = mappings
                .iter()
                .map(|(address, bytes)| (*address, bytes.len()))
                .collect();
            machine.memory.map_regions_atomic(mappings)?;
            let result = (|| {
                self.tls
                    .register_thread(machine, layout.thread, layout.tls + 8, target)?;
                self.thread_objects
                    .register(layout.thread, host.control(), target)?;
                self.named_objects.create_thread_handle(
                    machine,
                    layout.thread,
                    request.args[0],
                    target,
                )
            })();
            let handle = match result {
                Ok(handle) => handle,
                Err(error) => {
                    self.thread_objects.rollback_registration(layout.thread);
                    let _ = self.tls.unregister_thread(layout.thread, target);
                    for (address, bytes) in rollback {
                        machine.memory.unmap_exact(address, bytes)?;
                    }
                    return Err(error);
                }
            };
            // Exclusive lease keeps the prevalidated output mappings unchanged.
            machine
                .memory
                .store_u32(GuestAddr(request.args[2]), layout.id)?;
            self.thread_runtime.next_id += 1;
            self.thread_runtime.children.push(ChildThreadSnapshot {
                handle,
                layout,
                exit_code: None,
                phase: if running { "Running" } else { "Suspended" }.into(),
                creation_flags: request.args[6],
            });
            self.finish_thread_service(machine, request.call_index, Some(0));
            Ok(CommittedThreadSpawn {
                handle,
                layout,
                creation_flags: request.args[6],
            })
        };
        if running {
            host.control().commit_running_with(target, publish)
        } else {
            host.control().commit_with(target, publish)
        }
    }

    pub fn resume_thread(
        &mut self,
        machine: &mut Machine,
        request: ThreadResumeRequest,
    ) -> Result<(), Fault> {
        if self
            .thread_objects
            .validate_current(machine, request.target)?
            != request.caller
        {
            return Err(unavailable(request.target));
        }
        if request.output == 0 {
            return Err(unavailable(request.target));
        }
        machine
            .memory
            .validate_range(GuestAddr(request.output), 4, 4)?;
        let address = self
            .named_objects
            .thread_address(request.handle)
            .ok_or_else(|| unavailable(request.target))?;
        let control = self
            .thread_objects
            .control(address)
            .ok_or_else(|| unavailable(request.target))?;
        let previous = control.resume().map_err(|_| unavailable(request.target))?;
        machine
            .memory
            .store_u32(GuestAddr(request.output), previous)?;
        self.finish_thread_service(machine, request.call_index, Some(0));
        Ok(())
    }

    /// Completes the real non-returning exit request. The coordinator must then
    /// unwind this title call stack and release its lease; it must not continue.
    pub fn complete_thread_exit(
        &mut self,
        machine: &mut Machine,
        request: ThreadExitRequest,
    ) -> Result<u32, Fault> {
        let address = self
            .thread_objects
            .validate_current(machine, request.target)?;
        if address != request.caller {
            return Err(unavailable(request.target));
        }
        let child = self
            .thread_runtime
            .children
            .iter_mut()
            .find(|child| child.layout.thread == address)
            .ok_or_else(|| unavailable(request.target))?;
        if child.exit_code.is_some() {
            return Err(unavailable(request.target));
        }
        // Validate every published field before removing the TLS registration
        // or changing any lifecycle state. The exclusive process lease keeps
        // these mappings stable through both stores, so no observer can see a
        // terminated signal paired with a pending exit code.
        let signal = GuestAddr(address + THREAD_SIGNAL_OFFSET);
        let exit_code = GuestAddr(address + THREAD_EXIT_CODE_OFFSET);
        if machine.memory.load_u32(signal)? != 0
            || machine.memory.load_u32(exit_code)? != THREAD_STILL_ACTIVE
        {
            return Err(unavailable(request.target));
        }
        self.tls.unregister_thread(address, request.target)?;
        machine.memory.store_u32(exit_code, request.code)?;
        machine.memory.store_u32(signal, 1)?;
        child.exit_code = Some(request.code);
        self.finish_thread_service(machine, request.call_index, None);
        Ok(request.code)
    }

    fn finish_thread_service(&mut self, machine: &mut Machine, index: usize, result: Option<u64>) {
        if let Some(value) = result {
            machine.ctx.gpr[3] = value;
            machine.mark_gprs_known(1 << 3);
        }
        self.calls[index].result = result;
        self.calls[index].completed = true;
    }

    pub fn child_threads_snapshot(&self) -> Vec<ChildThreadSnapshot> {
        self.thread_runtime
            .children
            .iter()
            .cloned()
            .map(|mut child| {
                child.phase = self
                    .thread_objects
                    .control(child.layout.thread)
                    .and_then(|control| control.phase().ok())
                    .map_or_else(|| "Unavailable".into(), |phase| format!("{phase:?}"));
                child
            })
            .collect()
    }

    /// Translate only the original MSVC thread-name notification to an actual
    /// native description update. This does not dispatch or swallow general SEH.
    pub(super) fn notify_thread_name(
        &mut self,
        machine: &mut Machine,
        target: u32,
    ) -> Result<(), Fault> {
        self.thread_objects.validate_current(machine, target)?;
        let pointer = machine.ctx.gpr[3];
        if pointer == 0
            || (pointer != u64::from(pointer as u32)
                && pointer != pointer as u32 as i32 as i64 as u64)
        {
            return Err(unavailable(target));
        }
        let bytes = machine.memory.read::<36>(GuestAddr(pointer as u32), 4)?;
        let fields: [u32; 9] = std::array::from_fn(|i| {
            u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().expect("four bytes"))
        });
        if fields[0] != 0x406d1388
            || fields[1] != 0
            || fields[2] != 0
            || fields[3] != 0x82c76c70
            || fields[4] != 4
            || fields[5] != 0x1000
            || fields[6] == 0
            || fields[8] != 0
        {
            return Err(unavailable(target));
        }
        let child = self
            .thread_runtime
            .children
            .iter()
            .find(|child| child.layout.id == fields[7] && child.exit_code.is_none())
            .ok_or_else(|| unavailable(target))?;
        let address = child.layout.thread;
        let mut name = String::new();
        for index in 0..32u32 {
            let at = fields[6]
                .checked_add(index)
                .ok_or_else(|| unavailable(target))?;
            let byte = machine.memory.read::<1>(GuestAddr(at), 1)?[0];
            if byte == 0 {
                if name.is_empty() {
                    return Err(unavailable(target));
                }
                self.thread_objects
                    .describe_suspended_child(machine, address, name, target)?;
                // The original wrapper establishes no return value for this notification.
                machine.invalidate_gpr(3, target);
                return Ok(());
            }
            if !(0x20..=0x7e).contains(&byte) {
                return Err(unavailable(target));
            }
            name.push(char::from(byte));
        }
        Err(unavailable(target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_thread::HostThreadExit;
    use ppc_runtime::Services;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    const CREATE: u32 = 0x2100;
    const RESUME: u32 = 0x2110;
    const EXIT: u32 = 0x2120;
    const ALLOC_TLS: u32 = 0x2130;
    const GET_TLS: u32 = 0x2140;
    const SET_TLS: u32 = 0x2150;
    const REFERENCE: u32 = 0x2160;
    const DEREFERENCE: u32 = 0x2170;
    const PRIORITY: u32 = 0x2180;
    const AFFINITY: u32 = 0x2190;
    const NAME: u32 = 0x21a0;

    fn fixture() -> (Machine, NativeKernel) {
        let (mut machine, mut kernel) = crate::tests::fixture();
        machine.exclusive_single_thread = true;
        machine.ctx.gpr[13] = 0x6000;
        machine
            .memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4004), 0_u32.to_be_bytes().to_vec()),
                (
                    GuestAddr(0x4140),
                    THREAD_STILL_ACTIVE.to_be_bytes().to_vec(),
                ),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(0x4068), 0x5000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x5000), vec![0; 256]),
                (GuestAddr(0x3000), vec![0xa5; 32]),
                (GuestAddr(0x82c80090), vec![0; 4]),
                (GuestAddr(0x82c8bae0), vec![0; 4]),
            ])
            .unwrap();
        for (address, ordinal) in [
            (CREATE, 13),
            (RESUME, 245),
            (EXIT, 25),
            (ALLOC_TLS, 338),
            (GET_TLS, 340),
            (SET_TLS, 341),
            (REFERENCE, 272),
            (DEREFERENCE, 261),
            (PRIORITY, 153),
            (AFFINITY, 151),
            (NAME, 310),
        ] {
            kernel
                .imports
                .insert(address, ("xboxkrnl.exe".into(), ordinal));
        }
        inputs(&mut machine);
        (machine, kernel)
    }

    fn inputs(machine: &mut Machine) {
        for (i, value) in [
            0x3000,
            0,
            0x3004,
            0xffff_ffff_82c8_0090,
            0xffff_ffff_82c8_bae0,
            0x3018,
            1,
        ]
        .into_iter()
        .enumerate()
        {
            machine.ctx.gpr[3 + i] = value;
            machine.mark_gprs_known(1 << (3 + i));
        }
    }
    fn prepare(machine: &Machine, kernel: &mut NativeKernel) -> PreparedThreadSpawn {
        let Some(ThreadServiceRequest::Create(request)) =
            kernel.thread_service_request(machine, CREATE).unwrap()
        else {
            panic!("create request")
        };
        kernel.prepare_spawn(machine, request).unwrap()
    }

    fn direct_inputs(machine: &mut Machine, kernel: &mut NativeKernel, start: u32) {
        machine
            .memory
            .map(
                GuestAddr(0x82c7_fb14),
                0x4808_9059_u32.to_be_bytes().to_vec(),
            )
            .unwrap();
        machine.memory.map(GuestAddr(start), vec![0; 4]).unwrap();
        kernel
            .imports
            .insert(0x82d0_8b6c, ("xboxkrnl.exe".into(), 13));
        machine.last_pc = Some(0x82c7_fb14);
        machine.ctx.gpr[1] = 0x3000;
        machine.ctx.gpr[3..10].copy_from_slice(&[
            0x3050,
            0,
            0x30b0,
            0xffff_ffff_82c8_0090,
            start as i32 as i64 as u64,
            0,
            0,
        ]);
        // Both outputs belong to the original wrapper's established stack.
        machine
            .memory
            .map(GuestAddr(0x3020), vec![0xa5; 0xa0])
            .unwrap();
        machine.mark_gprs_known((1 << 1) | (0x7f << 3));
    }

    #[test]
    fn direct_workers_start_after_publication_without_a_resume_import() {
        use ppc_runtime::process::ProcessCoordinator;
        for start in [0x82c6_7620, 0x82c6_4e50] {
            let (mut parent, mut kernel) = fixture();
            direct_inputs(&mut parent, &mut kernel, start);
            let process = ProcessCoordinator::new(std::mem::take(&mut parent.memory), kernel);
            let (finished, observe) = mpsc::sync_channel(1);
            let mut host = None;
            {
                let mut lease = process.lease(&mut parent).unwrap();
                lease
                    .run(|machine, services| {
                        let Some(ThreadServiceRequest::Create(request)) = services
                            .kernel_mut()?
                            .thread_service_request(machine, 0x82d0_8b6c)?
                        else {
                            panic!("create");
                        };
                        let prepared = services.kernel_mut()?.prepare_spawn(machine, request)?;
                        let layout = prepared.layout();
                        assert_eq!(layout.start as u32, start);
                        assert_eq!(layout.parameter, 0);
                        let child_process = services.coordinator();
                        let worker =
                            HostThread::spawn_suspended("direct-leased-worker".into(), move || {
                                let mut child = layout.make_machine();
                                child_process.lease(&mut child)?.run(|machine, services| {
                                    assert_eq!(machine.ctx.gpr[4], 0);
                                    assert_eq!(
                                        machine.memory.load_u32(GuestAddr(0x30b0))?,
                                        layout.id
                                    );
                                    assert_ne!(
                                        machine.memory.load_u32(GuestAddr(0x3050))?,
                                        0xa5a5_a5a5
                                    );
                                    assert_eq!(
                                        services.kernel_mut()?.child_threads_snapshot()[0]
                                            .creation_flags,
                                        0
                                    );
                                    machine.memory.store_u32(GuestAddr(0x3010), 0x1234_5678)?;
                                    Ok(())
                                })?;
                                assert_eq!(child.memory.regions().count(), 0);
                                finished.send(()).unwrap();
                                Ok(19)
                            })
                            .map_err(|_| unavailable(0x82d0_8b6c))?;
                        host = Some(worker);
                        let committed = services.kernel_mut()?.commit_spawn(
                            machine,
                            prepared,
                            host.as_ref().unwrap(),
                        )?;
                        assert_eq!(committed.creation_flags, 0);
                        services.with_released(machine, || {
                            observe
                                .recv_timeout(std::time::Duration::from_secs(5))
                                .map_err(|_| Fault::NativeProcessUnavailable)?;
                            Ok(())
                        })?;
                        assert_eq!(machine.memory.load_u32(GuestAddr(0x3010))?, 0x1234_5678);
                        assert_eq!(services.kernel_mut()?.calls.len(), 1);
                        Ok(())
                    })
                    .unwrap();
            }
            assert_eq!(
                host.unwrap().join().unwrap(),
                HostThreadExit::Returned(Ok(19))
            );
            process.stop(Fault::ExecutionBudgetExhausted);
            let (_, kernel) = process.take_stopped_state().unwrap();
            assert!(kernel.calls[0].completed);
            assert_eq!(kernel.child_threads_snapshot()[0].phase, "Exited");
        }
    }

    #[test]
    fn direct_creation_rejects_unverified_forms_before_publishing() {
        for case in 0..8 {
            let (mut machine, mut kernel) = fixture();
            direct_inputs(&mut machine, &mut kernel, 0x82c6_7620);
            match case {
                0 => machine.last_pc = Some(0x82c7_fb18),
                1 => machine.memory.store_u32(GuestAddr(0x82c7_fb14), 0).unwrap(),
                2 => machine.ctx.gpr[7] = 0x82c6_7624,
                3 => machine.ctx.gpr[8] = 0x3000,
                4 => machine.ctx.gpr[9] = 2,
                5 => machine.ctx.gpr[3] = 0x3054,
                6 => machine.ctx.gpr[5] = 0x30b4,
                _ => machine.invalidate_gpr(1, 0x1234),
            }
            let before: Vec<_> = machine
                .memory
                .regions()
                .map(|(a, b)| (a, b.to_vec()))
                .collect();
            let Some(ThreadServiceRequest::Create(request)) = kernel
                .thread_service_request(&machine, 0x82d0_8b6c)
                .unwrap()
            else {
                panic!("create");
            };
            assert!(kernel.prepare_spawn(&machine, request).is_err());
            assert!(kernel.child_threads_snapshot().is_empty());
            assert!(kernel.named_objects_snapshot().handles.is_empty());
            assert_eq!(kernel.thread_runtime.next_id, 2);
            assert_eq!(
                machine
                    .memory
                    .regions()
                    .map(|(a, b)| (a, b.to_vec()))
                    .collect::<Vec<_>>(),
                before
            );
            assert!(!kernel.calls[0].completed);
        }
    }

    #[cfg(windows)]
    #[test]
    fn original_name_notification_updates_actual_parked_child_and_consumes_only_r3() {
        let (mut machine, mut kernel) = fixture();
        let prepared = prepare(&machine, &mut kernel);
        let parent = native_platform::thread::CurrentThread::bind();
        let parent_name = parent.description().unwrap();
        let host = HostThread::spawn_suspended("before-description".into(), || {
            assert_eq!(
                native_platform::thread::CurrentThread::bind()
                    .description()
                    .unwrap(),
                "load_thread"
            );
            Ok(0)
        })
        .unwrap();
        let spawned = kernel.commit_spawn(&mut machine, prepared, &host).unwrap();
        let fields = [
            0x406d1388u32,
            0,
            0,
            0x82c76c70,
            4,
            0x1000,
            0x3200,
            spawned.layout.id,
            0,
        ];
        let record: Vec<_> = fields.iter().flat_map(|x| x.to_be_bytes()).collect();
        machine
            .memory
            .map(GuestAddr(0x3100), record.clone())
            .unwrap();
        machine
            .memory
            .map(GuestAddr(0x3200), b"load_thread\0".to_vec())
            .unwrap();
        machine.ctx.gpr[3] = 0x3100;
        for index in 4..8 {
            machine.invalidate_gpr(index, 0xdead0000 + index as u32);
        }
        kernel.call(&mut machine, NAME).unwrap();
        assert!(!machine.gpr_known(3));
        assert_eq!(machine.gpr_unknown_origin(3), Some(NAME));
        for index in 4..8 {
            assert_eq!(
                machine.gpr_unknown_origin(index),
                Some(0xdead0000 + index as u32)
            );
        }
        let call = kernel.calls.last().unwrap();
        assert_eq!(call.arguments, vec![Some(0x3100)]);
        assert_eq!(call.result, None);
        assert!(call.completed);
        assert_eq!(
            machine
                .memory
                .read::<36>(GuestAddr(0x3100), 4)
                .unwrap()
                .as_slice(),
            record
        );
        assert_eq!(host.control().phase().unwrap(), HostThreadPhase::Suspended);
        assert_eq!(parent.description().unwrap(), parent_name);
        assert!(
            matches!(kernel.thread_objects_snapshot().transitions.last(), Some(crate::ThreadTransition::Description{address,current,..}) if *address == spawned.layout.thread && current == "load_thread")
        );
        host.control().resume().unwrap();
        assert_eq!(host.join().unwrap(), HostThreadExit::Returned(Ok(0)));
        machine.ctx.gpr[3] = 0x3100;
        machine.mark_gprs_known(1 << 3);
        assert!(kernel.call(&mut machine, NAME).is_err());
    }

    #[test]
    fn other_exceptions_malformed_names_and_foreign_ids_fail_before_native_effects() {
        let (mut machine, mut kernel) = fixture();
        let prepared = prepare(&machine, &mut kernel);
        let host = HostThread::spawn_suspended("invalid-name-policies".into(), || {
            panic!("must remain suspended")
        })
        .unwrap();
        let spawned = kernel.commit_spawn(&mut machine, prepared, &host).unwrap();
        let fields = [
            0x406d1388u32,
            0,
            0,
            0x82c76c70,
            4,
            0x1000,
            0x3200,
            spawned.layout.id,
            0,
        ];
        machine
            .memory
            .map(
                GuestAddr(0x3100),
                fields.iter().flat_map(|x| x.to_be_bytes()).collect(),
            )
            .unwrap();
        machine
            .memory
            .map(GuestAddr(0x3200), vec![b'a'; 32])
            .unwrap();
        for (field, bad) in [
            (0, 0xc0000005),
            (1, 1),
            (2, 1),
            (3, 0),
            (4, 3),
            (4, 5),
            (5, 0),
            (6, 0),
            (7, 1),
            (7, u32::MAX),
            (8, 1),
        ] {
            machine
                .memory
                .store_u32(GuestAddr(0x3100 + field * 4), bad)
                .unwrap();
            machine.ctx.gpr[3] = 0x3100;
            assert!(kernel.call(&mut machine, NAME).is_err());
            machine
                .memory
                .store_u32(GuestAddr(0x3100 + field * 4), fields[field as usize])
                .unwrap();
        }
        for pointer in [0, 0x3101, 0x9990, 0x1_0000_3100] {
            machine.ctx.gpr[3] = pointer;
            assert!(kernel.call(&mut machine, NAME).is_err());
        }
        machine.ctx.gpr[3] = 0x3100;
        // Missing NUL within the bounded original 32-byte name buffer.
        assert!(kernel.call(&mut machine, NAME).is_err());
        for byte in [0, 0x1f, 0x80, 0xff] {
            machine.memory.write(GuestAddr(0x3200), [byte], 1).unwrap();
            assert!(kernel.call(&mut machine, NAME).is_err());
        }
        machine.invalidate_gpr(3, 0x1234);
        assert!(kernel.call(&mut machine, NAME).is_err());
        assert_eq!(kernel.calls.last().unwrap().arguments, vec![None]);
        assert!(kernel.thread_objects_snapshot().transitions.is_empty());
        assert_eq!(host.control().phase().unwrap(), HostThreadPhase::Suspended);
        drop(host);
    }

    #[test]
    fn real_child_has_private_registers_tls_identity_and_explicit_exit() {
        let (mut parent, mut kernel) = fixture();
        let prepared = prepare(&parent, &mut kernel);
        let layout = prepared.layout();
        let (send, receive) = mpsc::sync_channel::<(ppc_runtime::GuestMemory, NativeKernel)>(1);
        let (returned, completed) = mpsc::sync_channel(1);
        let host = HostThread::spawn_suspended("native-child-context".into(), move || {
            let (memory, mut kernel) = receive.recv().unwrap();
            let mut child = layout.make_machine();
            assert_eq!(child.ctx.gpr[3], 0xffff_ffff_82c8_bae0);
            assert_eq!(child.ctx.gpr[4], 0x3018);
            assert_eq!(child.ctx.lr, 0);
            assert_eq!(child.memory.regions().count(), 0);
            child.memory = memory;
            child.exclusive_single_thread = true; // Explicit sole owner after move.
            // Resumption has not signaled either this child or the real parent.
            assert_eq!(child.memory.load_u32(GuestAddr(0x4004)).unwrap(), 0);
            assert_eq!(
                child.memory.load_u32(GuestAddr(layout.thread + 4)).unwrap(),
                0
            );
            child.ctx.gpr[3] = 0;
            kernel.call(&mut child, GET_TLS).unwrap();
            assert_eq!(child.ctx.gpr[3], 0);
            child.ctx.gpr[3] = 0;
            child.ctx.gpr[4] = 0x2222;
            kernel.call(&mut child, SET_TLS).unwrap();
            assert_eq!(
                child.memory.load_u32(GuestAddr(layout.tls + 8)).unwrap(),
                0x2222
            );
            assert_eq!(child.memory.load_u32(GuestAddr(0x5000)).unwrap(), 0x1111);
            child.ctx.gpr[3] = 0xffff_fffe;
            child.ctx.gpr[4] = 0x9000;
            child.ctx.gpr[5] = u64::from(layout.stack_base);
            kernel.call(&mut child, REFERENCE).unwrap();
            assert_eq!(
                child.memory.load_u32(GuestAddr(layout.stack_base)).unwrap(),
                layout.thread
            );
            child.ctx.gpr[3] = u64::from(layout.thread);
            kernel.call(&mut child, DEREFERENCE).unwrap();
            child.ctx.gpr[3] = 73;
            child.mark_gprs_known(1 << 3);
            let Some(ThreadServiceRequest::Exit(request)) =
                kernel.thread_service_request(&child, EXIT).unwrap()
            else {
                panic!("exit")
            };
            let code = kernel.complete_thread_exit(&mut child, request).unwrap();
            returned.send((child.memory, kernel)).unwrap();
            Ok(code)
        })
        .unwrap();
        let committed = kernel.commit_spawn(&mut parent, prepared, &host).unwrap();
        assert_eq!(committed.layout.id, 2);
        assert_eq!(
            parent.memory.load_u32(GuestAddr(0x3000)).unwrap(),
            committed.handle
        );
        assert_eq!(parent.memory.load_u32(GuestAddr(0x3004)).unwrap(), 2);
        assert_eq!(host.control().phase().unwrap(), HostThreadPhase::Suspended);
        assert_eq!(
            parent
                .memory
                .load_u32(GuestAddr(layout.thread + 4))
                .unwrap(),
            0
        );
        assert_eq!(
            parent
                .memory
                .load_u32(GuestAddr(layout.thread + 0x140))
                .unwrap(),
            THREAD_STILL_ACTIVE
        );
        for offset in [0, 8, 0x13c, 0x144] {
            assert!(
                parent
                    .memory
                    .range_is_unmapped(GuestAddr(layout.thread + offset), 4)
            );
        }
        assert_eq!(kernel.calls[0].arguments.len(), 7);
        kernel.call(&mut parent, ALLOC_TLS).unwrap();
        assert_eq!(parent.ctx.gpr[3], 0);
        parent.ctx.gpr[3] = 0;
        parent.ctx.gpr[4] = 0x1111;
        kernel.call(&mut parent, SET_TLS).unwrap();
        parent.ctx.gpr[3] = u64::from(committed.handle);
        parent.ctx.gpr[4] = 0x3008;
        let Some(ThreadServiceRequest::Resume(request)) =
            kernel.thread_service_request(&parent, RESUME).unwrap()
        else {
            panic!("resume")
        };
        kernel.resume_thread(&mut parent, request).unwrap();
        assert_eq!(parent.memory.load_u32(GuestAddr(0x3008)).unwrap(), 1);
        send.send((std::mem::take(&mut parent.memory), kernel))
            .unwrap();
        let (memory, mut kernel) = completed.recv().unwrap();
        parent.memory = memory;
        assert_eq!(host.join().unwrap(), HostThreadExit::Returned(Ok(73)));
        assert_eq!(kernel.child_threads_snapshot()[0].exit_code, Some(73));
        assert_eq!(kernel.child_threads_snapshot()[0].phase, "Exited");
        assert_eq!(parent.memory.load_u32(GuestAddr(0x4004)).unwrap(), 0);
        assert_eq!(
            parent
                .memory
                .load_u32(GuestAddr(layout.thread + 4))
                .unwrap(),
            1
        );
        assert_eq!(
            parent
                .memory
                .load_u32(GuestAddr(layout.thread + 0x140))
                .unwrap(),
            73
        );
        parent.ctx.gpr[3] = 0;
        kernel.call(&mut parent, GET_TLS).unwrap();
        assert_eq!(parent.ctx.gpr[3], 0x1111);
    }

    #[test]
    fn exit_publication_rejects_invalid_fields_without_losing_tls_or_exit_state() {
        for code in [0, THREAD_STILL_ACTIVE, u32::MAX] {
            let (mut parent, mut kernel) = fixture();
            let prepared = prepare(&parent, &mut kernel);
            let layout = prepared.layout();
            let (send, receive) = mpsc::sync_channel::<(ppc_runtime::GuestMemory, NativeKernel)>(1);
            let (returned, completed) = mpsc::sync_channel(1);
            let host = HostThread::spawn_suspended("transactional-thread-exit".into(), move || {
                let (memory, mut kernel) = receive.recv().unwrap();
                let mut child = layout.make_machine();
                child.memory = memory;
                child.exclusive_single_thread = true;
                let signal = GuestAddr(layout.thread + 4);
                let exit_code = GuestAddr(layout.thread + 0x140);
                for fault_kind in 0..4 {
                    match fault_kind {
                        0 => {
                            child.memory.unmap_exact(exit_code, 4).unwrap();
                        }
                        1 => {
                            child.memory.unmap_exact(signal, 4).unwrap();
                        }
                        2 => child.memory.store_u32(signal, 1).unwrap(),
                        _ => child.memory.store_u32(exit_code, 99).unwrap(),
                    }
                    child.ctx.gpr[3] = u64::from(code);
                    let Some(ThreadServiceRequest::Exit(request)) =
                        kernel.thread_service_request(&child, EXIT).unwrap()
                    else {
                        panic!("exit");
                    };
                    let context_before = format!("{:?}", child.ctx);
                    let memory_before: Vec<_> = child
                        .memory
                        .regions()
                        .map(|(base, bytes)| (base, bytes.to_vec()))
                        .collect();
                    assert!(kernel.complete_thread_exit(&mut child, request).is_err());
                    assert_eq!(format!("{:?}", child.ctx), context_before);
                    assert_eq!(
                        child
                            .memory
                            .regions()
                            .map(|(base, bytes)| (base, bytes.to_vec()))
                            .collect::<Vec<_>>(),
                        memory_before
                    );
                    assert_eq!(kernel.child_threads_snapshot()[0].exit_code, None);
                    assert!(!kernel.calls.last().unwrap().completed);
                    // Even a late mapping failure must retain the live TLS owner.
                    child.ctx.gpr[3] = 0;
                    kernel.call(&mut child, GET_TLS).unwrap();
                    assert_eq!(child.ctx.gpr[3], 0);
                    match fault_kind {
                        0 => child
                            .memory
                            .map(exit_code, THREAD_STILL_ACTIVE.to_be_bytes().to_vec())
                            .unwrap(),
                        1 => child
                            .memory
                            .map(signal, 0_u32.to_be_bytes().to_vec())
                            .unwrap(),
                        2 => child.memory.store_u32(signal, 0).unwrap(),
                        _ => child
                            .memory
                            .store_u32(exit_code, THREAD_STILL_ACTIVE)
                            .unwrap(),
                    }
                }
                child.ctx.gpr[3] = u64::from(code);
                let Some(ThreadServiceRequest::Exit(request)) =
                    kernel.thread_service_request(&child, EXIT).unwrap()
                else {
                    panic!("exit");
                };
                assert_eq!(
                    kernel.complete_thread_exit(&mut child, request).unwrap(),
                    code
                );
                assert_eq!(child.memory.load_u32(signal).unwrap(), 1);
                assert_eq!(child.memory.load_u32(exit_code).unwrap(), code);
                child.ctx.gpr[3] = 0;
                assert!(kernel.call(&mut child, GET_TLS).is_err());
                child.ctx.gpr[3] = 42;
                let Some(ThreadServiceRequest::Exit(request)) =
                    kernel.thread_service_request(&child, EXIT).unwrap()
                else {
                    panic!("exit");
                };
                assert!(kernel.complete_thread_exit(&mut child, request).is_err());
                assert_eq!(child.memory.load_u32(exit_code).unwrap(), code);
                returned.send((child.memory, kernel)).unwrap();
                Ok(code)
            })
            .unwrap();
            kernel.commit_spawn(&mut parent, prepared, &host).unwrap();
            kernel.call(&mut parent, ALLOC_TLS).unwrap();
            host.control().resume().unwrap();
            send.send((std::mem::take(&mut parent.memory), kernel))
                .unwrap();
            let (memory, kernel) = completed.recv().unwrap();
            assert_eq!(host.join().unwrap(), HostThreadExit::Returned(Ok(code)));
            assert_eq!(memory.load_u32(GuestAddr(0x4004)).unwrap(), 0);
            assert_eq!(kernel.child_threads_snapshot()[0].exit_code, Some(code));
        }
    }

    #[test]
    fn invalid_inputs_unknown_arguments_and_default_service_never_publish_thread_state() {
        let (mut machine, mut kernel) = fixture();
        let before = machine.memory.regions().count();
        for (register, value) in [
            (3, 0),
            (3, 0x3001),
            (4, 4096),
            (5, 0x3000),
            (6, 0x82c80094),
            (7, 0),
            (8, 0),
            (9, 0),
            (9, 2),
            (3, 0x1000000003000),
        ] {
            inputs(&mut machine);
            machine.ctx.gpr[register] = value;
            let result = kernel
                .thread_service_request(&machine, CREATE)
                .and_then(|request| {
                    let Some(ThreadServiceRequest::Create(request)) = request else {
                        panic!("request")
                    };
                    kernel.prepare_spawn(&machine, request)
                });
            assert!(result.is_err());
            assert_eq!(kernel.thread_runtime.next_id, 2);
            assert_eq!(machine.memory.regions().count(), before);
            assert_eq!(
                machine.memory.read::<8>(GuestAddr(0x3000), 4).unwrap(),
                [0xa5; 8]
            );
        }
        for register in (3..=9).chain([13]) {
            inputs(&mut machine);
            machine.invalidate_gpr(register, 0x1234);
            assert!(kernel.thread_service_request(&machine, CREATE).is_err());
            machine.mark_gprs_known(1 << register);
        }
        inputs(&mut machine);
        assert!(kernel.call(&mut machine, CREATE).is_err());
        assert_eq!(kernel.calls.last().unwrap().arguments.len(), 7);
        assert!(kernel.named_objects_snapshot().handles.is_empty());
        assert!(kernel.child_threads_snapshot().is_empty());
    }

    #[test]
    fn cancelled_spawn_and_late_mapping_collision_roll_back_without_outputs() {
        for cancel in [false, true] {
            let (mut machine, mut kernel) = fixture();
            let prepared = prepare(&machine, &mut kernel);
            let layout = prepared.layout();
            let count = Arc::new(AtomicUsize::new(0));
            let child_count = Arc::clone(&count);
            let host = HostThread::spawn_suspended("rollback-child".into(), move || {
                child_count.fetch_add(1, Ordering::SeqCst);
                Ok(0)
            })
            .unwrap();
            if cancel {
                host.control().cancel_before_entry().unwrap();
            } else {
                machine
                    .memory
                    .map(GuestAddr(layout.tls), vec![9; 4])
                    .unwrap();
            }
            let before = machine.memory.regions().count();
            assert!(kernel.commit_spawn(&mut machine, prepared, &host).is_err());
            assert_eq!(machine.memory.regions().count(), before);
            assert_eq!(
                machine.memory.read::<8>(GuestAddr(0x3000), 4).unwrap(),
                [0xa5; 8]
            );
            assert!(kernel.named_objects_snapshot().handles.is_empty());
            assert_eq!(kernel.thread_runtime.next_id, 2);
            drop(host);
            assert_eq!(count.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn handle_capacity_failure_rolls_back_new_mappings_tls_and_thread_binding() {
        for running in [false, true] {
            let (mut machine, mut kernel) = fixture();
            if running {
                direct_inputs(&mut machine, &mut kernel, 0x82c6_7620);
            }
            for _ in 0..4096 {
                kernel
                    .named_objects
                    .service(&mut machine, 209, [0x3008, 0, 0, 0, 0], 0x2220)
                    .unwrap();
            }
            let prepared = if running {
                let Some(ThreadServiceRequest::Create(request)) = kernel
                    .thread_service_request(&machine, 0x82d0_8b6c)
                    .unwrap()
                else {
                    panic!("create")
                };
                kernel.prepare_spawn(&machine, request).unwrap()
            } else {
                prepare(&machine, &mut kernel)
            };
            let outputs = if running {
                [0x3050, 0x30b0]
            } else {
                [0x3000, 0x3004]
            };
            let prior_outputs = outputs.map(|p| machine.memory.load_u32(GuestAddr(p)).unwrap());
            let layout = prepared.layout();
            let before = machine.memory.regions().count();
            let host = HostThread::spawn_suspended("capacity-failure-child".into(), || {
                panic!("must not execute")
            })
            .unwrap();
            assert!(kernel.commit_spawn(&mut machine, prepared, &host).is_err());
            assert_eq!(machine.memory.regions().count(), before);
            assert!(
                machine
                    .memory
                    .range_is_unmapped(GuestAddr(layout.stack_base), layout.stack_size as usize)
            );
            assert_eq!(
                machine.memory.read::<8>(GuestAddr(0x3000), 4).unwrap(),
                [0xa5; 8]
            );
            assert!(kernel.thread_objects_snapshot().children.is_empty());
            assert_eq!(kernel.named_objects_snapshot().handles.len(), 4096);
            assert_eq!(kernel.thread_runtime.next_id, 2);
            assert_eq!(
                outputs.map(|p| machine.memory.load_u32(GuestAddr(p)).unwrap()),
                prior_outputs
            );
            assert_eq!(
                host.control().phase().unwrap(),
                if running {
                    HostThreadPhase::Cancelled
                } else {
                    HostThreadPhase::Prepared
                }
            );
            if running {
                assert_eq!(host.join().unwrap(), HostThreadExit::CancelledBeforeEntry);
            } else {
                drop(host);
            }
            kernel.call(&mut machine, ALLOC_TLS).unwrap();
            assert_eq!(machine.ctx.gpr[3], 0);
        }
    }

    #[test]
    fn spawn_failure_and_invalid_resume_keep_outputs_and_gate_unchanged() {
        let (mut machine, mut kernel) = fixture();
        let prepared = prepare(&machine, &mut kernel);
        let before = machine.memory.regions().count();
        assert!(HostThread::spawn_suspended("bad\0name".into(), || Ok(0)).is_err());
        drop(prepared);
        assert_eq!(machine.memory.regions().count(), before);
        let prepared = prepare(&machine, &mut kernel);
        let host = HostThread::spawn_suspended("invalid-resume-child".into(), || {
            panic!("must stay gated")
        })
        .unwrap();
        let committed = kernel.commit_spawn(&mut machine, prepared, &host).unwrap();
        for output in [0, 0x3001, 0x9000] {
            machine.ctx.gpr[3] = u64::from(committed.handle);
            machine.ctx.gpr[4] = output;
            let Some(ThreadServiceRequest::Resume(request)) =
                kernel.thread_service_request(&machine, RESUME).unwrap()
            else {
                panic!("resume")
            };
            assert!(kernel.resume_thread(&mut machine, request).is_err());
            assert_eq!(host.control().phase().unwrap(), HostThreadPhase::Suspended);
            assert_eq!(
                machine.memory.load_u32(GuestAddr(0x3008)).unwrap(),
                0xa5a5a5a5
            );
        }
        kernel
            .named_objects
            .service(&mut machine, 207, [committed.handle, 0, 0, 0, 0], 0x2220)
            .unwrap();
        machine.ctx.gpr[3] = u64::from(committed.handle);
        machine.ctx.gpr[4] = 0x3008;
        let Some(ThreadServiceRequest::Resume(request)) =
            kernel.thread_service_request(&machine, RESUME).unwrap()
        else {
            panic!("resume")
        };
        assert!(kernel.resume_thread(&mut machine, request).is_err());
        assert_eq!(host.control().phase().unwrap(), HostThreadPhase::Suspended);
        assert_eq!(kernel.thread_objects_snapshot().children.len(), 1);
        drop(host);
    }

    #[cfg(windows)]
    #[test]
    fn suspended_child_affinity_is_applied_on_its_host_thread_only() {
        std::thread::spawn(|| {
            use native_platform::thread::CurrentThread;
            let binding = CurrentThread::bind();
            let before = binding.scheduling_state().unwrap();
            let (mut machine, mut kernel) = fixture();
            let prepared = prepare(&machine, &mut kernel);
            let host = HostThread::spawn_suspended("child-affinity".into(), || Ok(0)).unwrap();
            let committed = kernel.commit_spawn(&mut machine, prepared, &host).unwrap();
            // A parent cannot impersonate its child's PCR for TLS or object calls.
            machine.ctx.gpr[13] = u64::from(committed.layout.processor_control);
            assert!(kernel.call(&mut machine, ALLOC_TLS).is_err());
            machine.ctx.gpr[13] = 0x6000;
            machine.ctx.gpr[3] = u64::from(committed.handle);
            machine.ctx.gpr[4] = 0x9000;
            machine.ctx.gpr[5] = 0x3008;
            kernel.call(&mut machine, REFERENCE).unwrap();
            machine.ctx.gpr[3] = u64::from(committed.layout.thread);
            machine.ctx.gpr[4] = 0;
            kernel.call(&mut machine, PRIORITY).unwrap();
            machine.ctx.gpr[3] = u64::from(committed.layout.thread);
            machine.ctx.gpr[4] = u64::from(
                before.process_affinity_mask & before.process_affinity_mask.wrapping_neg(),
            );
            machine.ctx.gpr[5] = 0x300c;
            kernel.call(&mut machine, AFFINITY).unwrap();
            assert_eq!(
                machine.memory.load_u32(GuestAddr(0x300c)).unwrap(),
                before.affinity_mask
            );
            assert_eq!(binding.scheduling_state().unwrap(), before);
            machine.ctx.gpr[3] = u64::from(committed.layout.thread);
            kernel.call(&mut machine, DEREFERENCE).unwrap();
            assert_eq!(host.control().phase().unwrap(), HostThreadPhase::Suspended);
            drop(host); // Cancel the real still-suspended child; never alter parent.
        })
        .join()
        .unwrap();
    }

    #[test]
    fn coordinator_lease_preserves_child_identity_tls_and_thread_local_exit() {
        use ppc_runtime::process::ProcessCoordinator;
        let (mut parent, kernel) = fixture();
        let process = ProcessCoordinator::new(std::mem::take(&mut parent.memory), kernel);
        let (finished, observe) = mpsc::sync_channel(1);
        let mut host = None;
        {
            let mut lease = process.lease(&mut parent).unwrap();
            lease
                .run(|machine, services| {
                    let prepared = prepare(machine, services.kernel_mut()?);
                    let layout = prepared.layout();
                    let child_process = services.coordinator();
                    let worker =
                        HostThread::spawn_suspended("leased-title-child".into(), move || {
                            let mut child = layout.make_machine();
                            let result = {
                                let mut lease = child_process.lease(&mut child)?;
                                lease.run(|machine, services| {
                                    // The compiled frontend uses the same service calls.
                                    machine.ctx.gpr[3] = 0;
                                    services.call(machine, GET_TLS)?;
                                    assert_eq!(machine.ctx.gpr[3], 0);
                                    machine.ctx.gpr[3] = 0;
                                    machine.ctx.gpr[4] = 0x4567;
                                    services.call(machine, SET_TLS)?;
                                    services.lightweight_barrier(machine, 0x829e8568)?;
                                    machine.memory.store_u32(GuestAddr(0x3010), 0x12345678)?;
                                    machine.ctx.gpr[3] = 77;
                                    let Some(ThreadServiceRequest::Exit(request)) = services
                                        .kernel_mut()?
                                        .thread_service_request(machine, EXIT)?
                                    else {
                                        panic!("exit")
                                    };
                                    let code = services
                                        .kernel_mut()?
                                        .complete_thread_exit(machine, request)?;
                                    Err(Fault::ThreadExited { code })
                                })
                            };
                            assert_eq!(child.memory.regions().count(), 0);
                            finished.send(()).unwrap();
                            match result {
                                Err(Fault::ThreadExited { code }) => Ok(code),
                                Err(error) => Err(error),
                                Ok(()) => Err(Fault::UnsupportedReturn {
                                    expected: 0,
                                    actual: child.ctx.lr as u32,
                                }),
                            }
                        })
                        .map_err(|_| unavailable(CREATE))?;
                    let committed = services
                        .kernel_mut()?
                        .commit_spawn(machine, prepared, &worker)?;
                    host = Some(worker);
                    services.call(machine, ALLOC_TLS)?;
                    machine.ctx.gpr[3] = 0;
                    machine.ctx.gpr[4] = 0xabcd;
                    services.call(machine, SET_TLS)?;
                    machine.ctx.gpr[3] = u64::from(committed.handle);
                    machine.ctx.gpr[4] = 0x3008;
                    let Some(ThreadServiceRequest::Resume(request)) = services
                        .kernel_mut()?
                        .thread_service_request(machine, RESUME)?
                    else {
                        panic!("resume")
                    };
                    services.kernel_mut()?.resume_thread(machine, request)?;
                    services.with_released(machine, || {
                        observe
                            .recv()
                            .map_err(|_| Fault::NativeProcessUnavailable)?;
                        Ok(())
                    })?;
                    assert_eq!(machine.memory.load_u32(GuestAddr(0x3010))?, 0x12345678);
                    machine.ctx.gpr[3] = 0;
                    services.call(machine, GET_TLS)?;
                    assert_eq!(machine.ctx.gpr[3], 0xabcd);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(
            host.unwrap().join().unwrap(),
            HostThreadExit::Returned(Ok(77))
        );
        // A child exit did not terminate the process or discard its final RAM.
        process.stop(Fault::ExecutionBudgetExhausted);
        let (memory, kernel) = process.take_stopped_state().unwrap();
        assert_eq!(memory.load_u32(GuestAddr(0x3010)).unwrap(), 0x12345678);
        assert_eq!(kernel.child_threads_snapshot()[0].exit_code, Some(77));
    }
}
