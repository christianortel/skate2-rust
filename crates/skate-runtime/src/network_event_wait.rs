//! Exact original socket-worker event wait, reconstructed with the existing
//! Rust-owned event ticket. Guest handles are never Windows EVENT handles and
//! this adapter does not claim a host WSAWaitForMultipleEvents invocation.
use crate::{NativeKernel, ServiceCall, ServiceOutput};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;

const TARGET: u32 = 0x82d0_8eec;
const PC: u32 = 0x82c8_06a8;
const WORD: u32 = 0x4808_8844;
const RETURN: u32 = 0x82c6_4f88;
const SOCKET_GLOBAL: u32 = 0x82d9_0234;
const SOCKET_BYTES: usize = 4252;
const WAKE_OFFSET: u32 = 4200;
const LOCK_OFFSET: u32 = 4204;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetworkEventWaitReceipt {
    pub backend: &'static str,
    pub caller_thread: u32,
    pub processor_control: u32,
    pub stack_pointer: u32,
    pub socket_state: u32,
    pub handle_array: u32,
    pub event_handle: u32,
    pub event_object_id: u32,
    pub retained_wait_id: u64,
    pub provider_module_identity: u32,
    pub returned_index: Option<u32>,
}

pub struct NetworkEventWaitRequest {
    retained: crate::named_objects::RetainedEventWait,
    call_index: usize,
    arguments: [u32; 5],
    receipt: NetworkEventWaitReceipt,
}

struct Context {
    caller: u32,
    processor_control: u32,
    stack: u32,
    socket: u32,
    arguments: [u32; 5],
    event: u32,
    module: u32,
}

fn unavailable() -> Fault {
    Fault::ServiceUnavailable { target: TARGET }
}

fn word(machine: &Machine, register: usize) -> Result<u32, Fault> {
    let raw = machine.ctx.gpr[register];
    let low = raw as u32;
    if raw != u64::from(low) && raw != low as i32 as i64 as u64 {
        return Err(unavailable());
    }
    Ok(low)
}

impl NativeKernel {
    fn network_wait_context(&self, machine: &Machine) -> Result<Context, Fault> {
        machine.require_known_gprs((1 << 1) | (0b1_1111 << 3) | (1 << 13))?;
        if machine.last_pc != Some(PC)
            || machine.memory.load_u32(GuestAddr(PC))? != WORD
            || (machine.ctx.lr != u64::from(RETURN)
                && machine.ctx.lr != RETURN as i32 as i64 as u64)
            || machine.ctx.gpr[3] != 1
            || machine.ctx.gpr[5] != 0
            || machine.ctx.gpr[7] != 0
            || word(machine, 6)? != u32::MAX
        {
            return Err(unavailable());
        }
        let caller = self.thread_objects.validate_current(machine, TARGET)?;
        let processor_control = word(machine, 13)?;
        let stack = word(machine, 1)?;
        let array = word(machine, 4)?;
        if !stack.is_multiple_of(16) || stack.checked_add(0x50) != Some(array) {
            return Err(unavailable());
        }
        let child = self
            .child_threads_snapshot()
            .into_iter()
            .find(|child| {
                child.layout.thread == caller
                    && child.layout.processor_control == processor_control
                    && child.layout.start as u32 == 0x82c6_4e50
                    && child.layout.parameter == 0
                    && child.creation_flags == 0
                    && child.exit_code.is_none()
                    && child.phase == "Running"
            })
            .ok_or_else(unavailable)?;
        if u64::from(stack) < u64::from(child.layout.stack_base)
            || u64::from(array) + 4
                > u64::from(child.layout.stack_base) + u64::from(child.layout.stack_size)
        {
            return Err(unavailable());
        }
        // This worker owns the original launch capability. Recognized title
        // startup references may coexist or retire while its event is pending;
        // they do not replace or invalidate the original reference routes.
        let provider = self
            .launch_network
            .as_ref()
            .and_then(|provider| provider.baseline_capability_snapshot())
            .ok_or_else(unavailable)?;
        if provider.successful_xnet_startups != 2
            || provider.successful_wsa_startups < 1
            || provider.active_native_leases < 3
            || provider.active_native_leases
                != (provider.successful_xnet_startups + provider.successful_wsa_startups) as usize
        {
            return Err(unavailable());
        }
        let socket = machine.memory.load_u32(GuestAddr(SOCKET_GLOBAL))?;
        if socket == 0 || !socket.is_multiple_of(16) {
            return Err(unavailable());
        }
        machine
            .memory
            .validate_range(GuestAddr(socket), SOCKET_BYTES, 4)?;
        let wake = socket.checked_add(WAKE_OFFSET).ok_or_else(unavailable)?;
        let lock = socket.checked_add(LOCK_OFFSET).ok_or_else(unavailable)?;
        let event = machine.memory.load_u32(GuestAddr(array))?;
        if event == 0 || machine.memory.load_u32(GuestAddr(wake))? != event {
            return Err(unavailable());
        }
        // The original enters this lock at82C64F64 and does not leave it until
        // after the actual wait returns at82C64F90. Never unlock it to park.
        let thread_id = machine.memory.load_u32(GuestAddr(caller + 0x14c))?;
        if thread_id != child.layout.id
            || machine.memory.load_u32(GuestAddr(lock))? != thread_id
            || machine.memory.load_u32(GuestAddr(lock + 4))? != 1
            || machine.memory.load_u32(GuestAddr(lock + 8))? != 1
            || machine.memory.read::<2>(GuestAddr(lock + 12), 1)? != [1, 0]
            || machine.memory.load_u32(GuestAddr(lock + 16))? != 0
            || machine.memory.load_u32(GuestAddr(lock + 28))? != 0
            || machine.memory.load_u32(GuestAddr(lock + 32))? != 1
            || machine.memory.load_u32(GuestAddr(lock + 36))? != caller
        {
            return Err(unavailable());
        }
        Ok(Context {
            caller,
            processor_control,
            stack,
            socket,
            arguments: [1, array, 0, u32::MAX, 0],
            event,
            module: provider.module_identity,
        })
    }

    /// Begin only the reached one-event, infinite, nonalertable wait-any form.
    /// All ABI/context checks and audit reservations precede ticket mutation.
    pub fn begin_network_event_wait(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<NetworkEventWaitRequest>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xam.xex" || *ordinal != 33 {
            return Ok(None);
        }
        if target != TARGET {
            return Err(Fault::ServiceUnavailable { target });
        }
        let context = self.network_wait_context(machine)?;
        if self.named_objects.has_event_wait_for_thread(context.caller) {
            return Err(unavailable());
        }
        let object_id = self
            .named_objects
            .auto_reset_event_id(context.event)
            .ok_or_else(unavailable)?;
        self.calls.try_reserve(1).map_err(|_| unavailable())?;
        let mut outputs = Vec::new();
        outputs.try_reserve(1).map_err(|_| unavailable())?;
        let mut arguments = Vec::new();
        arguments.try_reserve_exact(5).map_err(|_| unavailable())?;
        arguments.extend(context.arguments.map(Some));
        let library = String::from("xam.xex");
        // This is an internal typed event operation, not a synthetic ordinal253
        // call or a rewrite of the original five argument registers.
        let retained =
            self.named_objects
                .retain_event_wait(machine, [context.event, 1, 0, 0], target)?;
        let receipt = NetworkEventWaitReceipt {
            backend: "RustNativeCountOneEventWaitV1; owned event ticket and ProcessCoordinator Condvar; no host WSAWait invocation",
            caller_thread: context.caller,
            processor_control: context.processor_control,
            stack_pointer: context.stack,
            socket_state: context.socket,
            handle_array: context.arguments[1],
            event_handle: context.event,
            event_object_id: object_id,
            retained_wait_id: retained.id(),
            provider_module_identity: context.module,
            returned_index: None,
        };
        outputs.push(ServiceOutput::NetworkEventWait {
            receipt: receipt.clone(),
        });
        let call_index = self.calls.len();
        self.calls.push(ServiceCall {
            library,
            ordinal: 33,
            target,
            arguments,
            result: None,
            completed: false,
            outputs,
        });
        Ok(Some(NetworkEventWaitRequest {
            retained,
            call_index,
            arguments: context.arguments,
            receipt,
        }))
    }

    /// A pending poll changes no machine register, held lock, event or audit.
    /// Only a genuine retained event grant can publish returned event index0.
    pub fn poll_network_event_wait(
        &mut self,
        machine: &mut Machine,
        request: &NetworkEventWaitRequest,
    ) -> Result<bool, Fault> {
        let context = self.network_wait_context(machine)?;
        let receipt = &request.receipt;
        if context.caller != receipt.caller_thread
            || context.processor_control != receipt.processor_control
            || context.stack != receipt.stack_pointer
            || context.socket != receipt.socket_state
            || context.event != receipt.event_handle
            || context.module != receipt.provider_module_identity
            || context.arguments != request.arguments
        {
            return Err(unavailable());
        }
        let call = self.calls.get(request.call_index).ok_or_else(unavailable)?;
        if call.library != "xam.xex"
            || call.ordinal != 33
            || call.target != TARGET
            || call.completed
            || call.result.is_some()
            || call.arguments != request.arguments.map(Some)
            || call.outputs.len() != 1
            || !matches!(&call.outputs[0], ServiceOutput::NetworkEventWait { receipt: observed } if observed == receipt)
        {
            return Err(unavailable());
        }
        if !self
            .named_objects
            .poll_event_wait(machine, &request.retained, TARGET)?
        {
            return Ok(false);
        }
        machine.ctx.gpr[3] = 0;
        machine.mark_gprs_known(1 << 3);
        let call = &mut self.calls[request.call_index];
        call.completed = true;
        call.result = Some(0);
        let mut completed = receipt.clone();
        completed.returned_index = Some(0);
        call.outputs[0] = ServiceOutput::NetworkEventWait { receipt: completed };
        Ok(true)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::host_thread::{HostThread, HostThreadExit};
    use crate::{
        LAUNCH_SDK_REQUEST, ThreadServiceRequest, WSA_STARTUP_EX_TARGET, XNET_STARTUP_EX_TARGET,
    };
    use ppc_runtime::{Services, process::ProcessCoordinator};
    use std::{sync::mpsc, time::Duration};
    const SOCKET: u32 = 0x10000;
    const CREATE_EVENT: u32 = 0x2110;
    const SIGNAL: u32 = 0x2120;
    const CLOSE: u32 = 0x2130;
    const ENTER: u32 = 0x2140;

    fn fixture() -> (Machine, NativeKernel, u32) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.ctx.gpr[13] = 0x6000;
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(0x3000), vec![0; 512]),
                (GuestAddr(0x9000), vec![0; 1024]),
                (GuestAddr(SOCKET), vec![0; SOCKET_BYTES]),
                (GuestAddr(SOCKET_GLOBAL), SOCKET.to_be_bytes().to_vec()),
                (GuestAddr(PC), WORD.to_be_bytes().to_vec()),
                (GuestAddr(0x82c6_4e50), vec![0; 4]),
                (GuestAddr(0x82c8_0090), vec![0; 4]),
                (
                    GuestAddr(0x82c7_fb14),
                    0x4808_9059_u32.to_be_bytes().to_vec(),
                ),
                (
                    GuestAddr(0x82c8_01a4),
                    0x4e80_0421_u32.to_be_bytes().to_vec(),
                ),
                (
                    GuestAddr(0x82c8_0404),
                    0x4e80_0421_u32.to_be_bytes().to_vec(),
                ),
            ])
            .unwrap();
        k.enable_skate2_launch_network_profile().unwrap();
        m.memory
            .write(
                GuestAddr(0x9000),
                [13, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0],
                1,
            )
            .unwrap();
        for _ in 0..2 {
            m.ctx.gpr[1] = 0x8f40;
            m.ctx.gpr[3..6].copy_from_slice(&[1, 0x9000, u64::from(LAUNCH_SDK_REQUEST)]);
            m.last_pc = Some(0x82c8_01a4);
            k.call(&mut m, XNET_STARTUP_EX_TARGET).unwrap();
        }
        m.ctx.gpr[1] = 0x9020;
        m.memory.store_u32(GuestAddr(0x9098), 0x82c6_50c8).unwrap();
        m.ctx.gpr[3..7].copy_from_slice(&[1, 0x0202, 0x9100, u64::from(LAUNCH_SDK_REQUEST)]);
        m.last_pc = Some(0x82c8_0404);
        k.call(&mut m, WSA_STARTUP_EX_TARGET).unwrap();
        assert_eq!(k.launch_network_snapshot().unwrap().active_native_leases, 3);
        for (target, library, ordinal) in [
            (TARGET, "xam.xex", 33),
            (CREATE_EVENT, "xboxkrnl.exe", 209),
            (SIGNAL, "xboxkrnl.exe", 246),
            (CLOSE, "xboxkrnl.exe", 207),
            (ENTER, "xboxkrnl.exe", 293),
            (0x82d0_8b6c, "xboxkrnl.exe", 13),
            (0x82d0_8edc, "xam.xex", 32),
        ] {
            k.imports.insert(target, (library.into(), ordinal));
        }
        m.ctx.gpr[3..7].copy_from_slice(&[0x3000, 0, 1, 0]);
        k.call(&mut m, CREATE_EVENT).unwrap();
        let event = m.memory.load_u32(GuestAddr(0x3000)).unwrap();
        m.memory
            .store_u32(GuestAddr(SOCKET + WAKE_OFFSET), event)
            .unwrap();
        (m, k, event)
    }

    fn wait_inputs(m: &mut Machine, event: u32) {
        let stack = m.ctx.gpr[1] as u32;
        m.memory.store_u32(GuestAddr(stack + 0x50), event).unwrap();
        m.ctx.gpr[3..8].copy_from_slice(&[1, u64::from(stack + 0x50), 0, u64::MAX, 0]);
        m.mark_gprs_known((1 << 1) | (0b1_1111 << 3) | (1 << 13));
        m.last_pc = Some(PC);
        m.ctx.lr = u64::from(RETURN);
    }

    fn spawn_socket<F>(
        parent: &mut Machine,
        kernel: NativeKernel,
        event: u32,
        action: F,
    ) -> (ProcessCoordinator<NativeKernel>, HostThread)
    where
        F: FnOnce(
                &mut Machine,
                &mut ppc_runtime::process::ProcessServices<NativeKernel>,
                u32,
            ) -> Result<(), Fault>
            + Send
            + 'static,
    {
        let process = ProcessCoordinator::new(std::mem::take(&mut parent.memory), kernel);
        let mut host = None;
        process
            .lease(parent)
            .unwrap()
            .run(|m, s| {
                m.ctx.gpr[1] = 0x3000;
                m.ctx.gpr[3..10].copy_from_slice(&[
                    0x3050,
                    0,
                    0x30b0,
                    0xffff_ffff_82c8_0090,
                    0xffff_ffff_82c6_4e50,
                    0,
                    0,
                ]);
                m.mark_gprs_known((1 << 1) | (0x7f << 3));
                m.last_pc = Some(0x82c7_fb14);
                let Some(ThreadServiceRequest::Create(request)) =
                    s.kernel_mut()?.thread_service_request(m, 0x82d0_8b6c)?
                else {
                    panic!("create")
                };
                let prepared = s.kernel_mut()?.prepare_spawn(m, request)?;
                let layout = prepared.layout();
                let child_process = s.coordinator();
                let worker =
                    HostThread::spawn_suspended("native-socket-wait-test".into(), move || {
                        let mut m = layout.make_machine();
                        child_process.lease(&mut m)?.run(|m, s| {
                            let lock = SOCKET + LOCK_OFFSET;
                            m.memory.store_u32(GuestAddr(lock), layout.id)?;
                            m.memory.store_u32(GuestAddr(lock + 4), 1)?;
                            m.memory.store_u32(GuestAddr(lock + 8), 1)?;
                            m.ctx.gpr[3] = u64::from(lock + 12);
                            m.mark_gprs_known(1 << 3);
                            s.kernel_mut()?.call(m, 0x2020)?; // Real supported section initialization.
                            s.kernel_mut()?.call(m, ENTER)?; // Actual current registered child's ownership.
                            wait_inputs(m, event);
                            action(m, s, event)
                        })?;
                        Ok(0)
                    })
                    .map_err(|_| unavailable())?;
                host = Some(worker);
                s.kernel_mut()?
                    .commit_spawn(m, prepared, host.as_ref().unwrap())?;
                Ok(())
            })
            .unwrap();
        (process, host.unwrap())
    }

    fn finish(process: ProcessCoordinator<NativeKernel>, host: HostThread) -> NativeKernel {
        assert_eq!(host.join().unwrap(), HostThreadExit::Returned(Ok(0)));
        process.stop(Fault::ExecutionBudgetExhausted);
        process.take_stopped_state().unwrap().1
    }

    #[test]
    fn pending_preserves_five_args_lock_and_completes_once_from_actual_signal() {
        let (mut parent, k, event) = fixture();
        let (process, host) = spawn_socket(&mut parent, k, event, |m, s, event| {
            m.invalidate_gpr(8, 0x1234);
            let before_lock = m.memory.read::<40>(GuestAddr(SOCKET + LOCK_OFFSET), 4)?;
            let registers = m.ctx.gpr;
            let request = s
                .kernel_mut()?
                .begin_network_event_wait(m, TARGET)?
                .unwrap();
            for _ in 0..3 {
                assert!(!s.kernel_mut()?.poll_network_event_wait(m, &request)?);
                assert_eq!(m.ctx.gpr, registers);
                assert_eq!(
                    m.memory.read::<40>(GuestAddr(SOCKET + LOCK_OFFSET), 4)?,
                    before_lock
                );
                assert_eq!(m.gpr_unknown_origin(8), Some(0x1234));
            }
            assert!(s.kernel_mut()?.begin_network_event_wait(m, TARGET).is_err());
            m.ctx.gpr[3..5].copy_from_slice(&[u64::from(event), 0]);
            s.kernel_mut()?.call(m, SIGNAL)?;
            m.ctx.gpr[3] = u64::from(event);
            s.kernel_mut()?.call(m, CLOSE)?;
            wait_inputs(m, event); // Retained object survives closing its original guest handle.
            assert!(s.kernel_mut()?.poll_network_event_wait(m, &request)?);
            assert_eq!(m.ctx.gpr[3], 0);
            assert!(m.gpr_known(3));
            assert_eq!(m.gpr_unknown_origin(8), Some(0x1234));
            assert_eq!(
                m.memory.read::<40>(GuestAddr(SOCKET + LOCK_OFFSET), 4)?,
                before_lock
            );
            assert!(
                s.kernel_mut()?
                    .poll_network_event_wait(m, &request)
                    .is_err()
            );
            let call = &s.kernel_mut()?.calls[request.call_index];
            assert_eq!(call.arguments, request.arguments.map(Some));
            assert_eq!(call.result, Some(0));
            assert!(call.completed);
            assert!(
                matches!(&call.outputs[0],ServiceOutput::NetworkEventWait{receipt} if receipt.returned_index==Some(0))
            );
            assert!(s.kernel_mut()?.call(m, 0x82d0_8edc).is_err()); // Next original reset remains strict.
            Ok(())
        });
        let k = finish(process, host);
        assert!(k.named_objects_snapshot().pending_event_waits.is_empty());
    }

    #[test]
    fn pending_wait_survives_recognized_title_reference_changes() {
        let (mut parent, mut kernel, event) = fixture();
        // Retain the four actual original-route references and two separately
        // owned title references. No socket traffic or signal is manufactured.
        kernel.launch_network = Some(crate::network::NativeLaunchNetwork::lan_policy_fixture());
        kernel
            .launch_network
            .as_mut()
            .unwrap()
            .title_reference_fixture(true);
        let (process, host) = spawn_socket(&mut parent, kernel, event, |m, s, event| {
            let baseline = s
                .kernel_mut()?
                .launch_network
                .as_ref()
                .unwrap()
                .baseline_snapshot();
            assert_eq!(baseline.active_native_leases, 4);
            assert_eq!(
                s.kernel_mut()?
                    .launch_network_snapshot()
                    .unwrap()
                    .active_native_leases,
                6
            );
            let request = s
                .kernel_mut()?
                .begin_network_event_wait(m, TARGET)?
                .unwrap();
            let registers = m.ctx.gpr;
            let lock = m.memory.read::<40>(GuestAddr(SOCKET + LOCK_OFFSET), 4)?;
            for active in [false, true] {
                s.kernel_mut()?
                    .launch_network
                    .as_mut()
                    .unwrap()
                    .title_reference_fixture(active);
                assert_eq!(
                    s.kernel_mut()?
                        .launch_network_snapshot()
                        .unwrap()
                        .active_native_leases,
                    if active { 6 } else { 4 }
                );
                assert!(!s.kernel_mut()?.poll_network_event_wait(m, &request)?);
                assert_eq!(m.ctx.gpr, registers);
                assert_eq!(
                    m.memory.read::<40>(GuestAddr(SOCKET + LOCK_OFFSET), 4)?,
                    lock
                );
                assert_eq!(
                    s.kernel_mut()?
                        .launch_network
                        .as_ref()
                        .unwrap()
                        .baseline_snapshot(),
                    baseline
                );
            }
            m.ctx.gpr[3..5].copy_from_slice(&[u64::from(event), 0]);
            s.kernel_mut()?.call(m, SIGNAL)?;
            wait_inputs(m, event);
            assert!(s.kernel_mut()?.poll_network_event_wait(m, &request)?);
            let call = &s.kernel_mut()?.calls[request.call_index];
            assert!(call.completed && call.result == Some(0));
            assert_eq!(
                request.receipt.provider_module_identity,
                baseline.module_identity
            );
            Ok(())
        });
        let kernel = finish(process, host);
        assert!(
            kernel
                .named_objects_snapshot()
                .pending_event_waits
                .is_empty()
        );
    }

    #[test]
    fn malformed_context_and_unsupported_forms_never_register_or_acquire() {
        let (mut parent, k, event) = fixture();
        let (process, host) = spawn_socket(&mut parent, k, event, |m, s, event| {
            for case in 0..21 {
                wait_inputs(m, event);
                let before_regs = m.ctx.gpr;
                let before_pc = m.last_pc;
                let before_lr = m.ctx.lr;
                let saved_provider = if case == 20 {
                    s.kernel_mut()?.launch_network.take()
                } else {
                    None
                };
                match case {
                    0 => m.last_pc = Some(PC + 4),
                    1 => m.ctx.lr += 4,
                    2 => m.memory.store_u32(GuestAddr(PC), 0)?,
                    3 => m.ctx.gpr[3] = 2,
                    4 => m.ctx.gpr[4] += 4,
                    5 => m.ctx.gpr[5] = 1,
                    6 => m.ctx.gpr[6] = 0,
                    7 => m.ctx.gpr[7] = 1,
                    8 => m.invalidate_gpr(13, 0x1234),
                    9 => m.invalidate_gpr(1, 0x1234),
                    10 => m.invalidate_gpr(7, 0x1234),
                    11 => m.ctx.gpr[4] |= 1_u64 << 40,
                    12 => m.ctx.gpr[6] = 0x100_ffff_ffff,
                    13 => m.memory.store_u32(GuestAddr(SOCKET_GLOBAL), 0)?,
                    14 => m
                        .memory
                        .store_u32(GuestAddr(SOCKET + WAKE_OFFSET), event + 4)?,
                    15 => m
                        .memory
                        .store_u32(GuestAddr(SOCKET + LOCK_OFFSET + 36), 0x4000)?,
                    16 => m.memory.store_u32(GuestAddr(SOCKET + LOCK_OFFSET + 4), 0)?,
                    17 => m
                        .memory
                        .store_u32(GuestAddr(SOCKET + LOCK_OFFSET + 32), 2)?,
                    18 => m.exclusive_single_thread = false,
                    19 => m.ctx.gpr[13] = 0x6000,
                    _ => {}
                }
                let named = s.kernel_mut()?.named_objects_snapshot();
                let count = s.kernel_mut()?.calls.len();
                let regs = m.ctx.gpr;
                assert!(
                    s.kernel_mut()?.begin_network_event_wait(m, TARGET).is_err(),
                    "case{case}"
                );
                assert_eq!(m.ctx.gpr, regs);
                assert_eq!(s.kernel_mut()?.calls.len(), count);
                assert_eq!(s.kernel_mut()?.named_objects_snapshot(), named);
                if let Some(provider) = saved_provider {
                    s.kernel_mut()?.launch_network = Some(provider);
                }
                m.ctx.gpr = before_regs;
                m.mark_gprs_known(u32::MAX);
                m.last_pc = before_pc;
                m.ctx.lr = before_lr;
                m.exclusive_single_thread = true;
                m.memory.store_u32(GuestAddr(PC), WORD)?;
                m.memory.store_u32(GuestAddr(SOCKET_GLOBAL), SOCKET)?;
                m.memory.store_u32(GuestAddr(SOCKET + WAKE_OFFSET), event)?;
                let caller = m.memory.load_u32(GuestAddr(m.ctx.gpr[13] as u32 + 0x100))?;
                m.memory
                    .store_u32(GuestAddr(SOCKET + LOCK_OFFSET + 36), caller)?;
                m.memory.store_u32(GuestAddr(SOCKET + LOCK_OFFSET + 4), 1)?;
                m.memory
                    .store_u32(GuestAddr(SOCKET + LOCK_OFFSET + 32), 1)?;
            }
            m.ctx.gpr[3..7].copy_from_slice(&[0x3004, 0, 0, 0]);
            s.kernel_mut()?.call(m, CREATE_EVENT)?; // Manual-reset event is a different unsupported object form.
            let manual = m.memory.load_u32(GuestAddr(0x3004))?;
            m.memory
                .store_u32(GuestAddr(SOCKET + WAKE_OFFSET), manual)?;
            wait_inputs(m, manual);
            let before = s.kernel_mut()?.named_objects_snapshot();
            assert!(s.kernel_mut()?.begin_network_event_wait(m, TARGET).is_err());
            assert_eq!(s.kernel_mut()?.named_objects_snapshot(), before);
            assert!(s.kernel_mut()?.call(m, TARGET).is_err()); // Synchronous ordinary service stays unavailable.
            Ok(())
        });
        let k = finish(process, host);
        assert!(k.named_objects_snapshot().pending_event_waits.is_empty());
    }

    #[test]
    fn changed_audit_and_foreign_kernel_never_consume_a_real_grant() {
        let (mut parent, k, event) = fixture();
        let (process, host) = spawn_socket(&mut parent, k, event, |m, s, event| {
            let request = s
                .kernel_mut()?
                .begin_network_event_wait(m, TARGET)?
                .unwrap();
            m.ctx.gpr[3..5].copy_from_slice(&[u64::from(event), 0]);
            s.kernel_mut()?.call(m, SIGNAL)?;
            wait_inputs(m, event);
            let before = s.kernel_mut()?.named_objects_snapshot();
            let (_, mut foreign) = crate::tests::fixture();
            assert!(foreign.poll_network_event_wait(m, &request).is_err());
            s.kernel_mut()?.calls[request.call_index].arguments[0] = Some(2);
            assert!(
                s.kernel_mut()?
                    .poll_network_event_wait(m, &request)
                    .is_err()
            );
            assert_eq!(s.kernel_mut()?.named_objects_snapshot(), before);
            s.kernel_mut()?.calls[request.call_index].arguments[0] = Some(1);
            assert!(s.kernel_mut()?.poll_network_event_wait(m, &request)?);
            Ok(())
        });
        finish(process, host);
    }

    #[test]
    fn actual_native_park_releases_ram_requires_signal_and_stops_without_completion() {
        for signal in [true, false] {
            let (mut parent, k, event) = fixture();
            let (started, ready) = mpsc::sync_channel(1);
            let (finished, done) = mpsc::channel();
            let (process, host) = spawn_socket(&mut parent, k, event, move |m, s, _| {
                let process = s.coordinator();
                let result = (|| {
                    let request = s
                        .kernel_mut()?
                        .begin_network_event_wait(m, TARGET)?
                        .unwrap();
                    let mut first = true;
                    loop {
                        let observation = process.notification()?;
                        if s.kernel_mut()?.poll_network_event_wait(m, &request)? {
                            break;
                        }
                        if first {
                            started.send(()).unwrap();
                            first = false;
                        }
                        s.with_released(m, || process.wait_for_notification(observation))?;
                    }
                    assert_eq!(m.memory.load_u32(GuestAddr(0x3010))?, 73);
                    Ok(())
                })();
                finished.send(result.clone()).unwrap();
                result
            });
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            process
                .lease(&mut parent)
                .unwrap()
                .run(|m, s| {
                    m.memory.store_u32(GuestAddr(0x3010), 73)?;
                    if signal {
                        m.ctx.gpr[3..5].copy_from_slice(&[u64::from(event), 0]);
                        m.mark_gprs_known(0b11 << 3);
                        s.kernel_mut()?.call(m, SIGNAL)?;
                        process.notify_waiters()?;
                    }
                    Ok(())
                })
                .unwrap();
            let fault = Fault::UntranslatedCode(0x1234);
            if !signal {
                process.notify_waiters().unwrap();
                assert!(matches!(
                    done.recv_timeout(Duration::from_millis(20)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
                process.stop(fault.clone());
            }
            let result = done.recv_timeout(Duration::from_secs(5));
            if result.is_err() {
                process.stop(Fault::NativeProcessUnavailable);
            }
            let expected = if signal { Ok(()) } else { Err(fault) };
            assert_eq!(result.unwrap(), expected);
            assert_eq!(
                host.join().unwrap(),
                HostThreadExit::Returned(expected.map(|_| 0))
            );
            process.stop(Fault::NativeProcessUnavailable);
            let (memory, k) = process.take_stopped_state().unwrap();
            let call = k
                .calls
                .iter()
                .find(|call| call.library == "xam.xex" && call.ordinal == 33)
                .unwrap();
            assert_eq!(call.completed, signal);
            assert_eq!(call.result, if signal { Some(0) } else { None });
            assert_eq!(
                memory
                    .load_u32(GuestAddr(SOCKET + LOCK_OFFSET + 4))
                    .unwrap(),
                1
            );
            assert_eq!(
                memory
                    .load_u32(GuestAddr(SOCKET + LOCK_OFFSET + 32))
                    .unwrap(),
                1
            );
            assert_eq!(
                k.named_objects_snapshot().pending_event_waits.len(),
                usize::from(!signal)
            );
        }
    }
}
