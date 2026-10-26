//! Caller-scoped native-PC audio label and UI-language telemetry. Neither
//! observation supplies console hardware identity, playback, channel bits or
//! arbitrary XConfig settings. Original source contract SHA256:
//! 424092e30ac44cf6caab26cf70e8a3752007ffdfc68fd75e835051040723f51e.
use crate::{NativeKernel, ServiceCall, ServiceOutput};
use native_platform::system_telemetry::{
    DefaultRenderEndpoint, default_render_console_endpoint, user_default_ui_language,
};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const AUDIO_TARGET: u32 = 0x82d0_83bc;
const LANGUAGE_TARGET: u32 = 0x82d0_85ec;
const AUDIO_PC: u32 = 0x828b_3e00;
const LANGUAGE_PC: u32 = 0x82c7_0258;
const AUDIO_SOURCE: [(u32, u32); 7] = [
    (0x828b_3df8, 0x3861_0050),
    (AUDIO_PC, 0x4845_45bd),
    (0x828b_3e04, 0x2c03_0000),
    (0x828b_3e08, 0x4082_001c),
    (0x828b_3e0c, 0x8161_0050),
    (0x828b_3e18, 0x7f0b_5040),
    (0x828b_3e1c, 0x419a_0008),
];
const LANGUAGE_SOURCE: [(u32, u32); 8] = [
    (0x82c7_0240, 0x38e1_0050),
    (0x82c7_0248, 0x38c0_0004),
    (0x82c7_024c, 0x38a1_0054),
    (0x82c7_0250, 0x3880_0009),
    (0x82c7_0254, 0x3860_0003),
    (LANGUAGE_PC, 0x4809_8395),
    (0x82c7_025c, 0x2c03_0000),
    (0x82c7_0270, 0x8061_0054),
];
const POLICY: &str = "Explicit native-PC caller telemetry: default eRender/eConsole endpoint form1/3=>label predicate0,8/9=>0x10000; exact Windows UI LANGID0409=>sourceEnglish1 only; no console hardware/channel/region claim";
static NEXT_REGISTRY: AtomicU64 = AtomicU64::new(1);
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum SystemTelemetryKind {
    DefaultAudioEndpoint,
    UserUiLanguage,
}
impl SystemTelemetryKind {
    fn target(self) -> u32 {
        match self {
            Self::DefaultAudioEndpoint => AUDIO_TARGET,
            Self::UserUiLanguage => LANGUAGE_TARGET,
        }
    }
    fn ordinal(self) -> u16 {
        match self {
            Self::DefaultAudioEndpoint => 511,
            Self::UserUiLanguage => 16,
        }
    }
    fn pc(self) -> u32 {
        match self {
            Self::DefaultAudioEndpoint => AUDIO_PC,
            Self::UserUiLanguage => LANGUAGE_PC,
        }
    }
    fn frame(self) -> u32 {
        match self {
            Self::DefaultAudioEndpoint => 240,
            Self::UserUiLanguage => 96,
        }
    }
}
struct Binding {
    registry_id: u64,
    pending: AtomicU64,
}
pub(super) struct NativeSystemTelemetry {
    binding: Arc<Binding>,
    committed_queries: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeSystemTelemetrySnapshot {
    pub registry_id: u64,
    pub generation: u64,
    pub committed_queries: u64,
    pub pending_query: Option<u64>,
    pub policy: &'static str,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "query")]
pub enum SystemTelemetrySource {
    DefaultAudioEndpoint {
        endpoint_id: String,
        windows_form_factor: u32,
        native_label_predicate_word: u32,
    },
    UserUiLanguage {
        windows_langid: u16,
        source_language_id: u32,
        required_size: u16,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SystemTelemetryReceipt {
    pub registry_id: u64,
    pub generation: u64,
    pub request_id: u64,
    pub observation_sequence: u64,
    pub caller_pc: u32,
    pub caller_thread: u32,
    pub processor_control: u32,
    pub stack_pointer: u32,
    pub output_address: u32,
    pub required_size_address: Option<u32>,
    pub output_field_bytes: usize,
    pub physical_copyout_bytes: usize,
    pub preserved_middle_bytes: Option<[u8; 2]>,
    pub source: SystemTelemetrySource,
    pub policy: &'static str,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Context {
    kind: SystemTelemetryKind,
    caller: u32,
    pcr: u32,
    stack: u32,
    output: u32,
    arguments: Vec<Option<u32>>,
    // Audio uses the first4bytes. Language captures the two real fields only;
    // slots2..3 are zero so unrelated gap changes never get restored stale.
    before: [u8; 8],
}
pub struct SystemTelemetryQuery {
    binding: Arc<Binding>,
    context: Context,
    call_index: usize,
    sequence: u64,
    reservation: u64,
}
enum Sample {
    Audio(DefaultRenderEndpoint),
    Language(u16),
}
pub struct SystemTelemetryObservation {
    binding: Arc<Binding>,
    call_index: usize,
    sequence: u64,
    reservation: u64,
    result: io::Result<Sample>,
}
impl SystemTelemetryObservation {
    pub fn native_error(&self) -> Option<&io::Error> {
        self.result.as_ref().err()
    }
}
impl SystemTelemetryQuery {
    pub fn kind(&self) -> SystemTelemetryKind {
        self.context.kind
    }
    /// Run while the process lease is released. No title pointer, COM pointer
    /// or borrowed kernel state crosses this safe native I/O boundary.
    pub fn observe(&self) -> SystemTelemetryObservation {
        self.observe_with(|| match self.context.kind {
            SystemTelemetryKind::DefaultAudioEndpoint => {
                default_render_console_endpoint().map(Sample::Audio)
            }
            SystemTelemetryKind::UserUiLanguage => user_default_ui_language().map(Sample::Language),
        })
    }
    fn observe_with(
        &self,
        observe: impl FnOnce() -> io::Result<Sample>,
    ) -> SystemTelemetryObservation {
        SystemTelemetryObservation {
            binding: Arc::clone(&self.binding),
            call_index: self.call_index,
            sequence: self.sequence,
            reservation: self.reservation,
            result: if self.binding.pending.load(Ordering::Acquire) == self.reservation {
                observe()
            } else {
                Err(io::Error::other("native system query is retired"))
            },
        }
    }
}
impl Drop for SystemTelemetryQuery {
    fn drop(&mut self) {
        let _ = self.binding.pending.compare_exchange(
            self.reservation,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}
fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}
fn word(machine: &Machine, register: usize, target: u32) -> Result<u32, Fault> {
    let raw = machine.ctx.gpr[register];
    let low = raw as u32;
    if raw != u64::from(low) && raw != low as i32 as i64 as u64 {
        return Err(unavailable(target));
    }
    Ok(low)
}
fn equal_address(raw: u64, expected: u32) -> bool {
    raw == u64::from(expected) || raw == expected as i32 as i64 as u64
}
fn classify_endpoint(endpoint: &DefaultRenderEndpoint) -> Option<u32> {
    if endpoint.endpoint_id.is_empty()
        || endpoint.endpoint_id.len() > 32768
        || endpoint.endpoint_id.contains('\0')
    {
        return None;
    }
    match endpoint.form_factor {
        1 | 3 => Some(0),
        8 | 9 => Some(0x1_0000),
        _ => None,
    }
}

impl NativeKernel {
    /// Explicit caller-only native policy binding, once before service calls.
    /// Registration does not observe Windows or manufacture a successful query.
    pub fn enable_native_system_telemetry(&mut self) -> io::Result<()> {
        if self.system_telemetry.is_some()
            || !self.calls.is_empty()
            || self.thread_runtime.has_children()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "native system telemetry requires unused kernel and cannot be replaced",
            ));
        }
        let registry_id = NEXT_REGISTRY
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| io::Error::other("native system registry exhausted"))?;
        self.system_telemetry = Some(NativeSystemTelemetry {
            binding: Arc::new(Binding {
                registry_id,
                pending: AtomicU64::new(0),
            }),
            committed_queries: 0,
        });
        Ok(())
    }
    pub fn native_system_telemetry_snapshot(&self) -> Option<NativeSystemTelemetrySnapshot> {
        self.system_telemetry.as_ref().map(|provider| {
            let pending = provider.binding.pending.load(Ordering::Acquire);
            NativeSystemTelemetrySnapshot {
                registry_id: provider.binding.registry_id,
                generation: 1,
                committed_queries: provider.committed_queries,
                pending_query: (pending != 0).then_some(pending),
                policy: POLICY,
            }
        })
    }
    fn system_telemetry_context(
        &self,
        machine: &Machine,
        kind: SystemTelemetryKind,
    ) -> Result<Context, Fault> {
        let target = kind.target();
        if !self.imports.get(&target).is_some_and(|(library, ordinal)| {
            library == "xboxkrnl.exe" && *ordinal == kind.ordinal()
        }) {
            return Err(unavailable(target));
        }
        let arguments_mask = match kind {
            SystemTelemetryKind::DefaultAudioEndpoint => 1 << 3,
            SystemTelemetryKind::UserUiLanguage => 0b1_1111 << 3,
        };
        machine.require_known_gprs((1 << 1) | (1 << 13) | arguments_mask)?;
        if !machine.exclusive_single_thread
            || machine.last_pc != Some(kind.pc())
            || !equal_address(machine.ctx.lr, kind.pc() + 4)
        {
            return Err(unavailable(target));
        }
        let source = match kind {
            SystemTelemetryKind::DefaultAudioEndpoint => AUDIO_SOURCE.as_slice(),
            SystemTelemetryKind::UserUiLanguage => LANGUAGE_SOURCE.as_slice(),
        };
        for &(pc, expected) in source {
            if machine.memory.load_u32(GuestAddr(pc))? != expected {
                return Err(unavailable(target));
            }
        }
        let caller = self.thread_objects.validate_current(machine, target)?;
        if !self.thread_objects.is_initial_thread(caller) {
            return Err(unavailable(target));
        }
        let pcr = word(machine, 13, target)?;
        let stack = word(machine, 1, target)?;
        let frame = kind.frame();
        if !stack.is_multiple_of(16)
            || !self
                .virtual_memory
                .initial_stack_contains(stack, frame as usize)
            || stack.checked_add(frame) != Some(machine.memory.load_u32(GuestAddr(stack))?)
        {
            return Err(unavailable(target));
        }
        machine
            .memory
            .validate_range(GuestAddr(stack), frame as usize, 16)?;
        let (output, arguments, before) = match kind {
            SystemTelemetryKind::DefaultAudioEndpoint => {
                let output = word(machine, 3, target)?;
                if stack.checked_add(80) != Some(output) {
                    return Err(unavailable(target));
                }
                let mut before = [0; 8];
                before[..4].copy_from_slice(&machine.memory.read::<4>(GuestAddr(output), 4)?);
                (output, vec![Some(output)], before)
            }
            SystemTelemetryKind::UserUiLanguage => {
                let args = [
                    word(machine, 3, target)?,
                    word(machine, 4, target)?,
                    word(machine, 5, target)?,
                    word(machine, 6, target)?,
                    word(machine, 7, target)?,
                ];
                if args[0] != 3
                    || args[1] != 9
                    || stack.checked_add(84) != Some(args[2])
                    || args[3] != 4
                    || stack.checked_add(80) != Some(args[4])
                {
                    return Err(unavailable(target));
                }
                machine.memory.validate_range(GuestAddr(args[2]), 4, 4)?;
                machine.memory.validate_range(GuestAddr(args[4]), 2, 2)?;
                let mut before = machine.memory.read::<8>(GuestAddr(args[4]), 4)?;
                before[2..4].fill(0);
                (args[2], args.into_iter().map(Some).collect(), before)
            }
        };
        Ok(Context {
            kind,
            caller,
            pcr,
            stack,
            output,
            arguments,
            before,
        })
    }
    pub fn begin_system_telemetry_query(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<Option<SystemTelemetryQuery>, Fault> {
        let Some((library, ordinal)) = self.imports.get(&target) else {
            return Ok(None);
        };
        if library != "xboxkrnl.exe" || !matches!(*ordinal, 16 | 511) {
            return Ok(None);
        }
        let kind = match (target, *ordinal) {
            (AUDIO_TARGET, 511) => SystemTelemetryKind::DefaultAudioEndpoint,
            (LANGUAGE_TARGET, 16) => SystemTelemetryKind::UserUiLanguage,
            _ => return Err(unavailable(target)),
        };
        let context = self.system_telemetry_context(machine, kind)?;
        let provider = self
            .system_telemetry
            .as_ref()
            .ok_or_else(|| unavailable(target))?;
        let sequence = provider
            .committed_queries
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?;
        self.calls.try_reserve(1).map_err(|_| unavailable(target))?;
        let mut arguments = Vec::new();
        arguments
            .try_reserve_exact(context.arguments.len())
            .map_err(|_| unavailable(target))?;
        arguments.extend_from_slice(&context.arguments);
        let mut outputs = Vec::new();
        outputs
            .try_reserve_exact(1)
            .map_err(|_| unavailable(target))?;
        let reservation = NEXT_REQUEST
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| unavailable(target))?;
        provider
            .binding
            .pending
            .compare_exchange(0, reservation, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| unavailable(target))?;
        let request = SystemTelemetryQuery {
            binding: Arc::clone(&provider.binding),
            context,
            call_index: self.calls.len(),
            sequence,
            reservation,
        };
        self.calls.push(ServiceCall {
            library: library.clone(),
            ordinal: *ordinal,
            target,
            arguments,
            result: None,
            completed: false,
            outputs,
        });
        Ok(Some(request))
    }
    pub fn complete_system_telemetry_query(
        &mut self,
        machine: &mut Machine,
        request: SystemTelemetryQuery,
        observation: SystemTelemetryObservation,
    ) -> Result<(), Fault> {
        let kind = request.context.kind;
        let target = kind.target();
        let provider = self
            .system_telemetry
            .as_ref()
            .ok_or_else(|| unavailable(target))?;
        if !Arc::ptr_eq(&provider.binding, &request.binding)
            || !Arc::ptr_eq(&request.binding, &observation.binding)
            || request.call_index != observation.call_index
            || request.sequence != observation.sequence
            || request.reservation != observation.reservation
            || request.binding.pending.load(Ordering::Acquire) != request.reservation
            || provider.committed_queries.checked_add(1) != Some(request.sequence)
            || self.system_telemetry_context(machine, kind)? != request.context
        {
            return Err(unavailable(target));
        }
        let call = self
            .calls
            .get(request.call_index)
            .ok_or_else(|| unavailable(target))?;
        if call.library != "xboxkrnl.exe"
            || call.ordinal != kind.ordinal()
            || call.target != target
            || call.arguments != request.context.arguments
            || call.completed
            || call.result.is_some()
            || !call.outputs.is_empty()
        {
            return Err(unavailable(target));
        }
        let sample = observation.result.map_err(|_| unavailable(target))?;
        let (source, word, required) = match (kind, sample) {
            (SystemTelemetryKind::DefaultAudioEndpoint, Sample::Audio(endpoint)) => {
                let word = classify_endpoint(&endpoint).ok_or_else(|| unavailable(target))?;
                (
                    SystemTelemetrySource::DefaultAudioEndpoint {
                        endpoint_id: endpoint.endpoint_id,
                        windows_form_factor: endpoint.form_factor,
                        native_label_predicate_word: word,
                    },
                    word,
                    None,
                )
            }
            (SystemTelemetryKind::UserUiLanguage, Sample::Language(0x0409)) => (
                SystemTelemetrySource::UserUiLanguage {
                    windows_langid: 0x0409,
                    source_language_id: 1,
                    required_size: 4,
                },
                1,
                Some(request.context.stack + 80),
            ),
            _ => return Err(unavailable(target)),
        };
        // Read the current gap after reacquisition, rather than retaining a
        // stale pre-I/O gap. Context comparison above checked both real fields.
        let copyout = required
            .map(|address| machine.memory.read::<8>(GuestAddr(address), 4))
            .transpose()?;
        let receipt = SystemTelemetryReceipt {
            registry_id: provider.binding.registry_id,
            generation: 1,
            request_id: request.reservation,
            observation_sequence: request.sequence,
            caller_pc: kind.pc(),
            caller_thread: request.context.caller,
            processor_control: request.context.pcr,
            stack_pointer: request.context.stack,
            output_address: request.context.output,
            required_size_address: required,
            output_field_bytes: if required.is_some() { 6 } else { 4 },
            physical_copyout_bytes: if required.is_some() { 8 } else { 4 },
            preserved_middle_bytes: copyout.map(|bytes| [bytes[2], bytes[3]]),
            source,
            policy: POLICY,
        };
        self.calls[request.call_index]
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        if let Some(required) = required {
            let mut bytes = copyout.expect("language span checked");
            bytes[..2].copy_from_slice(&4u16.to_be_bytes());
            bytes[4..].copy_from_slice(&word.to_be_bytes());
            machine.memory.write(GuestAddr(required), bytes, 4)?;
        } else {
            machine
                .memory
                .write(GuestAddr(request.context.output), word.to_be_bytes(), 4)?;
        }
        machine.ctx.gpr[3] = 0;
        machine.mark_gprs_known(1 << 3);
        self.system_telemetry
            .as_mut()
            .expect("provider checked")
            .committed_queries = request.sequence;
        let call = &mut self.calls[request.call_index];
        call.outputs
            .push(ServiceOutput::NativeSystemTelemetry { receipt });
        call.result = Some(0);
        call.completed = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const STACK: u32 = 0x10000;
    const SP: u32 = STACK + 256;
    fn fixture(kind: SystemTelemetryKind) -> (Machine, NativeKernel) {
        let (mut machine, mut kernel) = crate::tests::fixture();
        kernel.virtual_memory =
            crate::virtual_memory::NativeVirtualMemory::for_title(0x82000000, 4096, STACK, 4096);
        kernel
            .imports
            .insert(kind.target(), ("xboxkrnl.exe".into(), kind.ordinal()));
        kernel.enable_native_system_telemetry().unwrap();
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
        let source = match kind {
            SystemTelemetryKind::DefaultAudioEndpoint => AUDIO_SOURCE.as_slice(),
            SystemTelemetryKind::UserUiLanguage => LANGUAGE_SOURCE.as_slice(),
        };
        for &(pc, value) in source {
            machine
                .memory
                .map(GuestAddr(pc), value.to_be_bytes().to_vec())
                .unwrap();
        }
        machine
            .memory
            .store_u32(GuestAddr(SP), SP + kind.frame())
            .unwrap();
        machine.ctx.gpr[1] = u64::from(SP);
        machine.ctx.gpr[13] = 0x6000;
        machine.ctx.lr = u64::from(kind.pc() + 4);
        machine.last_pc = Some(kind.pc());
        match kind {
            SystemTelemetryKind::DefaultAudioEndpoint => {
                machine.ctx.gpr[3] = u64::from(SP + 80);
                for register in 4..13 {
                    machine.invalidate_gpr(register, 0x1234);
                }
            }
            SystemTelemetryKind::UserUiLanguage => {
                for (register, value) in (3..8).zip([3, 9, SP + 84, 4, SP + 80]) {
                    machine.ctx.gpr[register] = u64::from(value);
                }
                machine
                    .memory
                    .write(GuestAddr(SP + 80), 0u16.to_be_bytes(), 2)
                    .unwrap();
                for register in 8..13 {
                    machine.invalidate_gpr(register, 0x1234);
                }
            }
        }
        (machine, kernel)
    }
    fn bytes(machine: &Machine) -> Vec<(u32, Vec<u8>)> {
        machine
            .memory
            .regions()
            .map(|(address, value)| (address.0, value.to_vec()))
            .collect()
    }
    fn audio(form_factor: u32) -> io::Result<Sample> {
        Ok(Sample::Audio(DefaultRenderEndpoint {
            endpoint_id: "synthetic-policy-unit-test".into(),
            form_factor,
        }))
    }
    #[test]
    fn audio_predicate_policy_copies_only_word_and_audits_one_actual_argument() {
        for (form, expected) in [(1, 0), (3, 0), (8, 0x10000), (9, 0x10000)] {
            let (mut m, mut k) = fixture(SystemTelemetryKind::DefaultAudioEndpoint);
            let request = k
                .begin_system_telemetry_query(&m, AUDIO_TARGET)
                .unwrap()
                .unwrap();
            let observation = request.observe_with(|| audio(form));
            let before = m.memory.read::<32>(GuestAddr(SP + 64), 4).unwrap();
            let registers = m.ctx.gpr;
            k.complete_system_telemetry_query(&mut m, request, observation)
                .unwrap();
            let after = m.memory.read::<32>(GuestAddr(SP + 64), 4).unwrap();
            assert_eq!(&after[..16], &before[..16]);
            assert_eq!(&after[20..], &before[20..]);
            assert_eq!(m.memory.load_u32(GuestAddr(SP + 80)).unwrap(), expected);
            assert_eq!(m.ctx.gpr[3], 0);
            assert_eq!(m.ctx.gpr[4..], registers[4..]);
            for register in 4..13 {
                assert_eq!(m.gpr_unknown_origin(register), Some(0x1234));
            }
            let call = &k.calls[0];
            assert_eq!(call.arguments, [Some(SP + 80)]);
            assert_eq!(call.result, Some(0));
            assert!(call.completed);
            let [ServiceOutput::NativeSystemTelemetry { receipt }] = call.outputs.as_slice() else {
                panic!("typed receipt")
            };
            assert_eq!(receipt.output_field_bytes, 4);
            assert_eq!(receipt.physical_copyout_bytes, 4);
            assert_eq!(receipt.preserved_middle_bytes, None);
            assert!(
                matches!(&receipt.source, SystemTelemetrySource::DefaultAudioEndpoint {windows_form_factor, native_label_predicate_word, ..} if *windows_form_factor == form && *native_label_predicate_word == expected)
            );
            let state = k.native_system_telemetry_snapshot().unwrap();
            assert_eq!(state.pending_query, None);
            assert_eq!(state.committed_queries, 1);
        }
    }
    #[test]
    fn language_two_fields_commit_together_preserving_fresh_gap_and_five_arguments() {
        let (mut m, mut k) = fixture(SystemTelemetryKind::UserUiLanguage);
        let request = k
            .begin_system_telemetry_query(&m, LANGUAGE_TARGET)
            .unwrap()
            .unwrap();
        let observation = request.observe_with(|| Ok(Sample::Language(0x0409)));
        // An unrelated writer during the released interval changes only gap;
        // the current bytes must survive rather than the stale request bytes.
        m.memory.write(GuestAddr(SP + 82), [0x1c, 0x2d], 2).unwrap();
        let before = m.memory.read::<32>(GuestAddr(SP + 64), 4).unwrap();
        let registers = m.ctx.gpr;
        k.complete_system_telemetry_query(&mut m, request, observation)
            .unwrap();
        let after = m.memory.read::<32>(GuestAddr(SP + 64), 4).unwrap();
        assert_eq!(&after[..16], &before[..16]);
        assert_eq!(&after[24..], &before[24..]);
        assert_eq!(&after[16..24], &[0, 4, 0x1c, 0x2d, 0, 0, 0, 1]);
        assert_eq!(m.ctx.gpr[4..], registers[4..]);
        let call = &k.calls[0];
        assert_eq!(
            call.arguments,
            [Some(3), Some(9), Some(SP + 84), Some(4), Some(SP + 80)]
        );
        let [ServiceOutput::NativeSystemTelemetry { receipt }] = call.outputs.as_slice() else {
            panic!("typed receipt")
        };
        assert_eq!(receipt.output_field_bytes, 6);
        assert_eq!(receipt.physical_copyout_bytes, 8);
        assert_eq!(receipt.preserved_middle_bytes, Some([0x1c, 0x2d]));
        assert_eq!(receipt.required_size_address, Some(SP + 80));
        assert!(matches!(
            receipt.source,
            SystemTelemetrySource::UserUiLanguage {
                windows_langid: 0x0409,
                source_language_id: 1,
                required_size: 4
            }
        ));
    }
    #[test]
    fn unsupported_host_values_and_native_errors_never_publish_and_retire_reservations() {
        for case in 0..6 {
            let kind = if case < 4 {
                SystemTelemetryKind::DefaultAudioEndpoint
            } else {
                SystemTelemetryKind::UserUiLanguage
            };
            let (mut m, mut k) = fixture(kind);
            let request = k
                .begin_system_telemetry_query(&m, kind.target())
                .unwrap()
                .unwrap();
            let observation = request.observe_with(|| match case {
                0 => Err(io::Error::other("synthetic native query failure")),
                1 => audio(0),
                2 => audio(2),
                3 => Ok(Sample::Audio(DefaultRenderEndpoint {
                    endpoint_id: String::new(),
                    form_factor: 1,
                })),
                4 => Err(io::Error::other("synthetic unavailable UI query")),
                _ => Ok(Sample::Language(0x040c)),
            });
            let before = bytes(&m);
            let registers = m.ctx.gpr;
            assert!(
                k.complete_system_telemetry_query(&mut m, request, observation)
                    .is_err()
            );
            assert_eq!(bytes(&m), before);
            assert_eq!(m.ctx.gpr, registers);
            assert!(!k.calls[0].completed);
            assert_eq!(k.calls[0].result, None);
            assert!(k.calls[0].outputs.is_empty());
            let state = k.native_system_telemetry_snapshot().unwrap();
            assert_eq!(state.pending_query, None);
            assert_eq!(state.committed_queries, 0);
        }
    }
    #[test]
    fn caller_output_and_foreign_context_failures_preserve_state_and_retire_request() {
        for case in 0..8 {
            let (mut m, mut k) = fixture(SystemTelemetryKind::UserUiLanguage);
            let request = k
                .begin_system_telemetry_query(&m, LANGUAGE_TARGET)
                .unwrap()
                .unwrap();
            let mut observation = request.observe_with(|| Ok(Sample::Language(0x0409)));
            match case {
                0 => m.ctx.lr += 4,
                1 => m.ctx.gpr[7] += 2,
                2 => m.memory.store_u32(GuestAddr(SP + 84), 0x1234).unwrap(),
                3 => m
                    .memory
                    .write(GuestAddr(SP + 80), 2u16.to_be_bytes(), 2)
                    .unwrap(),
                4 => m.invalidate_gpr(6, 0x1122),
                5 => observation.reservation += 1,
                6 => {
                    let (_, other) = fixture(SystemTelemetryKind::UserUiLanguage);
                    observation.binding = Arc::clone(&other.system_telemetry.unwrap().binding);
                }
                _ => m.memory.unmap_exact(GuestAddr(STACK), 4096).unwrap(),
            }
            let before = bytes(&m);
            let registers = m.ctx.gpr;
            assert!(
                k.complete_system_telemetry_query(&mut m, request, observation)
                    .is_err()
            );
            assert_eq!(bytes(&m), before);
            assert_eq!(m.ctx.gpr, registers);
            assert!(!k.calls[0].completed);
            assert!(k.calls[0].outputs.is_empty());
            assert_eq!(
                k.native_system_telemetry_snapshot().unwrap().pending_query,
                None
            );
            assert_eq!(
                k.native_system_telemetry_snapshot()
                    .unwrap()
                    .committed_queries,
                0
            );
        }
        for case in 0..7 {
            let (mut m, mut k) = fixture(SystemTelemetryKind::DefaultAudioEndpoint);
            match case {
                0 => k.system_telemetry = None,
                1 => m.ctx.gpr[3] |= 1u64 << 40,
                2 => m.last_pc = Some(AUDIO_PC + 4),
                3 => m.memory.store_u32(GuestAddr(AUDIO_PC), 0).unwrap(),
                4 => m.ctx.gpr[13] = 0x6200,
                5 => m.exclusive_single_thread = false,
                _ => m.memory.store_u32(GuestAddr(SP), SP + 96).unwrap(),
            }
            let before = bytes(&m);
            assert!(k.begin_system_telemetry_query(&m, AUDIO_TARGET).is_err());
            assert_eq!(bytes(&m), before);
            assert!(k.calls.is_empty());
        }
        let (m, mut k) = fixture(SystemTelemetryKind::DefaultAudioEndpoint);
        let request = k
            .begin_system_telemetry_query(&m, AUDIO_TARGET)
            .unwrap()
            .unwrap();
        assert!(k.begin_system_telemetry_query(&m, AUDIO_TARGET).is_err());
        drop(request);
        assert_eq!(
            k.native_system_telemetry_snapshot().unwrap().pending_query,
            None
        );
        assert_eq!(
            k.native_system_telemetry_snapshot()
                .unwrap()
                .committed_queries,
            0
        );
        assert!(k.enable_native_system_telemetry().is_err());
    }
}
