//! Explicit native-port device1 capacity policy for the one verified XAM606
//! consumer. This is not console device discovery, save support or a full
//! XCONTENT_DEVICE_DATA implementation: only its consumed freeBytes field is
//! published. Other72 bytes remain untouched until their semantics are needed.
use crate::{NativeKernel, ServiceCall, ServiceOutput};
use native_platform::capacity::{
    VolumeCapacity, VolumeIdentity, directory_volume_capacity, directory_volume_identity,
};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::{
    fs::File,
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const TARGET: u32 = 0x82d0_81dc;
const PC: u32 = 0x82c6_ffd8;
const RETURN: u32 = 0x828b_3ce0;
const SOURCE_WORDS: [(u32, u32); 8] = [
    (PC, 0x4809_8204),
    (0x828b_3cd0, 0x3881_0070),
    (0x828b_3cd4, 0x3860_0001),
    (0x828b_3cdc, 0x483b_c2fd),
    (RETURN, 0x2803_0000),
    (0x828b_3ce4, 0x4082_001c),
    (0x828b_3ce8, 0xc801_0080),
    (0x828b_3d68, 0x4845_4375),
];
static NEXT_REGISTRY: AtomicU64 = AtomicU64::new(1);
static NEXT_QUERY: AtomicU64 = AtomicU64::new(1);

struct Binding {
    registry_id: u64,
    generation: u64,
    directory: File,
    root: PathBuf,
    manifest_sha256: String,
    volume: VolumeIdentity,
    pending: AtomicU64,
}
pub(super) struct NativeContentDevice {
    binding: Arc<Binding>,
    committed_queries: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeContentDeviceSnapshot {
    pub registry_id: u64,
    pub generation: u64,
    pub device_id: u32,
    pub root: PathBuf,
    pub import_manifest_sha256: String,
    pub volume_guid_root: String,
    pub committed_queries: u64,
    pub pending_query: Option<u64>,
    pub policy: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContentDeviceReceipt {
    pub registry_id: u64,
    pub generation: u64,
    pub observation_sequence: u64,
    pub request_id: u64,
    pub device_id: u32,
    pub caller_thread: u32,
    pub processor_control: u32,
    pub stack_pointer: u32,
    pub output_address: u32,
    pub volume_guid_root: String,
    pub import_manifest_sha256: String,
    pub available_to_caller: u64,
    pub total_available_to_caller: u64,
    pub total_free_on_volume: u64,
    pub guest_output_bytes: usize,
    pub guest_output_offset: u32,
    pub policy: &'static str,
}
const POLICY: &str = "Explicit native-port ID1 bound to mounted imported-content volume; Windows caller-available capacity only at original XAM606 consumer; no console device type/name or writable-storage claim";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Context {
    caller: u32,
    pcr: u32,
    stack: u32,
    output: u32,
}

/// Owned request can cross a released process lease without borrowing kernel
/// state or title memory. Its retained directory cannot close during host I/O.
pub struct ContentDeviceQuery {
    binding: Arc<Binding>,
    context: Context,
    call_index: usize,
    sequence: u64,
    reservation: u64,
}

/// Opaque real host observation; callers cannot construct capacity success.
pub struct ContentDeviceObservation {
    binding: Arc<Binding>,
    call_index: usize,
    sequence: u64,
    reservation: u64,
    result: io::Result<VolumeCapacity>,
}
impl ContentDeviceObservation {
    /// Native diagnostics for frontend evidence; this supplies no guest status.
    pub fn native_error(&self) -> Option<&io::Error> {
        self.result.as_ref().err()
    }
}
impl ContentDeviceQuery {
    /// Invoke through `with_released(machine, || Ok(request.observe()))`, then
    /// pass this opaque result to completion after RAM/kernel are reacquired.
    pub fn observe(&self) -> ContentDeviceObservation {
        self.observe_with(directory_volume_capacity)
    }
    fn observe_with(
        &self,
        observe: impl FnOnce(&File) -> io::Result<VolumeCapacity>,
    ) -> ContentDeviceObservation {
        ContentDeviceObservation {
            binding: Arc::clone(&self.binding),
            call_index: self.call_index,
            sequence: self.sequence,
            reservation: self.reservation,
            result: if self.binding.pending.load(Ordering::Acquire) == self.reservation {
                observe(&self.binding.directory)
            } else {
                Err(io::Error::other("content capacity request is retired"))
            },
        }
    }
}

impl Drop for ContentDeviceQuery {
    fn drop(&mut self) {
        // No kernel/RAM borrow is needed: cancellation and failed reacquisition
        // retire the reservation even while the process lease is released.
        let _ = self.binding.pending.compare_exchange(
            self.reservation,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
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
fn equal_address(raw: u64, expected: u32) -> bool {
    raw == u64::from(expected) || raw == expected as i32 as i64 as u64
}

impl NativeKernel {
    /// Explicit once-only frontend policy, after the verified read-only import
    /// mount and before title execution. ID1 is assigned here, never inferred
    /// from a console HDD number, drive letters or an unimplemented backend.
    pub fn register_native_content_device_for_mounted_game(
        &mut self,
        device_id: u32,
    ) -> io::Result<()> {
        if device_id != 1 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "only explicit native-port device1 policy is implemented",
            ));
        }
        if self.content_device.is_some()
            || !self.calls.is_empty()
            || self.thread_runtime.has_children()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "native device registration requires unused kernel and cannot be replaced",
            ));
        }
        let (directory, root, manifest_sha256) = self.content_files.retain_capacity_root()?;
        let volume = directory_volume_identity(&directory)?;
        let registry_id = NEXT_REGISTRY
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| io::Error::other("native content registry identity exhausted"))?;
        self.content_device = Some(NativeContentDevice {
            binding: Arc::new(Binding {
                registry_id,
                generation: 1,
                directory,
                root,
                manifest_sha256,
                volume,
                pending: AtomicU64::new(0),
            }),
            committed_queries: 0,
        });
        Ok(())
    }

    pub fn native_content_device_snapshot(&self) -> Option<NativeContentDeviceSnapshot> {
        self.content_device
            .as_ref()
            .map(|device| NativeContentDeviceSnapshot {
                registry_id: device.binding.registry_id,
                generation: device.binding.generation,
                device_id: 1,
                root: device.binding.root.clone(),
                import_manifest_sha256: device.binding.manifest_sha256.clone(),
                volume_guid_root: device.binding.volume.guid_root.clone(),
                committed_queries: device.committed_queries,
                pending_query: match device.binding.pending.load(Ordering::Acquire) {
                    0 => None,
                    id => Some(id),
                },
                policy: POLICY,
            })
    }

    fn content_device_context(&self, machine: &Machine) -> Result<Context, Fault> {
        if !self
            .imports
            .get(&TARGET)
            .is_some_and(|(library, ordinal)| library == "xam.xex" && *ordinal == 606)
        {
            return Err(unavailable());
        }
        machine.require_known_gprs((1 << 1) | (0b11 << 3) | (1 << 13))?;
        if !machine.exclusive_single_thread
            || machine.last_pc != Some(PC)
            || !equal_address(machine.ctx.lr, RETURN)
            || word(machine, 3)? != 1
        {
            return Err(unavailable());
        }
        for (pc, expected) in SOURCE_WORDS {
            if machine.memory.load_u32(GuestAddr(pc))? != expected {
                return Err(unavailable());
            }
        }
        let caller = self.thread_objects.validate_current(machine, TARGET)?;
        if !self.thread_objects.is_initial_thread(caller) {
            return Err(unavailable());
        }
        let pcr = word(machine, 13)?;
        let stack = word(machine, 1)?;
        let output = word(machine, 4)?;
        if !stack.is_multiple_of(16)
            || !self.virtual_memory.initial_stack_contains(stack, 240)
            || stack.checked_add(112) != Some(output)
            || stack.checked_add(240) != Some(machine.memory.load_u32(GuestAddr(stack))?)
        {
            return Err(unavailable());
        }
        machine.memory.validate_range(GuestAddr(stack), 240, 16)?;
        machine.memory.validate_range(GuestAddr(output), 80, 8)?;
        Ok(Context {
            caller,
            pcr,
            stack,
            output,
        })
    }

    /// Prepare before releasing the process. Rejected requests publish no call,
    /// guest output or registry mutation. No unrelated volatile inputs are read.
    pub fn begin_content_device_query(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<ContentDeviceQuery>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xam.xex" || *ordinal != 606 {
            return Ok(None);
        }
        if target != TARGET {
            return Err(Fault::ServiceUnavailable { target });
        }
        let context = self.content_device_context(machine)?;
        let device = self.content_device.as_ref().ok_or_else(unavailable)?;
        let sequence = device
            .committed_queries
            .checked_add(1)
            .ok_or_else(unavailable)?;
        let binding = Arc::clone(&device.binding);
        self.calls.try_reserve(1).map_err(|_| unavailable())?;
        let mut arguments = Vec::new();
        arguments.try_reserve_exact(2).map_err(|_| unavailable())?;
        arguments.extend([Some(1), Some(context.output)]);
        let mut outputs = Vec::new();
        outputs.try_reserve_exact(1).map_err(|_| unavailable())?;
        let reservation = NEXT_QUERY
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| unavailable())?;
        binding
            .pending
            .compare_exchange(0, reservation, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| unavailable())?;
        let call_index = self.calls.len();
        let request = ContentDeviceQuery {
            binding,
            context,
            call_index,
            sequence,
            reservation,
        };
        self.calls.push(ServiceCall {
            library: "xam.xex".into(),
            ordinal: 606,
            target,
            arguments,
            result: None,
            completed: false,
            outputs,
        });
        Ok(Some(request))
    }

    /// Recheck ownership/context after host I/O, then commit exactly the one
    /// consumed BE64 field and status0. Every failure preserves all output,
    /// result registers, query sequence and incomplete audit state; consuming
    /// the request retires its reservation on both success and failure.
    pub fn complete_content_device_query(
        &mut self,
        machine: &mut Machine,
        request: ContentDeviceQuery,
        observation: ContentDeviceObservation,
    ) -> Result<(), Fault> {
        let device = self.content_device.as_ref().ok_or_else(unavailable)?;
        if !Arc::ptr_eq(&device.binding, &request.binding)
            || !Arc::ptr_eq(&request.binding, &observation.binding)
            || request.call_index != observation.call_index
            || request.sequence != observation.sequence
            || request.reservation != observation.reservation
            || request.binding.pending.load(Ordering::Acquire) != request.reservation
            || device.committed_queries.checked_add(1) != Some(request.sequence)
            || self.content_device_context(machine)? != request.context
        {
            return Err(unavailable());
        }
        let call = self.calls.get(request.call_index).ok_or_else(unavailable)?;
        if call.library != "xam.xex"
            || call.ordinal != 606
            || call.target != TARGET
            || call.completed
            || call.result.is_some()
            || call.arguments != [Some(1), Some(request.context.output)]
            || !call.outputs.is_empty()
        {
            return Err(unavailable());
        }
        let sample = observation.result.map_err(|_| unavailable())?;
        if sample.volume != request.binding.volume
            || sample.available_to_caller > i64::MAX as u64
            || sample.available_to_caller > sample.total_available_to_caller
            || sample.available_to_caller > sample.total_free_on_volume
        {
            return Err(unavailable());
        }
        let receipt = ContentDeviceReceipt {
            registry_id: device.binding.registry_id,
            generation: device.binding.generation,
            observation_sequence: request.sequence,
            request_id: request.reservation,
            device_id: 1,
            caller_thread: request.context.caller,
            processor_control: request.context.pcr,
            stack_pointer: request.context.stack,
            output_address: request.context.output,
            volume_guid_root: sample.volume.guid_root,
            import_manifest_sha256: device.binding.manifest_sha256.clone(),
            available_to_caller: sample.available_to_caller,
            total_available_to_caller: sample.total_available_to_caller,
            total_free_on_volume: sample.total_free_on_volume,
            guest_output_bytes: 8,
            guest_output_offset: 16,
            policy: POLICY,
        };
        self.calls[request.call_index]
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable())?;
        let field = request
            .context
            .output
            .checked_add(16)
            .ok_or_else(unavailable)?;
        machine.memory.write(
            GuestAddr(field),
            sample.available_to_caller.to_be_bytes(),
            8,
        )?;
        machine.ctx.gpr[3] = 0;
        machine.mark_gprs_known(1 << 3);
        self.content_device
            .as_mut()
            .expect("binding checked")
            .committed_queries = request.sequence;
        let call = &mut self.calls[request.call_index];
        call.outputs
            .push(ServiceOutput::NativeContentDevice { receipt });
        call.result = Some(0);
        call.completed = true;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use ppc_runtime::{Services, process::ProcessCoordinator};
    use std::{sync::mpsc, thread, time::Duration};
    const STACK: u32 = 0x10000;
    const SP: u32 = STACK + 256;
    const OUT: u32 = SP + 112;

    fn fixture() -> (crate::content_files::tests::Fixture, Machine, NativeKernel) {
        let files = crate::content_files::tests::Fixture::new();
        let (mut machine, mut kernel) = crate::tests::fixture();
        kernel.mount_game_content(&files.root).unwrap();
        kernel.imports.insert(TARGET, ("xam.xex".into(), 606));
        kernel.virtual_memory =
            crate::virtual_memory::NativeVirtualMemory::for_title(0x82000000, 4096, STACK, 4096);
        machine.exclusive_single_thread = true;
        machine
            .memory
            .map_regions_atomic(vec![
                (GuestAddr(STACK), vec![0xa5; 4096]),
                (GuestAddr(0x6100), 0x4000u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
            ])
            .unwrap();
        for (pc, word) in SOURCE_WORDS {
            machine
                .memory
                .map(GuestAddr(pc), word.to_be_bytes().to_vec())
                .unwrap();
        }
        machine.memory.store_u32(GuestAddr(SP), SP + 240).unwrap();
        machine.ctx.gpr[1] = u64::from(SP);
        machine.ctx.gpr[3] = 1;
        machine.ctx.gpr[4] = u64::from(OUT);
        machine.ctx.gpr[13] = 0x6000;
        machine.ctx.lr = u64::from(RETURN);
        machine.last_pc = Some(PC);
        for register in 5..11 {
            machine.invalidate_gpr(register, 0x9876);
        }
        (files, machine, kernel)
    }
    fn bytes(machine: &Machine) -> Vec<(u32, Vec<u8>)> {
        machine
            .memory
            .regions()
            .map(|(at, b)| (at.0, b.to_vec()))
            .collect()
    }
    fn sample(request: &ContentDeviceQuery) -> VolumeCapacity {
        VolumeCapacity {
            volume: request.binding.volume.clone(),
            available_to_caller: 123_456_789,
            total_available_to_caller: 456_789_012,
            total_free_on_volume: 234_567_890,
        }
    }

    #[test]
    fn registration_is_explicit_once_manifest_bound_and_capacity_only() {
        let (mut empty, mut kernel) = crate::tests::fixture();
        assert!(
            kernel
                .register_native_content_device_for_mounted_game(1)
                .is_err()
        );
        assert!(kernel.native_content_device_snapshot().is_none());
        empty.ctx.gpr[3] = 1;
        drop(kernel);
        let (files, _, mut kernel) = fixture();
        assert!(
            kernel
                .register_native_content_device_for_mounted_game(2)
                .is_err()
        );
        kernel
            .register_native_content_device_for_mounted_game(1)
            .unwrap();
        let snapshot = kernel.native_content_device_snapshot().unwrap();
        assert_eq!(snapshot.device_id, 1);
        assert_eq!(snapshot.root, files.root);
        assert_eq!(snapshot.committed_queries, 0);
        assert!(snapshot.policy.contains("no console device type/name"));
        assert!(
            kernel
                .register_native_content_device_for_mounted_game(1)
                .is_err()
        );
        assert_eq!(kernel.native_content_device_snapshot().unwrap(), snapshot);
        let other_root = crate::content_files::tests::Fixture::new();
        assert!(kernel.mount_game_content(&other_root.root).is_err());
        assert_eq!(kernel.native_content_device_snapshot().unwrap(), snapshot);
        drop(other_root);
        drop(kernel);
        drop(files);
        let (files, _, mut kernel) = fixture();
        std::fs::write(files.root.join("import-manifest.json"), b"changed").unwrap();
        assert!(
            kernel
                .register_native_content_device_for_mounted_game(1)
                .is_err()
        );
        assert!(kernel.native_content_device_snapshot().is_none());
        drop(kernel);
        drop(files);
    }

    #[test]
    fn actual_observation_commits_only_free_field_and_two_argument_audit() {
        let (files, mut machine, mut kernel) = fixture();
        kernel
            .register_native_content_device_for_mounted_game(1)
            .unwrap();
        let before = machine.memory.read::<80>(GuestAddr(OUT), 8).unwrap();
        let registers = machine.ctx.gpr;
        let request = kernel
            .begin_content_device_query(&machine, TARGET)
            .unwrap()
            .unwrap();
        let observation = request.observe();
        assert!(observation.native_error().is_none());
        assert!(!kernel.calls[0].completed);
        assert!(
            kernel
                .native_content_device_snapshot()
                .unwrap()
                .pending_query
                .is_some()
        );
        let available = observation.result.as_ref().unwrap().available_to_caller;
        kernel
            .complete_content_device_query(&mut machine, request, observation)
            .unwrap();
        let after = machine.memory.read::<80>(GuestAddr(OUT), 8).unwrap();
        assert_eq!(&after[..16], &before[..16]);
        assert_eq!(&after[24..], &before[24..]);
        assert_eq!(&after[16..24], &available.to_be_bytes());
        assert_eq!(machine.ctx.gpr[3], 0);
        for (register, value) in registers.iter().enumerate() {
            if register != 3 {
                assert_eq!(machine.ctx.gpr[register], *value);
            }
        }
        for register in 5..11 {
            assert_eq!(machine.gpr_unknown_origin(register), Some(0x9876));
        }
        let call = kernel.calls.last().unwrap();
        assert!(call.completed);
        assert_eq!(call.result, Some(0));
        assert_eq!(call.arguments, [Some(1), Some(OUT)]);
        let [ServiceOutput::NativeContentDevice { receipt }] = call.outputs.as_slice() else {
            panic!("capacity receipt")
        };
        assert_eq!(receipt.available_to_caller, available);
        assert_eq!(receipt.guest_output_bytes, 8);
        assert_eq!(receipt.guest_output_offset, 16);
        assert!(receipt.available_to_caller <= receipt.total_available_to_caller);
        assert!(receipt.available_to_caller <= receipt.total_free_on_volume);
        assert_eq!(
            kernel
                .native_content_device_snapshot()
                .unwrap()
                .committed_queries,
            1
        );
        drop(kernel);
        drop(files);
    }

    #[test]
    fn invalid_inputs_and_missing_provider_fail_before_query_or_publication() {
        for case in 0..12 {
            let (files, mut machine, mut kernel) = fixture();
            if case != 0 {
                kernel
                    .register_native_content_device_for_mounted_game(1)
                    .unwrap();
            }
            match case {
                0 => {}
                1 => machine.ctx.gpr[3] = 2,
                2 => machine.ctx.gpr[4] = 0,
                3 => machine.ctx.gpr[4] |= 1 << 40,
                4 => machine.ctx.gpr[1] += 4,
                5 => machine.ctx.lr += 4,
                6 => machine.last_pc = Some(PC + 4),
                7 => machine.invalidate_gpr(4, 0x4567),
                8 => machine.exclusive_single_thread = false,
                9 => machine.memory.store_u32(GuestAddr(PC), 0).unwrap(),
                10 => machine.memory.store_u32(GuestAddr(SP), SP + 224).unwrap(),
                _ => machine.memory.store_u32(GuestAddr(0x6150), 1).unwrap(),
            }
            let memory = bytes(&machine);
            let registers = machine.ctx.gpr;
            let snapshot = kernel.native_content_device_snapshot();
            assert!(
                kernel.begin_content_device_query(&machine, TARGET).is_err(),
                "case{case}"
            );
            assert_eq!(bytes(&machine), memory);
            assert_eq!(machine.ctx.gpr, registers);
            assert_eq!(kernel.native_content_device_snapshot(), snapshot);
            assert!(kernel.calls.is_empty());
            drop(kernel);
            drop(files);
        }
    }

    #[test]
    fn host_errors_invalid_capacity_and_changed_completion_are_transactional() {
        for case in 0..9 {
            let (files, mut machine, mut kernel) = fixture();
            kernel
                .register_native_content_device_for_mounted_game(1)
                .unwrap();
            let request = kernel
                .begin_content_device_query(&machine, TARGET)
                .unwrap()
                .unwrap();
            let mut value = sample(&request);
            if case == 1 {
                value.available_to_caller = 1u64 << 63;
                value.total_available_to_caller = u64::MAX;
                value.total_free_on_volume = u64::MAX;
            }
            if case == 2 {
                value.volume.guid_root.push('x');
            }
            if case == 3 {
                value.total_available_to_caller = 1;
            }
            let observation = request.observe_with(|_| {
                if case == 0 {
                    Err(io::Error::from_raw_os_error(5))
                } else {
                    Ok(value)
                }
            });
            if case == 0 {
                assert_eq!(observation.native_error().unwrap().raw_os_error(), Some(5));
            }
            match case {
                4 => machine.ctx.gpr[4] += 8,
                5 => kernel.calls[request.call_index].arguments[0] = Some(2),
                6 => {
                    machine.memory.unmap_exact(GuestAddr(STACK), 4096).unwrap();
                }
                7 => {
                    kernel.imports.insert(TARGET, ("foreign".into(), 606));
                }
                8 => {
                    kernel.content_device = None;
                }
                _ => {}
            }
            let memory = bytes(&machine);
            let registers = machine.ctx.gpr;
            let snapshot = kernel.native_content_device_snapshot().map(|mut snapshot| {
                snapshot.pending_query = None;
                snapshot
            });
            assert!(
                kernel
                    .complete_content_device_query(&mut machine, request, observation)
                    .is_err(),
                "case{case}"
            );
            assert_eq!(bytes(&machine), memory);
            assert_eq!(machine.ctx.gpr, registers);
            assert_eq!(kernel.native_content_device_snapshot(), snapshot);
            assert!(!kernel.calls[0].completed);
            assert!(kernel.calls[0].result.is_none());
            assert!(kernel.calls[0].outputs.is_empty());
            drop(kernel);
            drop(files);
        }
    }

    #[test]
    fn dropped_and_failed_requests_retire_reservations_and_old_observations_cannot_complete_new_calls()
     {
        let (files, mut machine, mut kernel) = fixture();
        kernel
            .register_native_content_device_for_mounted_game(1)
            .unwrap();
        let request = kernel
            .begin_content_device_query(&machine, TARGET)
            .unwrap()
            .unwrap();
        let before = kernel.native_content_device_snapshot().unwrap();
        let observation = request.observe_with(|_| Ok(sample(&request)));
        assert_eq!(kernel.native_content_device_snapshot().unwrap(), before);
        assert!(kernel.begin_content_device_query(&machine, TARGET).is_err());
        assert_eq!(kernel.calls.len(), 1);
        drop(request);
        assert!(
            kernel
                .native_content_device_snapshot()
                .unwrap()
                .pending_query
                .is_none()
        );
        let request = kernel
            .begin_content_device_query(&machine, TARGET)
            .unwrap()
            .unwrap();
        let memory = bytes(&machine);
        assert!(
            kernel
                .complete_content_device_query(&mut machine, request, observation)
                .is_err()
        );
        assert_eq!(bytes(&machine), memory);
        assert_eq!(
            kernel
                .native_content_device_snapshot()
                .unwrap()
                .committed_queries,
            0
        );
        assert!(
            kernel
                .native_content_device_snapshot()
                .unwrap()
                .pending_query
                .is_none()
        );
        assert!(
            kernel
                .calls
                .iter()
                .all(|call| !call.completed && call.result.is_none() && call.outputs.is_empty())
        );
        drop(kernel);
        drop(files);
    }

    #[test]
    fn request_retains_real_directory_after_registry_drop_and_foreign_provider_is_rejected() {
        let (files, mut machine, mut kernel) = fixture();
        kernel
            .register_native_content_device_for_mounted_game(1)
            .unwrap();
        let request = kernel
            .begin_content_device_query(&machine, TARGET)
            .unwrap()
            .unwrap();
        kernel.content_device = None;
        let observation = request.observe();
        assert!(observation.result.is_ok());
        assert!(
            kernel
                .complete_content_device_query(&mut machine, request, observation)
                .is_err()
        );
        assert_eq!(
            machine.memory.read::<80>(GuestAddr(OUT), 8).unwrap(),
            [0xa5; 80]
        );
        drop(kernel);
        drop(files);
        let (files, mut machine, mut kernel) = fixture();
        kernel
            .register_native_content_device_for_mounted_game(1)
            .unwrap();
        let request = kernel
            .begin_content_device_query(&machine, TARGET)
            .unwrap()
            .unwrap();
        let observation = request.observe_with(|_| Ok(sample(&request)));
        let (foreign_files, _, mut foreign) = fixture();
        foreign
            .register_native_content_device_for_mounted_game(1)
            .unwrap();
        assert!(
            foreign
                .complete_content_device_query(&mut machine, request, observation)
                .is_err()
        );
        assert!(foreign.calls.is_empty());
        drop(foreign);
        drop(foreign_files);
        drop(kernel);
        drop(files);
    }

    #[test]
    fn foreign_host_thread_cannot_begin_and_unrouted_kernel_remains_strict_with_two_arguments() {
        let (files, machine, mut kernel) = fixture();
        kernel
            .register_native_content_device_for_mounted_game(1)
            .unwrap();
        let (mut machine, mut kernel) = thread::spawn(move || {
            assert!(kernel.begin_content_device_query(&machine, TARGET).is_err());
            assert!(kernel.calls.is_empty());
            (machine, kernel)
        })
        .join()
        .unwrap();
        assert!(kernel.call(&mut machine, TARGET).is_err());
        assert_eq!(kernel.calls.last().unwrap().arguments, [Some(1), Some(OUT)]);
        assert!(!kernel.calls.last().unwrap().completed);
        drop(kernel);
        drop(files);
    }

    #[test]
    fn released_capacity_io_allows_another_real_thread_then_reacquires_before_commit() {
        let (files, mut machine, mut kernel) = fixture();
        kernel
            .register_native_content_device_for_mounted_game(1)
            .unwrap();
        let process = ProcessCoordinator::new(std::mem::take(&mut machine.memory), kernel);
        let (ready, wait_ready) = mpsc::channel();
        let (done, wait_done) = mpsc::channel();
        let other = process.clone();
        let worker = thread::spawn(move || {
            wait_ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut worker = Machine::default();
            other
                .lease(&mut worker)
                .unwrap()
                .run(|m, _| m.memory.store_u32(GuestAddr(0x1060), 42))
                .unwrap();
            done.send(()).unwrap();
        });
        process
            .lease(&mut machine)
            .unwrap()
            .run(|m, s| {
                let request = s
                    .kernel_mut()?
                    .begin_content_device_query(m, TARGET)?
                    .unwrap();
                let observation = s.with_released(m, || {
                    ready.send(()).unwrap();
                    wait_done
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(|_| Fault::NativeProcessUnavailable)?;
                    Ok(request.observe())
                })?;
                assert!(m.exclusive_single_thread);
                assert_eq!(m.memory.load_u32(GuestAddr(0x1060))?, 42);
                s.kernel_mut()?
                    .complete_content_device_query(m, request, observation)
            })
            .unwrap();
        worker.join().unwrap();
        process.stop(Fault::NativeProcessUnavailable);
        let (_, kernel) = process.take_stopped_state().unwrap();
        assert_eq!(
            kernel
                .native_content_device_snapshot()
                .unwrap()
                .committed_queries,
            1
        );
        assert!(kernel.calls.last().unwrap().completed);
        drop(kernel);
        drop(process);
        drop(files);
    }
}
